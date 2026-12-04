use cap_project::XY;

use std::sync::Arc;

use crate::{
    DecodedSegmentFrames, PixelFormat,
    composite_frame::{
        CompositeUniformsBuffer, CompositeVideoFramePipeline, CompositeVideoFrameUniforms,
    },
    decoder::DecodedFrameStorageIdentity,
    screen_enhance::{self, ScreenEnhanceFrame, ScreenEnhancer},
    yuv_converter::{YuvConverterPipelines, YuvToRgbaConverter},
};

#[cfg(target_os = "macos")]
use crate::yuv_converter::RetainedImageBuf;

#[cfg(target_os = "windows")]
use crate::yuv_converter::YuvConversionError;

struct PendingTextureCopy {
    width: u32,
    height: u32,
    dst_texture_index: usize,
}

pub struct DisplayLayer {
    frame_textures: [wgpu::Texture; 2],
    frame_texture_views: [wgpu::TextureView; 2],
    current_texture: usize,
    uniforms_buffer: CompositeUniformsBuffer,
    pipeline: std::sync::Arc<CompositeVideoFramePipeline>,
    bind_groups: [Option<wgpu::BindGroup>; 2],
    last_recording_time: Option<f32>,
    last_frame_storage: Option<DecodedFrameStorageIdentity>,
    last_rejected_extent: Option<(u32, u32)>,
    yuv_converter: YuvToRgbaConverter,
    #[cfg(target_os = "macos")]
    frame_sources: [Option<RetainedImageBuf>; 2],
    pending_copy: Option<PendingTextureCopy>,
    prefer_cpu_conversion: bool,
    /// Editor preview only. Export layers leave this false so NV12 stays full
    /// resolution and the 1:1 shader stays bit-identical.
    scale_preview_nv12: bool,
    uploaded_extent: (u32, u32),
    has_valid_frame: bool,
    enhancer: Option<ScreenEnhancer>,
    pending_enhancement: Option<PendingEnhancement>,
    enhanced_bind_group: Option<wgpu::BindGroup>,
    frame_id: u64,
}

#[derive(Clone, Copy)]
struct PendingEnhancement {
    frame: ScreenEnhanceFrame,
    uniforms: CompositeVideoFrameUniforms,
    region: Option<[u32; 4]>,
}

impl DisplayLayer {
    /// Forget the last frame shown, as a new layer would.
    pub(crate) fn reset_frame_state(&mut self) {
        self.last_recording_time = None;
        self.last_frame_storage = None;
        self.uploaded_extent = (0, 0);
        self.yuv_converter.set_preview_dst(None);
        self.has_valid_frame = false;
        self.enhanced_bind_group = None;
    }

    #[allow(dead_code)]
    pub fn new(device: &wgpu::Device) -> Self {
        Self::new_with_options(device, false)
    }

    pub fn new_with_options(device: &wgpu::Device, prefer_cpu_conversion: bool) -> Self {
        Self::new_with_all_shared_pipelines(
            device,
            Arc::new(YuvConverterPipelines::new(device)),
            Arc::new(CompositeVideoFramePipeline::new(device)),
            prefer_cpu_conversion,
            false,
        )
    }

    pub fn new_with_all_shared_pipelines(
        device: &wgpu::Device,
        yuv_pipelines: Arc<YuvConverterPipelines>,
        composite_pipeline: Arc<CompositeVideoFramePipeline>,
        prefer_cpu_conversion: bool,
        scale_preview_nv12: bool,
    ) -> Self {
        let frame_texture_0 = CompositeVideoFramePipeline::create_frame_texture(device, 1920, 1080);
        let frame_texture_1 = CompositeVideoFramePipeline::create_frame_texture(device, 1920, 1080);
        let frame_texture_view_0 = frame_texture_0.create_view(&Default::default());
        let frame_texture_view_1 = frame_texture_1.create_view(&Default::default());

        let uniforms_buffer = CompositeUniformsBuffer::new(device);
        let bind_group_0 = Some(composite_pipeline.bind_group(
            device,
            uniforms_buffer.buffer(),
            &frame_texture_view_0,
        ));
        let bind_group_1 = Some(composite_pipeline.bind_group(
            device,
            uniforms_buffer.buffer(),
            &frame_texture_view_1,
        ));

        let yuv_converter = YuvToRgbaConverter::new_with_shared_pipelines(device, yuv_pipelines);

        if prefer_cpu_conversion {
            tracing::info!("DisplayLayer initialized with CPU YUV conversion preference");
        }

        Self {
            frame_textures: [frame_texture_0, frame_texture_1],
            frame_texture_views: [frame_texture_view_0, frame_texture_view_1],
            current_texture: 0,
            uniforms_buffer,
            pipeline: composite_pipeline,
            bind_groups: [bind_group_0, bind_group_1],
            last_recording_time: None,
            last_frame_storage: None,
            last_rejected_extent: None,
            yuv_converter,
            #[cfg(target_os = "macos")]
            frame_sources: [None, None],
            pending_copy: None,
            prefer_cpu_conversion,
            scale_preview_nv12,
            uploaded_extent: (0, 0),
            has_valid_frame: false,
            enhancer: None,
            pending_enhancement: None,
            enhanced_bind_group: None,
            frame_id: 0,
        }
    }

    /// The enhancement the next prepared frame renders with; `None` (or an
    /// inactive frame) draws the decoded frame exactly as before.
    pub fn set_enhancement(&mut self, frame: Option<ScreenEnhanceFrame>) {
        self.pending_enhancement =
            frame
                .filter(ScreenEnhanceFrame::is_active)
                .map(|frame| PendingEnhancement {
                    frame,
                    uniforms: CompositeVideoFrameUniforms::default(),
                    region: None,
                });
    }

    fn resolve_enhancement(
        &mut self,
        device: &wgpu::Device,
        mut uniforms: CompositeVideoFrameUniforms,
    ) -> CompositeVideoFrameUniforms {
        self.enhanced_bind_group = None;
        let Some(pending) = self.pending_enhancement.as_mut() else {
            return uniforms;
        };
        uniforms.enhance_params = pending.frame.shader_params(0.0);
        pending.uniforms = uniforms;
        pending.region = if pending.frame.upscales() {
            screen_enhance::upscale_region(&uniforms, device.limits().max_texture_dimension_2d)
        } else {
            None
        };
        if let Some(region) = pending.region {
            uniforms.enhance_region = [
                region[0] as f32,
                region[1] as f32,
                (region[2] - region[0]) as f32,
                (region[3] - region[1]) as f32,
            ];
            uniforms.enhance_params = pending.frame.shader_params(pending.frame.upscale_strength);
        }
        uniforms
    }

    /// Records the enhancement passes for the prepared frame. Runs after
    /// [`Self::copy_to_texture`], so it reads the frame about to be drawn.
    pub fn encode_enhancement(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
    ) {
        self.enhanced_bind_group = None;
        let Some(pending) = self.pending_enhancement else {
            return;
        };
        if !self.has_valid_frame || !(pending.frame.debands() || pending.frame.upscales()) {
            return;
        }
        let frame_texture = &self.frame_textures[self.current_texture];
        let source_size = [frame_texture.width(), frame_texture.height()];
        let mut frame = pending.frame;
        if pending.region.is_none() {
            frame.upscale_strength = 0.0;
        }
        let enhancer = self
            .enhancer
            .get_or_insert_with(|| ScreenEnhancer::new(device));
        let produced = enhancer.encode(
            device,
            encoder,
            screen_enhance::EnhanceInput {
                view: &self.frame_texture_views[self.current_texture],
                size: source_size,
                frame_id: self.frame_id,
            },
            &pending.uniforms,
            &frame,
        );
        let views = enhancer.views();
        let upscaled = views
            .upscaled
            .filter(|(_, region)| Some(*region) == pending.region)
            .map(|(view, _)| view);
        if pending.region.is_some() && upscaled.is_none() {
            let mut uniforms = pending.uniforms;
            uniforms.enhance_region = [0.0; 4];
            uniforms.enhance_params = pending.frame.shader_params(0.0);
            self.uniforms_buffer.write(queue, &uniforms);
        }
        if !produced {
            return;
        }
        self.enhanced_bind_group = Some(
            self.pipeline.bind_group_with_enhancement(
                device,
                self.uniforms_buffer.buffer(),
                views
                    .source
                    .unwrap_or(&self.frame_texture_views[self.current_texture]),
                upscaled,
            ),
        );
    }

    #[cfg(target_os = "windows")]
    fn try_d3d11_staging_fallback(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        screen_frame: &crate::DecodedFrame,
        actual_width: u32,
        actual_height: u32,
        next_texture: usize,
    ) -> Result<bool, YuvConversionError> {
        let Some(nv12_texture) = screen_frame.d3d11_texture_backing() else {
            return Ok(false);
        };

        let Ok(d3d11_device) = (unsafe { nv12_texture.GetDevice() }) else {
            return Ok(false);
        };

        let Ok(d3d11_context) = (unsafe { d3d11_device.GetImmediateContext() }) else {
            return Ok(false);
        };

        self.yuv_converter.convert_nv12_with_fallback(
            device,
            queue,
            &d3d11_device,
            &d3d11_context,
            nv12_texture,
            screen_frame.d3d11_y_handle(),
            screen_frame.d3d11_uv_handle(),
            actual_width,
            actual_height,
        )?;
        if self.yuv_converter.output_texture().is_some() {
            let (copy_w, copy_h) = self
                .yuv_converter
                .output_extent(actual_width, actual_height);
            self.pending_copy = Some(PendingTextureCopy {
                width: copy_w,
                height: copy_h,
                dst_texture_index: next_texture,
            });
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn select_frame_extent(
        &mut self,
        format: crate::PixelFormat,
        uniforms: &CompositeVideoFrameUniforms,
        src_w: u32,
        src_h: u32,
    ) -> (u32, u32) {
        if format != crate::PixelFormat::Nv12 || !self.scale_preview_nv12 {
            self.yuv_converter.set_preview_dst(None);
            return (src_w, src_h);
        }
        let (width, height) = crate::nv12_preview::preview_nv12_output_size(
            src_w,
            src_h,
            uniforms.crop_bounds,
            uniforms.target_size,
            [uniforms.target_bounds[0], uniforms.target_bounds[1]],
            self.preview_scale_blocked(uniforms),
        );
        self.yuv_converter
            .set_preview_dst(if (width, height) == (src_w, src_h) {
                None
            } else {
                Some((width, height))
            });
        (width, height)
    }

    fn preview_scale_blocked(&self, uniforms: &CompositeVideoFrameUniforms) -> bool {
        let blur = uniforms.motion_blur_params[0] >= 0.5 && uniforms.motion_blur_params[1] >= 0.001;
        let preserve = uniforms.preserve_source_alpha > 0.5;
        let enhance = self.pending_enhancement.is_some()
            || uniforms.enhance_params[0] > 0.0
            || uniforms.enhance_params[1] >= 0.5;
        blur || preserve || enhance
    }

    fn scale_uploaded_uniforms(
        &self,
        mut uniforms: CompositeVideoFrameUniforms,
        src_w: u32,
        src_h: u32,
    ) -> CompositeVideoFrameUniforms {
        let (width, height) = self.uploaded_extent;
        if !self.has_valid_frame || width == 0 || height == 0 || (width == src_w && height == src_h)
        {
            return uniforms;
        }
        let scale_x = width as f32 / (src_w.max(1) as f32);
        let scale_y = height as f32 / (src_h.max(1) as f32);
        uniforms.crop_bounds = [
            uniforms.crop_bounds[0] * scale_x,
            uniforms.crop_bounds[1] * scale_y,
            uniforms.crop_bounds[2] * scale_x,
            uniforms.crop_bounds[3] * scale_y,
        ];
        uniforms.source_size = [src_w as f32, src_h as f32];
        uniforms.frame_size = [width as f32, height as f32];
        uniforms
    }

    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        segment_frames: &DecodedSegmentFrames,
        frame_size: XY<u32>,
        uniforms: CompositeVideoFrameUniforms,
    ) -> (bool, u32, u32) {
        self.pending_copy = None;

        let Some(screen_frame) = &segment_frames.screen_frame else {
            tracing::debug!(
                "DisplayLayer::prepare - screen_frame is None, skipping display rendering"
            );
            self.pending_enhancement = None;
            self.uniforms_buffer.write(queue, &uniforms);
            return (false, frame_size.x, frame_size.y);
        };

        let actual_width = screen_frame.width();
        let actual_height = screen_frame.height();
        let source_size = XY::new(actual_width, actual_height);
        let format = screen_frame.format();
        self.yuv_converter.set_matrix(screen_frame.matrix());
        let current_recording_time = segment_frames.recording_time;
        let frame_storage = screen_frame.storage_identity();

        let (frame_w, frame_h) =
            self.select_frame_extent(format, &uniforms, actual_width, actual_height);
        let frame_extent = (frame_w, frame_h);
        let skipped = (self
            .last_frame_storage
            .as_ref()
            .is_some_and(|last| last.matches(&frame_storage))
            || self
                .last_recording_time
                .is_some_and(|last| (last - current_recording_time).abs() < 0.001))
            && self.uploaded_extent == frame_extent;

        let mut frame_uploaded = false;

        if !skipped {
            let next_texture = 1 - self.current_texture;

            if self.frame_textures[next_texture].width() != frame_w
                || self.frame_textures[next_texture].height() != frame_h
            {
                self.frame_textures[next_texture] =
                    CompositeVideoFramePipeline::create_frame_texture(device, frame_w, frame_h);
                self.frame_texture_views[next_texture] =
                    self.frame_textures[next_texture].create_view(&Default::default());

                self.bind_groups[next_texture] = Some(self.pipeline.bind_group(
                    device,
                    self.uniforms_buffer.buffer(),
                    &self.frame_texture_views[next_texture],
                ));
            }

            let source_extent = (actual_width, actual_height);
            let mut upload_error = None;
            let mut record_error = |error| upload_error = Some(error);
            frame_uploaded = match format {
                PixelFormat::Rgba => {
                    let frame_data = screen_frame.data();
                    let src_bytes_per_row = source_size.x * 4;

                    queue.write_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &self.frame_textures[next_texture],
                            mip_level: 0,
                            origin: wgpu::Origin3d::ZERO,
                            aspect: wgpu::TextureAspect::All,
                        },
                        frame_data,
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(src_bytes_per_row),
                            rows_per_image: Some(source_size.y),
                        },
                        wgpu::Extent3d {
                            width: source_size.x,
                            height: source_size.y,
                            depth_or_array_layers: 1,
                        },
                    );
                    true
                }
                PixelFormat::Nv12 => {
                    #[cfg(target_os = "macos")]
                    if !self.prefer_cpu_conversion {
                        let iosurface_converted = screen_frame
                            .with_image_buf(|image_buf| {
                                self.yuv_converter
                                    .convert_nv12_from_iosurface(device, queue, image_buf)
                                    .map_err(&mut record_error)
                                    .is_ok()
                            })
                            .unwrap_or(false);

                        if iosurface_converted && self.yuv_converter.output_texture().is_some() {
                            self.pending_copy = Some(PendingTextureCopy {
                                width: frame_w,
                                height: frame_h,
                                dst_texture_index: next_texture,
                            });
                            true
                        } else if let (Some(y_data), Some(uv_data)) =
                            (screen_frame.y_plane(), screen_frame.uv_plane())
                        {
                            let y_stride = screen_frame.y_stride();
                            let uv_stride = screen_frame.uv_stride();
                            let convert_result = self.yuv_converter.convert_nv12(
                                device,
                                queue,
                                y_data,
                                uv_data,
                                source_size.x,
                                source_size.y,
                                y_stride,
                                uv_stride,
                            );

                            match convert_result.map_err(&mut record_error) {
                                Ok(_) => {
                                    if self.yuv_converter.output_texture().is_some() {
                                        self.pending_copy = Some(PendingTextureCopy {
                                            width: frame_w,
                                            height: frame_h,
                                            dst_texture_index: next_texture,
                                        });
                                        true
                                    } else {
                                        false
                                    }
                                }
                                Err(_) => false,
                            }
                        } else {
                            false
                        }
                    } else if let (Some(y_data), Some(uv_data)) =
                        (screen_frame.y_plane(), screen_frame.uv_plane())
                    {
                        let y_stride = screen_frame.y_stride();
                        let uv_stride = screen_frame.uv_stride();
                        let convert_result = self.yuv_converter.convert_nv12_cpu(
                            device,
                            queue,
                            y_data,
                            uv_data,
                            source_size.x,
                            source_size.y,
                            y_stride,
                            uv_stride,
                        );

                        match convert_result.map_err(&mut record_error) {
                            Ok(_) => {
                                if self.yuv_converter.output_texture().is_some() {
                                    self.pending_copy = Some(PendingTextureCopy {
                                        width: frame_w,
                                        height: frame_h,
                                        dst_texture_index: next_texture,
                                    });
                                    true
                                } else {
                                    false
                                }
                            }
                            Err(_) => false,
                        }
                    } else {
                        false
                    }

                    #[cfg(target_os = "windows")]
                    {
                        let mut d3d11_succeeded = false;

                        if self.yuv_converter.is_using_zero_copy()
                            && let (Some(y_handle), Some(uv_handle)) = (
                                screen_frame.d3d11_y_handle(),
                                screen_frame.d3d11_uv_handle(),
                            )
                            && self
                                .yuv_converter
                                .convert_nv12_from_d3d11_shared_handles(
                                    device,
                                    queue,
                                    y_handle,
                                    uv_handle,
                                    actual_width,
                                    actual_height,
                                )
                                .map_err(&mut record_error)
                                .is_ok()
                            && self.yuv_converter.output_texture().is_some()
                        {
                            self.pending_copy = Some(PendingTextureCopy {
                                width: frame_w,
                                height: frame_h,
                                dst_texture_index: next_texture,
                            });
                            d3d11_succeeded = true;
                        }

                        if d3d11_succeeded {
                            true
                        } else if let (Some(y_data), Some(uv_data)) =
                            (screen_frame.y_plane(), screen_frame.uv_plane())
                        {
                            let y_stride = screen_frame.y_stride();
                            let uv_stride = screen_frame.uv_stride();

                            let convert_ok = if self.prefer_cpu_conversion {
                                self.yuv_converter
                                    .convert_nv12_cpu(
                                        device,
                                        queue,
                                        y_data,
                                        uv_data,
                                        actual_width,
                                        actual_height,
                                        y_stride,
                                        uv_stride,
                                    )
                                    .map_err(&mut record_error)
                                    .is_ok()
                            } else {
                                self.yuv_converter
                                    .convert_nv12(
                                        device,
                                        queue,
                                        y_data,
                                        uv_data,
                                        actual_width,
                                        actual_height,
                                        y_stride,
                                        uv_stride,
                                    )
                                    .map_err(&mut record_error)
                                    .is_ok()
                            };

                            let has_output = self.yuv_converter.output_texture().is_some();

                            if convert_ok && has_output {
                                self.pending_copy = Some(PendingTextureCopy {
                                    width: frame_w,
                                    height: frame_h,
                                    dst_texture_index: next_texture,
                                });
                                true
                            } else {
                                false
                            }
                        } else {
                            self.try_d3d11_staging_fallback(
                                device,
                                queue,
                                screen_frame,
                                actual_width,
                                actual_height,
                                next_texture,
                            )
                            .map_err(&mut record_error)
                            .unwrap_or(false)
                        }
                    }

                    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
                    {
                        #[cfg(target_os = "linux")]
                        let cuda_result = screen_frame.cuda_nv12().map(|cuda| {
                            let converted = self
                                .yuv_converter
                                .convert_nv12_cuda(device, queue, cuda)
                                .map(|_| ());
                            match converted {
                                Ok(()) if self.yuv_converter.output_texture().is_some() => {
                                    self.pending_copy = Some(PendingTextureCopy {
                                        width: frame_w,
                                        height: frame_h,
                                        dst_texture_index: next_texture,
                                    });
                                    true
                                }
                                Ok(()) => false,
                                Err(error) => {
                                    if error.should_warn_for_extent(
                                        source_extent,
                                        &mut self.last_rejected_extent,
                                    ) {
                                        tracing::warn!(%error, "CUDA frame conversion failed");
                                    }
                                    record_error(error);
                                    false
                                }
                            }
                        });
                        #[cfg(not(target_os = "linux"))]
                        let cuda_result: Option<bool> = None;
                        if let Some(converted) = cuda_result {
                            converted
                        } else if let (Some(y_data), Some(uv_data)) =
                            (screen_frame.y_plane(), screen_frame.uv_plane())
                        {
                            let y_stride = screen_frame.y_stride();
                            let uv_stride = screen_frame.uv_stride();

                            let convert_result = if self.prefer_cpu_conversion {
                                self.yuv_converter.convert_nv12_cpu(
                                    device,
                                    queue,
                                    y_data,
                                    uv_data,
                                    source_size.x,
                                    source_size.y,
                                    y_stride,
                                    uv_stride,
                                )
                            } else {
                                self.yuv_converter.convert_nv12(
                                    device,
                                    queue,
                                    y_data,
                                    uv_data,
                                    source_size.x,
                                    source_size.y,
                                    y_stride,
                                    uv_stride,
                                )
                            };

                            match convert_result.map_err(&mut record_error) {
                                Ok(_) => {
                                    if self.yuv_converter.output_texture().is_some() {
                                        self.pending_copy = Some(PendingTextureCopy {
                                            width: frame_w,
                                            height: frame_h,
                                            dst_texture_index: next_texture,
                                        });
                                        true
                                    } else {
                                        false
                                    }
                                }
                                Err(_) => false,
                            }
                        } else {
                            false
                        }
                    }
                }
                PixelFormat::Yuv420p => {
                    let y_plane = screen_frame.y_plane();
                    let u_plane = screen_frame.u_plane();
                    let v_plane = screen_frame.v_plane();

                    if let (Some(y_data), Some(u_data), Some(v_data)) = (y_plane, u_plane, v_plane)
                    {
                        let convert_result = if self.prefer_cpu_conversion {
                            self.yuv_converter.convert_yuv420p_cpu(
                                device,
                                queue,
                                y_data,
                                u_data,
                                v_data,
                                source_size.x,
                                source_size.y,
                                screen_frame.y_stride(),
                                screen_frame.uv_stride(),
                            )
                        } else {
                            self.yuv_converter.convert_yuv420p(
                                device,
                                queue,
                                y_data,
                                u_data,
                                v_data,
                                source_size.x,
                                source_size.y,
                                screen_frame.y_stride(),
                                screen_frame.uv_stride(),
                            )
                        };

                        match convert_result.map_err(&mut record_error) {
                            Ok(_) => {
                                if self.yuv_converter.output_texture().is_some() {
                                    self.pending_copy = Some(PendingTextureCopy {
                                        width: frame_w,
                                        height: frame_h,
                                        dst_texture_index: next_texture,
                                    });
                                    true
                                } else {
                                    false
                                }
                            }
                            Err(_) => false,
                        }
                    } else {
                        false
                    }
                }
            };

            if frame_uploaded {
                self.last_rejected_extent = None;
                self.last_recording_time = Some(current_recording_time);
                self.last_frame_storage = Some(frame_storage);
                self.current_texture = next_texture;
                self.has_valid_frame = true;
                self.uploaded_extent = (frame_w, frame_h);
                self.frame_id = self.frame_id.wrapping_add(1);
            } else if upload_error.is_none_or(|error| {
                error.should_warn_for_extent(source_extent, &mut self.last_rejected_extent)
            }) {
                tracing::warn!(
                    recording_time = current_recording_time,
                    width = actual_width,
                    height = actual_height,
                    format = ?format,
                    "Display frame upload failed"
                );
            }
        }

        let uniforms = self.resolve_enhancement(device, uniforms);
        let uniforms = self.scale_uploaded_uniforms(uniforms, actual_width, actual_height);
        self.uniforms_buffer.write(queue, &uniforms);
        (
            (skipped && self.has_valid_frame) || frame_uploaded,
            actual_width,
            actual_height,
        )
    }

    pub fn prepare_with_encoder(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        segment_frames: &DecodedSegmentFrames,
        uniforms: CompositeVideoFrameUniforms,
        encoder: &mut wgpu::CommandEncoder,
    ) -> bool {
        self.pending_copy = None;

        let Some(screen_frame) = &segment_frames.screen_frame else {
            tracing::debug!(
                "DisplayLayer::prepare_with_encoder - screen_frame is None, skipping display rendering"
            );
            self.pending_enhancement = None;
            self.uniforms_buffer.write(queue, &uniforms);
            return false;
        };

        let actual_width = screen_frame.width();
        let actual_height = screen_frame.height();
        let source_size = XY::new(actual_width, actual_height);
        let format = screen_frame.format();
        self.yuv_converter.set_matrix(screen_frame.matrix());
        let current_recording_time = segment_frames.recording_time;
        let frame_storage = screen_frame.storage_identity();

        let (frame_w, frame_h) =
            self.select_frame_extent(format, &uniforms, actual_width, actual_height);
        let frame_extent = (frame_w, frame_h);
        let skipped = (self
            .last_frame_storage
            .as_ref()
            .is_some_and(|last| last.matches(&frame_storage))
            || self
                .last_recording_time
                .is_some_and(|last| (last - current_recording_time).abs() < 0.001))
            && self.uploaded_extent == frame_extent;

        let mut frame_uploaded = false;

        if !skipped {
            let next_texture = 1 - self.current_texture;

            if self.frame_textures[next_texture].width() != frame_w
                || self.frame_textures[next_texture].height() != frame_h
            {
                self.frame_textures[next_texture] =
                    CompositeVideoFramePipeline::create_frame_texture(device, frame_w, frame_h);
                self.frame_texture_views[next_texture] =
                    self.frame_textures[next_texture].create_view(&Default::default());

                self.bind_groups[next_texture] = Some(self.pipeline.bind_group(
                    device,
                    self.uniforms_buffer.buffer(),
                    &self.frame_texture_views[next_texture],
                ));
            }

            #[cfg(target_os = "macos")]
            let mut frame_source = None;

            let source_extent = (actual_width, actual_height);
            let mut upload_error = None;
            let mut record_error = |error| upload_error = Some(error);
            frame_uploaded = match format {
                PixelFormat::Rgba => {
                    let frame_data = screen_frame.data();
                    let src_bytes_per_row = source_size.x * 4;

                    queue.write_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &self.frame_textures[next_texture],
                            mip_level: 0,
                            origin: wgpu::Origin3d::ZERO,
                            aspect: wgpu::TextureAspect::All,
                        },
                        frame_data,
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(src_bytes_per_row),
                            rows_per_image: Some(source_size.y),
                        },
                        wgpu::Extent3d {
                            width: source_size.x,
                            height: source_size.y,
                            depth_or_array_layers: 1,
                        },
                    );
                    true
                }
                PixelFormat::Nv12 => {
                    #[cfg(target_os = "windows")]
                    let d3d11_zero_copy_succeeded = {
                        let mut succeeded = false;
                        if !self.prefer_cpu_conversion
                            && self.yuv_converter.is_using_zero_copy()
                            && let (Some(y_handle), Some(uv_handle)) = (
                                screen_frame.d3d11_y_handle(),
                                screen_frame.d3d11_uv_handle(),
                            )
                            && self
                                .yuv_converter
                                .convert_nv12_from_d3d11_shared_handles(
                                    device,
                                    queue,
                                    y_handle,
                                    uv_handle,
                                    actual_width,
                                    actual_height,
                                )
                                .map_err(&mut record_error)
                                .is_ok()
                            && self.yuv_converter.output_texture().is_some()
                        {
                            self.pending_copy = Some(PendingTextureCopy {
                                width: frame_w,
                                height: frame_h,
                                dst_texture_index: next_texture,
                            });
                            succeeded = true;
                        }
                        succeeded
                    };

                    #[cfg(target_os = "windows")]
                    if d3d11_zero_copy_succeeded {
                        true
                    } else if !self.prefer_cpu_conversion {
                        if let (Some(y_data), Some(uv_data)) =
                            (screen_frame.y_plane(), screen_frame.uv_plane())
                        {
                            let y_stride = screen_frame.y_stride();
                            let uv_stride = screen_frame.uv_stride();

                            let convert_result = self.yuv_converter.convert_nv12_to_encoder(
                                device,
                                queue,
                                encoder,
                                y_data,
                                uv_data,
                                actual_width,
                                actual_height,
                                y_stride,
                                uv_stride,
                            );

                            match convert_result.map_err(&mut record_error) {
                                Ok(_) => {
                                    if self.yuv_converter.output_texture().is_some() {
                                        self.pending_copy = Some(PendingTextureCopy {
                                            width: frame_w,
                                            height: frame_h,
                                            dst_texture_index: next_texture,
                                        });
                                        true
                                    } else {
                                        false
                                    }
                                }
                                Err(_) => false,
                            }
                        } else {
                            self.try_d3d11_staging_fallback(
                                device,
                                queue,
                                screen_frame,
                                actual_width,
                                actual_height,
                                next_texture,
                            )
                            .map_err(&mut record_error)
                            .unwrap_or(false)
                        }
                    } else if let (Some(y_data), Some(uv_data)) =
                        (screen_frame.y_plane(), screen_frame.uv_plane())
                    {
                        let y_stride = screen_frame.y_stride();
                        let uv_stride = screen_frame.uv_stride();
                        let convert_result = self.yuv_converter.convert_nv12_cpu(
                            device,
                            queue,
                            y_data,
                            uv_data,
                            actual_width,
                            actual_height,
                            y_stride,
                            uv_stride,
                        );

                        match convert_result.map_err(&mut record_error) {
                            Ok(_) => {
                                if self.yuv_converter.output_texture().is_some() {
                                    self.pending_copy = Some(PendingTextureCopy {
                                        width: frame_w,
                                        height: frame_h,
                                        dst_texture_index: next_texture,
                                    });
                                    true
                                } else {
                                    false
                                }
                            }
                            Err(_) => false,
                        }
                    } else {
                        self.try_d3d11_staging_fallback(
                            device,
                            queue,
                            screen_frame,
                            actual_width,
                            actual_height,
                            next_texture,
                        )
                        .map_err(&mut record_error)
                        .unwrap_or(false)
                    }

                    #[cfg(not(target_os = "windows"))]
                    if !self.prefer_cpu_conversion {
                        #[cfg(target_os = "macos")]
                        let converted_into_frame = {
                            frame_source = screen_frame
                                .with_image_buf(|image_buf| {
                                    self.yuv_converter
                                        .convert_nv12_from_iosurface_into(
                                            device,
                                            encoder,
                                            image_buf,
                                            &self.frame_texture_views[next_texture],
                                        )
                                        .map_err(&mut record_error)
                                        .ok()
                                })
                                .flatten();
                            frame_source.is_some()
                        };
                        #[cfg(not(target_os = "macos"))]
                        let converted_into_frame = false;
                        // Submitted ahead of `encoder`, so the conversion
                        // lands before the pending copy recorded below.
                        #[cfg(target_os = "linux")]
                        let iosurface_converted = screen_frame.cuda_nv12().is_some_and(|cuda| {
                            self.yuv_converter
                                .convert_nv12_cuda(device, queue, cuda)
                                .inspect_err(|error| {
                                    if error.should_warn_for_extent(
                                        source_extent,
                                        &mut self.last_rejected_extent,
                                    ) {
                                        tracing::warn!(%error, "CUDA frame conversion failed");
                                    }
                                })
                                .map_err(&mut record_error)
                                .is_ok()
                        });
                        #[cfg(not(target_os = "linux"))]
                        let iosurface_converted = false;

                        if converted_into_frame {
                            true
                        } else if iosurface_converted
                            && self.yuv_converter.output_texture().is_some()
                        {
                            self.pending_copy = Some(PendingTextureCopy {
                                width: frame_w,
                                height: frame_h,
                                dst_texture_index: next_texture,
                            });
                            true
                        } else if let (Some(y_data), Some(uv_data)) =
                            (screen_frame.y_plane(), screen_frame.uv_plane())
                        {
                            let y_stride = screen_frame.y_stride();
                            let uv_stride = screen_frame.uv_stride();

                            let convert_result = self.yuv_converter.convert_nv12_to_encoder(
                                device,
                                queue,
                                encoder,
                                y_data,
                                uv_data,
                                source_size.x,
                                source_size.y,
                                y_stride,
                                uv_stride,
                            );

                            match convert_result.map_err(&mut record_error) {
                                Ok(_) => {
                                    if self.yuv_converter.output_texture().is_some() {
                                        self.pending_copy = Some(PendingTextureCopy {
                                            width: frame_w,
                                            height: frame_h,
                                            dst_texture_index: next_texture,
                                        });
                                        true
                                    } else {
                                        false
                                    }
                                }
                                Err(_) => false,
                            }
                        } else {
                            false
                        }
                    } else if let (Some(y_data), Some(uv_data)) =
                        (screen_frame.y_plane(), screen_frame.uv_plane())
                    {
                        let y_stride = screen_frame.y_stride();
                        let uv_stride = screen_frame.uv_stride();
                        let convert_result = self.yuv_converter.convert_nv12_cpu(
                            device,
                            queue,
                            y_data,
                            uv_data,
                            source_size.x,
                            source_size.y,
                            y_stride,
                            uv_stride,
                        );

                        match convert_result.map_err(&mut record_error) {
                            Ok(_) => {
                                if self.yuv_converter.output_texture().is_some() {
                                    self.pending_copy = Some(PendingTextureCopy {
                                        width: frame_w,
                                        height: frame_h,
                                        dst_texture_index: next_texture,
                                    });
                                    true
                                } else {
                                    false
                                }
                            }
                            Err(_) => false,
                        }
                    } else {
                        false
                    }
                }
                PixelFormat::Yuv420p => {
                    let y_plane = screen_frame.y_plane();
                    let u_plane = screen_frame.u_plane();
                    let v_plane = screen_frame.v_plane();

                    if let (Some(y_data), Some(u_data), Some(v_data)) = (y_plane, u_plane, v_plane)
                    {
                        let convert_result = if self.prefer_cpu_conversion {
                            self.yuv_converter.convert_yuv420p_cpu(
                                device,
                                queue,
                                y_data,
                                u_data,
                                v_data,
                                source_size.x,
                                source_size.y,
                                screen_frame.y_stride(),
                                screen_frame.uv_stride(),
                            )
                        } else {
                            self.yuv_converter.convert_yuv420p_to_encoder(
                                device,
                                queue,
                                encoder,
                                y_data,
                                u_data,
                                v_data,
                                source_size.x,
                                source_size.y,
                                screen_frame.y_stride(),
                                screen_frame.uv_stride(),
                            )
                        };

                        match convert_result.map_err(&mut record_error) {
                            Ok(_) => {
                                if self.yuv_converter.output_texture().is_some() {
                                    self.pending_copy = Some(PendingTextureCopy {
                                        width: frame_w,
                                        height: frame_h,
                                        dst_texture_index: next_texture,
                                    });
                                    true
                                } else {
                                    false
                                }
                            }
                            Err(_) => false,
                        }
                    } else {
                        false
                    }
                }
            };

            if frame_uploaded {
                self.last_rejected_extent = None;
                #[cfg(target_os = "macos")]
                RetainedImageBuf::replace(
                    queue,
                    &mut self.frame_sources[next_texture],
                    frame_source,
                );
                self.last_recording_time = Some(current_recording_time);
                self.last_frame_storage = Some(frame_storage);
                self.current_texture = next_texture;
                self.has_valid_frame = true;
                self.uploaded_extent = (frame_w, frame_h);
                self.frame_id = self.frame_id.wrapping_add(1);
            } else if upload_error.is_none_or(|error| {
                error.should_warn_for_extent(source_extent, &mut self.last_rejected_extent)
            }) {
                tracing::warn!(
                    recording_time = current_recording_time,
                    width = actual_width,
                    height = actual_height,
                    format = ?format,
                    "Display frame upload failed"
                );
            }
        }

        let uniforms = self.resolve_enhancement(device, uniforms);
        let uniforms = self.scale_uploaded_uniforms(uniforms, actual_width, actual_height);
        self.uniforms_buffer.write(queue, &uniforms);
        (skipped && self.has_valid_frame) || frame_uploaded
    }

    pub fn copy_to_texture(&mut self, encoder: &mut wgpu::CommandEncoder) {
        let Some(pending) = self.pending_copy.take() else {
            return;
        };

        let Some(src_texture) = self.yuv_converter.output_texture() else {
            tracing::warn!("copy_to_texture: no source texture from YUV converter");
            return;
        };

        encoder.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo {
                texture: src_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyTextureInfo {
                texture: &self.frame_textures[pending.dst_texture_index],
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::Extent3d {
                width: pending.width,
                height: pending.height,
                depth_or_array_layers: 1,
            },
        );
    }

    pub fn render(&self, pass: &mut wgpu::RenderPass<'_>) {
        if !self.has_valid_frame {
            return;
        }

        if let Some(bind_group) = self
            .enhanced_bind_group
            .as_ref()
            .or(self.bind_groups[self.current_texture].as_ref())
        {
            pass.set_pipeline(self.uniforms_buffer.pipeline(&self.pipeline));
            pass.set_bind_group(0, bind_group, &[]);
            pass.draw(0..3, 0..1);
        } else {
            tracing::warn!(
                current_texture_index = self.current_texture,
                "DisplayLayer::render - no bind group available"
            );
        }
    }

    pub fn has_valid_frame(&self) -> bool {
        self.has_valid_frame
    }

    pub fn prepare_for_video_dimensions(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        if let Err(e) = self
            .yuv_converter
            .prepare_for_dimensions(device, width, height)
        {
            if e.should_warn_for_extent((width, height), &mut self.last_rejected_extent) {
                tracing::warn!(
                    width = width,
                    height = height,
                    error = ?e,
                    "Failed to pre-allocate YUV converter textures"
                );
            }
        } else {
            self.last_rejected_extent = None;
        }
    }
}
