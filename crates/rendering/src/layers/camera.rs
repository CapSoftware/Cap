use cap_project::XY;
use std::sync::Arc;

use crate::{
    CompositeVideoFrameUniforms, DecodedFrame, PixelFormat,
    composite_frame::{CompositeUniformsBuffer, CompositeVideoFramePipeline},
    decoder::DecodedFrameStorageIdentity,
    yuv_converter::{YuvConverterPipelines, YuvToRgbaConverter},
};

#[cfg(target_os = "macos")]
use crate::yuv_converter::RetainedImageBuf;

pub struct CameraLayer {
    frame_textures: [wgpu::Texture; 2],
    frame_texture_views: [wgpu::TextureView; 2],
    current_texture: usize,
    uniforms_buffer: CompositeUniformsBuffer,
    bind_groups: [Option<wgpu::BindGroup>; 2],
    pipeline: Arc<CompositeVideoFramePipeline>,
    hidden: bool,
    last_recording_time: Option<f32>,
    last_frame_storage: Option<DecodedFrameStorageIdentity>,
    yuv_converter: YuvToRgbaConverter,
    #[cfg(target_os = "macos")]
    frame_sources: [Option<RetainedImageBuf>; 2],
    #[cfg(target_os = "macos")]
    segmentation_source: Option<SegmentationSource>,
    blur_bind_group: Option<wgpu::BindGroup>,
    blur_active: bool,
    blur_cache: Option<BlurCacheEntry>,
}

#[derive(Clone, Copy)]
struct BlurCacheEntry {
    recording_time: f32,
    mode: cap_camera_effects::BlurMode,
    texture_idx: usize,
    output_generation: u64,
}

impl CameraLayer {
    /// Forget the last frame shown, as a new layer would: the next render of
    /// a reused layer set starts somewhere else in the recording.
    pub(crate) fn reset_frame_state(&mut self) {
        self.last_recording_time = None;
        self.last_frame_storage = None;
        self.blur_cache = None;
        #[cfg(target_os = "macos")]
        {
            self.segmentation_source = None;
        }
    }

    #[allow(dead_code)]
    pub fn new(device: &wgpu::Device) -> Self {
        Self::new_with_all_shared_pipelines(
            device,
            Arc::new(YuvConverterPipelines::new(device)),
            Arc::new(CompositeVideoFramePipeline::new(device)),
        )
    }

    pub fn new_with_all_shared_pipelines(
        device: &wgpu::Device,
        yuv_pipelines: Arc<YuvConverterPipelines>,
        composite_pipeline: Arc<CompositeVideoFramePipeline>,
    ) -> Self {
        let frame_texture_0 = CompositeVideoFramePipeline::create_frame_texture(device, 1, 1);
        let frame_texture_1 = CompositeVideoFramePipeline::create_frame_texture(device, 1, 1);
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

        Self {
            frame_textures: [frame_texture_0, frame_texture_1],
            frame_texture_views: [frame_texture_view_0, frame_texture_view_1],
            current_texture: 0,
            uniforms_buffer,
            bind_groups: [bind_group_0, bind_group_1],
            pipeline: composite_pipeline,
            hidden: false,
            last_recording_time: None,
            last_frame_storage: None,
            yuv_converter,
            #[cfg(target_os = "macos")]
            frame_sources: [None, None],
            #[cfg(target_os = "macos")]
            segmentation_source: None,
            blur_bind_group: None,
            blur_active: false,
            blur_cache: None,
        }
    }

    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        uniforms: Option<CompositeVideoFrameUniforms>,
        frame_data: Option<(XY<u32>, &DecodedFrame, f32)>,
    ) {
        self.blur_active = false;

        let Some(uniforms) = uniforms else {
            self.hidden = true;
            return;
        };

        let has_previous_frame = self.last_recording_time.is_some();
        self.hidden = frame_data.is_none() && !has_previous_frame;

        self.uniforms_buffer.write(queue, &uniforms);

        let Some((frame_size, camera_frame, recording_time)) = frame_data else {
            return;
        };

        let format = camera_frame.format();
        self.yuv_converter.set_matrix(camera_frame.matrix());
        let frame_storage = camera_frame.storage_identity();

        let is_same_frame = self
            .last_frame_storage
            .as_ref()
            .is_some_and(|last| last.matches(&frame_storage))
            || self
                .last_recording_time
                .is_some_and(|last| (last - recording_time).abs() < 0.001);

        if !is_same_frame {
            #[cfg(target_os = "macos")]
            {
                self.segmentation_source = None;
            }
            let next_texture = 1 - self.current_texture;

            self.resize_frame_texture(device, next_texture, frame_size.x, frame_size.y);

            match format {
                PixelFormat::Rgba => {
                    let frame_data_bytes = camera_frame.data();
                    let src_bytes_per_row = frame_size.x * 4;

                    queue.write_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &self.frame_textures[next_texture],
                            mip_level: 0,
                            origin: wgpu::Origin3d::ZERO,
                            aspect: wgpu::TextureAspect::All,
                        },
                        frame_data_bytes,
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(src_bytes_per_row),
                            rows_per_image: Some(frame_size.y),
                        },
                        wgpu::Extent3d {
                            width: frame_size.x,
                            height: frame_size.y,
                            depth_or_array_layers: 1,
                        },
                    );
                }
                PixelFormat::Nv12 => {
                    if let Err(e) = self.yuv_converter.prepare_for_dimensions(
                        device,
                        frame_size.x,
                        frame_size.y,
                    ) {
                        tracing::warn!(error = %e, "YUV converter prepare failed");
                        return;
                    }

                    #[cfg(target_os = "windows")]
                    {
                        if let Some(nv12_texture) = camera_frame.d3d11_texture_backing() {
                            if let Ok(d3d11_device) = unsafe { nv12_texture.GetDevice() } {
                                if let Ok(d3d11_context) =
                                    unsafe { d3d11_device.GetImmediateContext() }
                                {
                                    if self
                                        .yuv_converter
                                        .convert_nv12_with_fallback(
                                            device,
                                            queue,
                                            &d3d11_device,
                                            &d3d11_context,
                                            nv12_texture,
                                            camera_frame.d3d11_y_handle(),
                                            camera_frame.d3d11_uv_handle(),
                                            frame_size.x,
                                            frame_size.y,
                                        )
                                        .is_ok()
                                        && self.yuv_converter.output_texture().is_some()
                                    {
                                        self.copy_from_yuv_output(
                                            device,
                                            queue,
                                            next_texture,
                                            frame_size,
                                        );
                                        self.last_recording_time = Some(recording_time);
                                        self.last_frame_storage = Some(frame_storage);
                                        self.current_texture = next_texture;
                                        return;
                                    }
                                } else {
                                    tracing::warn!(
                                        "Failed to get D3D11 immediate context for camera frame"
                                    );
                                }
                            } else {
                                tracing::warn!("Failed to get D3D11 device for camera frame");
                            }
                        }
                    }

                    #[cfg(target_os = "macos")]
                    let iosurface_converted = camera_frame
                        .with_image_buf(|image_buf| {
                            self.yuv_converter
                                .convert_nv12_from_iosurface(device, queue, image_buf)
                                .is_ok()
                        })
                        .unwrap_or(false);
                    #[cfg(target_os = "linux")]
                    let iosurface_converted = camera_frame.cuda_nv12().is_some_and(|cuda| {
                        self.yuv_converter
                            .convert_nv12_cuda(device, queue, cuda)
                            .inspect_err(|error| {
                                tracing::warn!(%error, "CUDA camera frame conversion failed")
                            })
                            .is_ok()
                    });
                    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
                    let iosurface_converted = false;

                    if iosurface_converted && self.yuv_converter.output_texture().is_some() {
                        self.copy_from_yuv_output(device, queue, next_texture, frame_size);
                    } else if let (Some(y_data), Some(uv_data)) =
                        (camera_frame.y_plane(), camera_frame.uv_plane())
                        && self
                            .yuv_converter
                            .convert_nv12(
                                device,
                                queue,
                                y_data,
                                uv_data,
                                frame_size.x,
                                frame_size.y,
                                camera_frame.y_stride(),
                                camera_frame.uv_stride(),
                            )
                            .is_ok()
                    {
                        self.copy_from_yuv_output(device, queue, next_texture, frame_size);
                    }
                }
                PixelFormat::Yuv420p => {
                    if let Err(e) = self.yuv_converter.prepare_for_dimensions(
                        device,
                        frame_size.x,
                        frame_size.y,
                    ) {
                        tracing::warn!(error = %e, "YUV converter prepare failed");
                        return;
                    }

                    if let (Some(y_data), Some(u_data), Some(v_data)) = (
                        camera_frame.y_plane(),
                        camera_frame.u_plane(),
                        camera_frame.v_plane(),
                    ) && self
                        .yuv_converter
                        .convert_yuv420p(
                            device,
                            queue,
                            y_data,
                            u_data,
                            v_data,
                            frame_size.x,
                            frame_size.y,
                            camera_frame.y_stride(),
                            camera_frame.uv_stride(),
                        )
                        .is_ok()
                    {
                        self.copy_from_yuv_output(device, queue, next_texture, frame_size);
                    }
                }
            }

            self.last_recording_time = Some(recording_time);
            self.last_frame_storage = Some(frame_storage);
            self.current_texture = next_texture;
        } else {
            self.last_recording_time = Some(recording_time);
        }
    }

    fn copy_from_yuv_output(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        next_texture: usize,
        frame_size: XY<u32>,
    ) {
        if let Some(output_texture) = self.yuv_converter.output_texture() {
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Camera YUV Copy Encoder"),
            });

            encoder.copy_texture_to_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: output_texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyTextureInfo {
                    texture: &self.frame_textures[next_texture],
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::Extent3d {
                    width: frame_size.x,
                    height: frame_size.y,
                    depth_or_array_layers: 1,
                },
            );

            let _submission_index = queue.submit(std::iter::once(encoder.finish()));
        }
    }

    fn copy_from_yuv_output_to_encoder(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        next_texture: usize,
        frame_size: XY<u32>,
    ) {
        if let Some(output_texture) = self.yuv_converter.output_texture() {
            encoder.copy_texture_to_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: output_texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyTextureInfo {
                    texture: &self.frame_textures[next_texture],
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::Extent3d {
                    width: frame_size.x,
                    height: frame_size.y,
                    depth_or_array_layers: 1,
                },
            );
        }
    }

    pub fn prepare_with_encoder(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        uniforms: Option<CompositeVideoFrameUniforms>,
        frame_data: Option<(XY<u32>, &DecodedFrame, f32)>,
        encoder: &mut wgpu::CommandEncoder,
    ) {
        self.blur_active = false;

        let Some(uniforms) = uniforms else {
            self.hidden = true;
            return;
        };

        let has_previous_frame = self.last_recording_time.is_some();
        self.hidden = frame_data.is_none() && !has_previous_frame;

        self.uniforms_buffer.write(queue, &uniforms);

        let Some((frame_size, camera_frame, recording_time)) = frame_data else {
            return;
        };

        let format = camera_frame.format();
        self.yuv_converter.set_matrix(camera_frame.matrix());
        let frame_storage = camera_frame.storage_identity();

        let is_same_frame = self
            .last_frame_storage
            .as_ref()
            .is_some_and(|last| last.matches(&frame_storage))
            || self
                .last_recording_time
                .is_some_and(|last| (last - recording_time).abs() < 0.001);

        if !is_same_frame {
            #[cfg(target_os = "macos")]
            {
                self.segmentation_source = None;
            }
            let next_texture = 1 - self.current_texture;

            self.resize_frame_texture(device, next_texture, frame_size.x, frame_size.y);

            #[cfg(target_os = "macos")]
            let mut frame_source = None;

            match format {
                PixelFormat::Rgba => {
                    let frame_data_bytes = camera_frame.data();
                    let src_bytes_per_row = frame_size.x * 4;

                    queue.write_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &self.frame_textures[next_texture],
                            mip_level: 0,
                            origin: wgpu::Origin3d::ZERO,
                            aspect: wgpu::TextureAspect::All,
                        },
                        frame_data_bytes,
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(src_bytes_per_row),
                            rows_per_image: Some(frame_size.y),
                        },
                        wgpu::Extent3d {
                            width: frame_size.x,
                            height: frame_size.y,
                            depth_or_array_layers: 1,
                        },
                    );
                }
                PixelFormat::Nv12 => {
                    #[cfg(target_os = "macos")]
                    let converted_into_frame = {
                        let imports = camera_frame.iosurface_imports();
                        frame_source = camera_frame
                            .with_image_buf(|image_buf| {
                                self.yuv_converter
                                    .convert_nv12_from_iosurface_into(
                                        device,
                                        encoder,
                                        image_buf,
                                        &self.frame_texture_views[next_texture],
                                        imports.as_deref(),
                                    )
                                    .ok()
                            })
                            .flatten();
                        frame_source.is_some()
                    };
                    #[cfg(not(target_os = "macos"))]
                    let converted_into_frame = false;

                    if !converted_into_frame {
                        if let Err(e) = self.yuv_converter.prepare_for_dimensions(
                            device,
                            frame_size.x,
                            frame_size.y,
                        ) {
                            tracing::warn!(error = %e, "YUV converter prepare failed");
                            return;
                        }

                        // Submitted on its own ahead of `encoder`, so queue order
                        // still has the conversion land before the copy below.
                        #[cfg(target_os = "linux")]
                        let iosurface_converted = camera_frame.cuda_nv12().is_some_and(|cuda| {
                            self.yuv_converter
                                .convert_nv12_cuda(device, queue, cuda)
                                .inspect_err(|error| {
                                    tracing::warn!(%error, "CUDA camera frame conversion failed")
                                })
                                .is_ok()
                        });
                        #[cfg(not(target_os = "linux"))]
                        let iosurface_converted = false;

                        if iosurface_converted && self.yuv_converter.output_texture().is_some() {
                            self.copy_from_yuv_output_to_encoder(encoder, next_texture, frame_size);
                        } else if let (Some(y_data), Some(uv_data)) =
                            (camera_frame.y_plane(), camera_frame.uv_plane())
                            && self
                                .yuv_converter
                                .convert_nv12_to_encoder(
                                    device,
                                    queue,
                                    encoder,
                                    y_data,
                                    uv_data,
                                    frame_size.x,
                                    frame_size.y,
                                    camera_frame.y_stride(),
                                    camera_frame.uv_stride(),
                                )
                                .is_ok()
                        {
                            self.copy_from_yuv_output_to_encoder(encoder, next_texture, frame_size);
                        }
                    }
                }
                PixelFormat::Yuv420p => {
                    if let Err(e) = self.yuv_converter.prepare_for_dimensions(
                        device,
                        frame_size.x,
                        frame_size.y,
                    ) {
                        tracing::warn!(error = %e, "YUV converter prepare failed");
                        return;
                    }

                    if let (Some(y_data), Some(u_data), Some(v_data)) = (
                        camera_frame.y_plane(),
                        camera_frame.u_plane(),
                        camera_frame.v_plane(),
                    ) && self
                        .yuv_converter
                        .convert_yuv420p_to_encoder(
                            device,
                            queue,
                            encoder,
                            y_data,
                            u_data,
                            v_data,
                            frame_size.x,
                            frame_size.y,
                            camera_frame.y_stride(),
                            camera_frame.uv_stride(),
                        )
                        .is_ok()
                    {
                        self.copy_from_yuv_output_to_encoder(encoder, next_texture, frame_size);
                    }
                }
            }

            #[cfg(target_os = "macos")]
            RetainedImageBuf::replace(queue, &mut self.frame_sources[next_texture], frame_source);
            self.last_recording_time = Some(recording_time);
            self.last_frame_storage = Some(frame_storage);
            self.current_texture = next_texture;
        } else {
            self.last_recording_time = Some(recording_time);
        }
    }

    pub fn source_time_for_blur(&self) -> Option<f32> {
        self.last_recording_time.filter(|_| !self.hidden)
    }

    #[cfg(target_os = "macos")]
    pub fn segmentation_source_for_blur(
        &mut self,
        frame: Option<&DecodedFrame>,
    ) -> Option<cidre::arc::R<cidre::cv::PixelBuf>> {
        if self.hidden {
            return None;
        }
        let Some(frame) = frame else {
            return self
                .segmentation_source
                .as_ref()
                .map(|source| source.0.clone());
        };
        if !self
            .last_frame_storage
            .as_ref()?
            .matches(&frame.storage_identity())
        {
            return None;
        }
        if self.segmentation_source.is_none() {
            let size = XY::new(frame.width(), frame.height());
            self.segmentation_source =
                segmentation_pixel_buffer(frame, size).map(SegmentationSource);
        }
        self.segmentation_source
            .as_ref()
            .map(|source| source.0.clone())
    }

    pub fn source_texture_for_blur(&self) -> Option<&wgpu::Texture> {
        if self.hidden || self.last_recording_time.is_none() {
            return None;
        }
        Some(&self.frame_textures[self.current_texture])
    }

    pub fn attach_shared_blur(
        &mut self,
        device: &wgpu::Device,
        processor: &cap_camera_effects::BlurProcessor,
        mode: cap_camera_effects::BlurMode,
    ) {
        if self.hidden || self.last_recording_time.is_none() {
            return;
        }

        let recording_time = self.last_recording_time.expect("checked above");
        let current = self.current_texture;
        let processor_generation = processor.output_generation();

        let cache_hit = matches!(
            self.blur_cache,
            Some(entry)
                if entry.texture_idx == current
                    && entry.mode == mode
                    && (entry.recording_time - recording_time).abs() < 0.001
                    && entry.output_generation == processor_generation
        ) && self.blur_bind_group.is_some();

        if cache_hit {
            self.blur_active = true;
            return;
        }

        let Some(output_view) = processor.output_view() else {
            return;
        };

        self.blur_bind_group = Some(self.pipeline.bind_group(
            device,
            self.uniforms_buffer.buffer(),
            output_view,
        ));
        self.blur_cache = Some(BlurCacheEntry {
            recording_time,
            mode,
            texture_idx: current,
            output_generation: processor_generation,
        });
        self.blur_active = true;
    }

    pub fn copy_to_texture(&mut self, _encoder: &mut wgpu::CommandEncoder) {}

    pub fn render(&self, pass: &mut wgpu::RenderPass<'_>) {
        if self.hidden {
            return;
        }

        let bind_group = if self.blur_active {
            self.blur_bind_group
                .as_ref()
                .or(self.bind_groups[self.current_texture].as_ref())
        } else {
            self.bind_groups[self.current_texture].as_ref()
        };

        if let Some(bind_group) = bind_group {
            pass.set_pipeline(self.uniforms_buffer.pipeline(&self.pipeline));
            pass.set_bind_group(0, bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
    }

    fn resize_frame_texture(
        &mut self,
        device: &wgpu::Device,
        index: usize,
        width: u32,
        height: u32,
    ) -> bool {
        if self.frame_textures[index].width() == width
            && self.frame_textures[index].height() == height
        {
            return false;
        }
        self.frame_textures[index] =
            CompositeVideoFramePipeline::create_frame_texture(device, width, height);
        self.frame_texture_views[index] =
            self.frame_textures[index].create_view(&Default::default());
        self.bind_groups[index] = Some(self.pipeline.bind_group(
            device,
            self.uniforms_buffer.buffer(),
            &self.frame_texture_views[index],
        ));
        true
    }

    pub fn prepare_for_video_dimensions(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        if let Err(e) = self
            .yuv_converter
            .prepare_for_dimensions(device, width, height)
        {
            tracing::warn!(
                width = width,
                height = height,
                error = ?e,
                "Failed to pre-allocate camera YUV converter textures"
            );
            return;
        }
        let max_dimension = device.limits().max_texture_dimension_2d;
        if width > max_dimension || height > max_dimension {
            tracing::warn!(
                width,
                height,
                max_dimension,
                "Camera frame dimensions exceed the texture limit"
            );
            return;
        }
        let mut resized = false;
        for index in 0..self.frame_textures.len() {
            resized |= self.resize_frame_texture(device, index, width, height);
        }
        if resized {
            self.reset_frame_state();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        CursorEvents, DecodedSegmentFrames, FrameRenderer, ProjectConfiguration, ProjectUniforms,
        RecordingMeta, RenderOptions, RenderVideoConstants, RendererLayers, ZoomTransformTimeline,
    };

    async fn constants() -> RenderVideoConstants {
        let metadata: RecordingMeta = serde_json::from_value(serde_json::json!({
            "pretty_name": "camera texture boundary",
            "display": { "path": "unused.mp4", "fps": 60 },
            "camera": { "path": "unused-camera.mp4", "fps": 60 },
            "audio": null, "cursor": null
        }))
        .unwrap();
        let studio = metadata.studio_meta().unwrap().clone();
        RenderVideoConstants::new_with_options(
            RenderOptions {
                screen_size: XY::new(320, 180),
                camera_size: Some(XY::new(1920, 1080)),
                preserve_screen_alpha: false,
            },
            metadata,
            studio,
        )
        .await
        .expect("A working native WGPU adapter is required")
    }

    fn legacy_layers(constants: &RenderVideoConstants) -> RendererLayers {
        let mut layers = RendererLayers::new(&constants.device, &constants.queue);
        for camera in [&mut layers.camera, &mut layers.camera_only] {
            for index in 0..2 {
                camera.frame_textures[index] = CompositeVideoFramePipeline::create_frame_texture(
                    &constants.device,
                    1920,
                    1080,
                );
                camera.frame_texture_views[index] =
                    camera.frame_textures[index].create_view(&Default::default());
                camera.bind_groups[index] = Some(camera.pipeline.bind_group(
                    &constants.device,
                    camera.uniforms_buffer.buffer(),
                    &camera.frame_texture_views[index],
                ));
            }
        }
        layers
    }

    fn frames(camera: Option<DecodedFrame>, number: u32) -> DecodedSegmentFrames {
        DecodedSegmentFrames {
            screen_size: XY::new(320, 180),
            screen_frame: Some(DecodedFrame::new(
                [17, 43, 89, 255].repeat(320 * 180),
                320,
                180,
            )),
            camera_frame: camera,
            segment_time: number as f32 / 60.0,
            recording_time: number as f32 / 60.0,
            segment_has_camera: true,
            display_placeholder: false,
        }
    }

    async fn pixels(
        constants: &RenderVideoConstants,
        project: &ProjectConfiguration,
        frames: DecodedSegmentFrames,
        layers: &mut RendererLayers,
        ordinary_prepare: bool,
    ) -> Vec<u8> {
        let cursor = CursorEvents::default();
        let size = XY::new(320, 180);
        let zoom = ZoomTransformTimeline::from_project(project, &cursor, 6.0, size);
        let uniforms = ProjectUniforms::new(
            constants,
            &std::sync::Arc::new(project.clone()),
            (frames.segment_time * 60.0).round() as u32,
            60,
            size,
            &cursor,
            &frames,
            6.0,
            &zoom,
        );
        if ordinary_prepare {
            layers
                .prepare(constants, &uniforms, &frames, &cursor, true)
                .await
                .unwrap();
        }
        let mut renderer = FrameRenderer::new(constants);
        let output = renderer
            .render_immediate(frames, uniforms, &cursor, true, layers)
            .await
            .unwrap();
        output
            .data
            .chunks_exact(output.padded_bytes_per_row as usize)
            .flat_map(|row| row[..output.width as usize * 4].iter().copied())
            .collect()
    }

    fn matches_color(pixel: &[u8], expected: [u8; 4]) -> bool {
        pixel
            .iter()
            .zip(expected)
            .all(|(&value, expected)| value.abs_diff(expected) <= 2)
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    #[ignore = "requires a working native WGPU adapter"]
    async fn camera_without_effects_skips_segmentation_copy() {
        let constants = constants().await;
        let mut layers = RendererLayers::new(&constants.device, &constants.queue);
        let mut project = ProjectConfiguration::default();
        project.camera.hide = false;
        let frame = DecodedFrame::new_nv12(vec![128; 320 * 180 * 3 / 2], 320, 180, 320, 320);
        let _output = pixels(
            &constants,
            &project,
            frames(Some(frame.clone()), 180),
            &mut layers,
            false,
        )
        .await;
        assert!(layers.camera.source_texture_for_blur().is_some());
        assert!(layers.camera.segmentation_source.is_none());
        assert!(
            layers
                .camera
                .segmentation_source_for_blur(Some(&frame))
                .is_some()
        );
        assert!(layers.camera.segmentation_source_for_blur(None).is_some());
    }

    #[cfg(target_os = "macos")]
    fn read_segmentation_planes(
        buffer: &mut cidre::cv::PixelBuf,
        width: usize,
        height: usize,
    ) -> (Vec<u8>, Vec<u8>) {
        use cidre::cv;

        assert_eq!(buffer.pixel_format(), cv::PixelFormat::_420V);
        assert_eq!((buffer.width(), buffer.height()), (width, height));
        let (chroma_width, chroma_height) = (width.div_ceil(2), height.div_ceil(2));
        let mut y = Vec::with_capacity(width * height);
        let mut uv = Vec::with_capacity(chroma_width * 2 * chroma_height);
        unsafe {
            buffer
                .lock_base_addr(cv::pixel_buffer::LockFlags::READ_ONLY)
                .result()
                .unwrap();
            let y_stride = buffer.plane_bytes_per_row(0);
            let uv_stride = buffer.plane_bytes_per_row(1);
            let y_base = buffer.plane_base_address(0);
            let uv_base = buffer.plane_base_address(1);
            for row in 0..height {
                y.extend_from_slice(std::slice::from_raw_parts(
                    y_base.add(row * y_stride),
                    width,
                ));
            }
            for row in 0..chroma_height {
                uv.extend_from_slice(std::slice::from_raw_parts(
                    uv_base.add(row * uv_stride),
                    chroma_width * 2,
                ));
            }
            buffer.unlock_lock_base_addr(cv::pixel_buffer::LockFlags::READ_ONLY);
        }
        (y, uv)
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn segmentation_buffer_copies_software_frames_exactly() {
        let (width, height) = (7usize, 5usize);
        let (chroma_width, chroma_height) = (4usize, 3usize);
        let (y_stride, uv_stride) = (16usize, 16usize);
        let luma = |row: usize, col: usize| (row * width + col + 1) as u8;
        let cb = |row: usize, col: usize| (100 + row * chroma_width + col) as u8;
        let cr = |row: usize, col: usize| (200 + row * chroma_width + col) as u8;

        let mut y_plane = vec![0xEE; y_stride * height];
        for row in 0..height {
            for col in 0..width {
                y_plane[row * y_stride + col] = luma(row, col);
            }
        }
        let expected_y: Vec<u8> = (0..height)
            .flat_map(|row| (0..width).map(move |col| luma(row, col)))
            .collect();
        let expected_uv: Vec<u8> = (0..chroma_height)
            .flat_map(|row| (0..chroma_width).flat_map(move |col| [cb(row, col), cr(row, col)]))
            .collect();

        let mut nv12 = y_plane.clone();
        let mut uv_plane = vec![0xEE; uv_stride * chroma_height];
        for row in 0..chroma_height {
            for col in 0..chroma_width {
                uv_plane[row * uv_stride + col * 2] = cb(row, col);
                uv_plane[row * uv_stride + col * 2 + 1] = cr(row, col);
            }
        }
        nv12.extend_from_slice(&uv_plane);
        let nv12 = DecodedFrame::new_nv12(
            nv12,
            width as u32,
            height as u32,
            y_stride as u32,
            uv_stride as u32,
        );

        let mut yuv420p = y_plane;
        let mut u_plane = vec![0xEE; uv_stride * chroma_height];
        let mut v_plane = vec![0xEE; uv_stride * chroma_height];
        for row in 0..chroma_height {
            for col in 0..chroma_width {
                u_plane[row * uv_stride + col] = cb(row, col);
                v_plane[row * uv_stride + col] = cr(row, col);
            }
        }
        yuv420p.extend_from_slice(&u_plane);
        yuv420p.extend_from_slice(&v_plane);
        let yuv420p = DecodedFrame::new_yuv420p(
            yuv420p,
            width as u32,
            height as u32,
            y_stride as u32,
            uv_stride as u32,
        );

        for frame in [&nv12, &yuv420p] {
            let mut buffer =
                segmentation_pixel_buffer(frame, XY::new(width as u32, height as u32)).unwrap();
            let (y, uv) = read_segmentation_planes(&mut buffer, width, height);
            assert_eq!(y, expected_y);
            assert_eq!(uv, expected_uv);
        }

        let rgba = DecodedFrame::new(vec![0; width * height * 4], width as u32, height as u32);
        assert!(segmentation_pixel_buffer(&rgba, XY::new(width as u32, height as u32)).is_none());

        let truncated = DecodedFrame::new_nv12(
            vec![0; y_stride * height],
            width as u32,
            height as u32,
            y_stride as u32,
            uv_stride as u32,
        );
        assert!(
            segmentation_pixel_buffer(&truncated, XY::new(width as u32, height as u32)).is_none()
        );
    }

    #[tokio::test]
    #[ignore = "requires a working native WGPU adapter"]
    async fn camera_setup_keeps_frame_resources_out_of_first_uploads() {
        let constants = constants().await;
        let mut layers = RendererLayers::new(&constants.device, &constants.queue);
        layers.prepare_for_video_dimensions(&constants.device, 320, 180, None, None);
        for camera in [&layers.camera, &layers.camera_only] {
            assert!(
                camera
                    .frame_textures
                    .iter()
                    .all(|texture| { texture.width() == 1 && texture.height() == 1 })
            );
        }
        let initial_resources = (
            layers.camera.frame_textures.clone(),
            layers.camera.frame_texture_views.clone(),
            layers.camera.bind_groups.clone(),
        );
        let max_dimension = constants.device.limits().max_texture_dimension_2d;
        for (width, height) in [(0, 1080), (max_dimension + 1, 2), (2, max_dimension + 1)] {
            layers
                .camera
                .prepare_for_video_dimensions(&constants.device, width, height);
            assert_eq!(layers.camera.frame_textures, initial_resources.0);
            assert_eq!(layers.camera.frame_texture_views, initial_resources.1);
            assert_eq!(layers.camera.bind_groups, initial_resources.2);
        }

        for (width, height) in [(1920, 1080), (1280, 720), (3840, 2160), (1080, 1920)] {
            for camera_only in [false, true] {
                for ordinary_prepare in [false, true] {
                    let mut layers = RendererLayers::new(&constants.device, &constants.queue);
                    layers.prepare_for_video_dimensions(
                        &constants.device,
                        320,
                        180,
                        Some(width),
                        Some(height),
                    );
                    let resources: Vec<_> = [&layers.camera, &layers.camera_only]
                        .into_iter()
                        .map(|camera| {
                            assert!(camera.frame_textures.iter().all(|texture| {
                                texture.width() == width && texture.height() == height
                            }));
                            (
                                camera.frame_textures.clone(),
                                camera.frame_texture_views.clone(),
                                camera.bind_groups.clone(),
                            )
                        })
                        .collect();
                    layers.prepare_for_video_dimensions(
                        &constants.device,
                        320,
                        180,
                        Some(width),
                        Some(height),
                    );
                    let mut project = ProjectConfiguration::default();
                    project.camera.hide = false;
                    if camera_only {
                        project.timeline = Some(
                            serde_json::from_value(serde_json::json!({
                                "segments": [], "zoomSegments": [],
                                "sceneSegments": [{
                                    "start": 2.0, "end": 5.0, "mode": "cameraOnly",
                                    "transitionIn": 0.0, "transitionOut": 0.0
                                }]
                            }))
                            .unwrap(),
                        );
                    }
                    for (number, color) in
                        [[255, 0, 0, 255], [0, 0, 255, 255]].into_iter().enumerate()
                    {
                        let camera = DecodedFrame::new(
                            color.repeat(width as usize * height as usize),
                            width,
                            height,
                        );
                        let output = pixels(
                            &constants,
                            &project,
                            frames(Some(camera), 180 + number as u32),
                            &mut layers,
                            ordinary_prepare,
                        )
                        .await;
                        assert!(
                            output
                                .chunks_exact(4)
                                .filter(|pixel| matches_color(pixel, color))
                                .count()
                                > 100
                        );
                        for (camera, expected) in [&layers.camera, &layers.camera_only]
                            .into_iter()
                            .zip(&resources)
                        {
                            assert_eq!(&camera.frame_textures, &expected.0);
                            assert_eq!(&camera.frame_texture_views, &expected.1);
                            assert_eq!(&camera.bind_groups, &expected.2);
                        }
                    }
                }
            }
        }

        let project = ProjectConfiguration::default();
        let camera = DecodedFrame::new([255, 0, 0, 255].repeat(1920 * 1080), 1920, 1080);
        let input = frames(Some(camera), 180);
        layers.prepare_for_video_dimensions(&constants.device, 320, 180, Some(1920), Some(1080));
        let original = pixels(&constants, &project, input.clone(), &mut layers, false).await;
        layers.prepare_for_video_dimensions(&constants.device, 320, 180, Some(1280), Some(720));
        layers.prepare_for_video_dimensions(&constants.device, 320, 180, Some(1920), Some(1080));
        let repeated = pixels(&constants, &project, input, &mut layers, false).await;
        assert_eq!(original, repeated);
    }

    #[tokio::test]
    #[ignore = "requires a working native WGPU adapter"]
    async fn camera_placeholders_preserve_pixels_through_frame_state_changes() {
        let constants = constants().await;
        for camera_only in [false, true] {
            for ordinary_prepare in [false, true] {
                let mut current = RendererLayers::new(&constants.device, &constants.queue);
                let mut legacy = legacy_layers(&constants);
                for layers in [&mut current, &mut legacy] {
                    layers.prepare_for_video_dimensions(
                        &constants.device,
                        320,
                        180,
                        Some(1920),
                        Some(1080),
                    );
                }
                let mut project = ProjectConfiguration::default();
                project.background.source = cap_project::BackgroundSource::Color {
                    value: [0, 255, 0],
                    alpha: 255,
                };
                project.background.shadow = 0.0;
                project.camera.shadow = 0.0;
                if camera_only {
                    project.timeline = Some(
                        serde_json::from_value(serde_json::json!({
                            "segments": [], "zoomSegments": [],
                            "sceneSegments": [{
                                "start": 2.0, "end": 5.0, "mode": "cameraOnly",
                                "transitionIn": 0.0, "transitionOut": 0.0
                            }]
                        }))
                        .unwrap(),
                    );
                }
                let red = || DecodedFrame::new([255, 0, 0, 255].repeat(1920 * 1080), 1920, 1080);
                let blue = || DecodedFrame::new([0, 0, 255, 255].repeat(1920 * 1080), 1920, 1080);
                let mut nv12 = vec![81; 640 * 360];
                nv12.extend([90, 240].repeat(640 * 360 / 4));
                let mut yuv420p = vec![41; 160 * 90];
                yuv420p.extend(vec![240; 160 * 90 / 4]);
                yuv420p.extend(vec![110; 160 * 90 / 4]);
                let steps = [
                    (None, None, false, false),
                    (Some(red()), Some([255, 0, 0, 255]), false, false),
                    (Some(blue()), Some([0, 0, 255, 255]), false, false),
                    (None, Some([0, 0, 255, 255]), false, false),
                    (None, None, true, false),
                    (None, Some([0, 0, 255, 255]), false, false),
                    (
                        Some(DecodedFrame::new(
                            [255, 0, 0, 255].repeat(160 * 90),
                            160,
                            90,
                        )),
                        Some([255, 0, 0, 255]),
                        false,
                        false,
                    ),
                    (Some(blue()), Some([0, 0, 255, 255]), false, false),
                    (
                        Some(DecodedFrame::new(
                            [255, 0, 0, 255].repeat(640 * 360),
                            640,
                            360,
                        )),
                        Some([255, 0, 0, 255]),
                        false,
                        false,
                    ),
                    (None, None, false, true),
                    (
                        Some(DecodedFrame::new_nv12(nv12, 640, 360, 640, 640)),
                        Some([255, 0, 0, 255]),
                        false,
                        false,
                    ),
                    (
                        Some(DecodedFrame::new_yuv420p(yuv420p, 160, 90, 160, 80)),
                        Some([1, 0, 255, 255]),
                        false,
                        false,
                    ),
                    (Some(blue()), Some([0, 0, 255, 255]), false, false),
                ];
                for (index, (camera, color, hidden, reset)) in steps.into_iter().enumerate() {
                    project.camera.hide = hidden;
                    if reset {
                        current.reset_frame_state();
                        legacy.reset_frame_state();
                    }
                    let frames = frames(camera, 180 + index as u32);
                    let actual = pixels(
                        &constants,
                        &project,
                        frames.clone(),
                        &mut current,
                        ordinary_prepare,
                    )
                    .await;
                    let expected =
                        pixels(&constants, &project, frames, &mut legacy, ordinary_prepare).await;
                    assert_eq!(
                        actual, expected,
                        "step {index}, cameraOnly={camera_only}, ordinary={ordinary_prepare}"
                    );
                    if let Some(color) = color {
                        assert!(
                            actual
                                .chunks_exact(4)
                                .filter(|pixel| matches_color(pixel, color))
                                .count()
                                > 100,
                            "The camera must visibly draw the expected frame at step {index}"
                        );
                    } else {
                        assert!(!actual.chunks_exact(4).any(|pixel| matches_color(
                            pixel,
                            [255, 0, 0, 255]
                        ) || matches_color(
                            pixel,
                            [0, 0, 255, 255]
                        )));
                    }
                }
            }
        }
    }
}

#[cfg(target_os = "macos")]
fn segmentation_pixel_buffer(
    frame: &DecodedFrame,
    size: XY<u32>,
) -> Option<cidre::arc::R<cidre::cv::PixelBuf>> {
    use cidre::{cf, cv};

    if let Some(buffer) = frame.with_image_buf(|buffer| buffer.retained()) {
        return Some(buffer);
    }
    let (width, height) = (size.x as usize, size.y as usize);
    let (chroma_width, chroma_height) = (width.div_ceil(2), height.div_ceil(2));
    let y_stride = frame.y_stride() as usize;
    let uv_stride = frame.uv_stride() as usize;
    let y = frame.y_plane()?;
    let chroma = match frame.format() {
        PixelFormat::Nv12 => Chroma::Interleaved(frame.uv_plane()?),
        PixelFormat::Yuv420p => Chroma::Planar(frame.u_plane()?, frame.v_plane()?),
        PixelFormat::Rgba => return None,
    };
    let fits = |plane: &[u8], stride: usize, row: usize, rows: usize| {
        rows == 0 || (stride >= row && plane.len() >= stride * (rows - 1) + row)
    };
    let chroma_fits = match chroma {
        Chroma::Interleaved(uv) => fits(uv, uv_stride, chroma_width * 2, chroma_height),
        Chroma::Planar(u, v) => {
            fits(u, uv_stride, chroma_width, chroma_height)
                && fits(v, uv_stride, chroma_width, chroma_height)
        }
    };
    if width == 0 || height == 0 || !fits(y, y_stride, width, height) || !chroma_fits {
        return None;
    }

    let surface = cf::Dictionary::new();
    let attributes = cf::Dictionary::with_keys_values(
        &[cv::pixel_buffer::keys::io_surf_props().as_ref()],
        &[surface.as_ref()],
    )?;
    let mut buffer =
        cv::PixelBuf::new(width, height, cv::PixelFormat::_420V, Some(&attributes)).ok()?;
    let matrix = match frame.matrix() {
        crate::cpu_yuv::YuvMatrix::Bt709 => cv::image_buf_attachment::ycbcr_matrix::itu_r_709_2(),
        crate::cpu_yuv::YuvMatrix::Bt601 => cv::image_buf_attachment::ycbcr_matrix::itu_r_601_4(),
    };
    buffer.set_attach(
        cv::image_buf_attachment::keys::ycbcr_matrix(),
        matrix.as_ref(),
        cv::AttachMode::ShouldPropagate,
    );
    unsafe {
        buffer
            .lock_base_addr(cv::pixel_buffer::LockFlags::DEFAULT)
            .result()
            .ok()?;
        let dst_y_stride = buffer.plane_bytes_per_row(0);
        let dst_uv_stride = buffer.plane_bytes_per_row(1);
        let dst_y = buffer.plane_base_address(0).cast_mut();
        let dst_uv = buffer.plane_base_address(1).cast_mut();
        if dst_y.is_null()
            || dst_uv.is_null()
            || dst_y_stride < width
            || dst_uv_stride < chroma_width * 2
        {
            buffer.unlock_lock_base_addr(cv::pixel_buffer::LockFlags::DEFAULT);
            return None;
        }
        for row in 0..height {
            std::ptr::copy_nonoverlapping(
                y.as_ptr().add(row * y_stride),
                dst_y.add(row * dst_y_stride),
                width,
            );
        }
        for row in 0..chroma_height {
            let dst =
                std::slice::from_raw_parts_mut(dst_uv.add(row * dst_uv_stride), chroma_width * 2);
            match chroma {
                Chroma::Interleaved(uv) => {
                    dst.copy_from_slice(&uv[row * uv_stride..row * uv_stride + chroma_width * 2]);
                }
                Chroma::Planar(u, v) => {
                    let u = &u[row * uv_stride..row * uv_stride + chroma_width];
                    let v = &v[row * uv_stride..row * uv_stride + chroma_width];
                    for ((pair, &u), &v) in dst.chunks_exact_mut(2).zip(u).zip(v) {
                        pair[0] = u;
                        pair[1] = v;
                    }
                }
            }
        }
        buffer.unlock_lock_base_addr(cv::pixel_buffer::LockFlags::DEFAULT);
    }
    Some(buffer)
}

#[cfg(target_os = "macos")]
struct SegmentationSource(cidre::arc::R<cidre::cv::PixelBuf>);

#[cfg(target_os = "macos")]
unsafe impl Send for SegmentationSource {}

#[cfg(target_os = "macos")]
unsafe impl Sync for SegmentationSource {}

#[cfg(target_os = "macos")]
#[derive(Clone, Copy)]
enum Chroma<'a> {
    Interleaved(&'a [u8]),
    Planar(&'a [u8], &'a [u8]),
}
