use std::sync::Arc;

use cap_project::{FrameStyle, FrameTheme};

use crate::{
    ProjectUniforms, RenderVideoConstants,
    composite_frame::{
        CompositeUniformsBuffer, CompositeVideoFramePipeline, CompositeVideoFrameUniforms,
    },
    device_frame::{self, DevicePart},
    frame_chrome::{self, DevicePartUniforms},
};

/// Inputs that require re-rasterizing the chrome texture. Zoom and card
/// position are NOT part of the key: the texture is rasterized at the
/// unzoomed card size (supersampled) and the composite pass scales it, so
/// animated frames reuse the cached texture.
#[derive(Clone, PartialEq)]
enum ChromeCacheKey {
    Chrome {
        style: FrameStyle,
        theme: FrameTheme,
        url: String,
        title: String,
        tex_size: (u32, u32),
    },
    Device {
        model: &'static str,
        finish: &'static str,
        landscape: bool,
        part: DevicePart,
        tex_size: (u32, u32),
    },
}

/// One rasterized texture drawn through the shared composite pipeline.
struct ChromeTexture {
    uniforms_buffer: CompositeUniformsBuffer,
    texture: Option<wgpu::Texture>,
    texture_view: Option<wgpu::TextureView>,
    bind_group: Option<wgpu::BindGroup>,
    cache_key: Option<ChromeCacheKey>,
    failed_key: Option<ChromeCacheKey>,
    ready: bool,
}

impl ChromeTexture {
    fn new(device: &wgpu::Device) -> Self {
        Self {
            uniforms_buffer: CompositeUniformsBuffer::new(device),
            texture: None,
            texture_view: None,
            bind_group: None,
            cache_key: None,
            failed_key: None,
            ready: false,
        }
    }

    fn prepare(
        &mut self,
        constants: &RenderVideoConstants,
        pipeline: &CompositeVideoFramePipeline,
        key: ChromeCacheKey,
        tex_size: (u32, u32),
        composite: CompositeVideoFrameUniforms,
        rasterize: impl FnOnce() -> Option<Vec<u8>>,
    ) {
        self.ready = false;
        let (tex_w, tex_h) = tex_size;

        if self.failed_key.as_ref() == Some(&key) {
            return;
        }

        if self.cache_key.as_ref() != Some(&key) {
            let Some(rgba) = rasterize() else {
                // Remember the failure so a bad configuration doesn't
                // re-rasterize every frame; any config change retries.
                self.failed_key = Some(key);
                return;
            };

            if self.texture.as_ref().map(|t| (t.width(), t.height())) != Some((tex_w, tex_h)) {
                let texture = constants.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("FrameChrome texture"),
                    size: wgpu::Extent3d {
                        width: tex_w,
                        height: tex_h,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                });
                self.texture_view = Some(texture.create_view(&Default::default()));
                self.texture = Some(texture);
                self.bind_group = None;
            }

            if let Some(texture) = self.texture.as_ref() {
                constants.queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    &rgba,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(4 * tex_w),
                        rows_per_image: None,
                    },
                    wgpu::Extent3d {
                        width: tex_w,
                        height: tex_h,
                        depth_or_array_layers: 1,
                    },
                );
            }

            self.failed_key = None;
            self.cache_key = Some(key);
        }

        let Some(view) = self.texture_view.as_ref() else {
            return;
        };
        if self.bind_group.is_none() {
            self.bind_group =
                Some(pipeline.bind_group(&constants.device, self.uniforms_buffer.buffer(), view));
        }

        let mut composite = composite;
        composite.frame_size = [tex_w as f32, tex_h as f32];
        composite.crop_bounds = [0.0, 0.0, tex_w as f32, tex_h as f32];
        self.uniforms_buffer.write(&constants.queue, &composite);
        self.ready = true;
    }

    fn render(&self, pipeline: &CompositeVideoFramePipeline, pass: &mut wgpu::RenderPass<'_>) {
        if !self.ready {
            return;
        }
        let Some(bind_group) = self.bind_group.as_ref() else {
            return;
        };
        pass.set_pipeline(self.uniforms_buffer.pipeline(pipeline));
        pass.set_bind_group(0, bind_group, &[]);
        pass.draw(0..3, 0..1);
    }
}

/// Draws decorative frame chrome (macOS window bar, browser toolbar, MacBook
/// body, phone or tablet) behind the display layer, using the shared
/// composite pipeline so the chrome gets the same rounded corners, shadow,
/// border and motion blur treatment as the video card itself. A device's
/// camera cutout is drawn separately, over the video.
pub struct FrameLayer {
    pipeline: Arc<CompositeVideoFramePipeline>,
    chrome: ChromeTexture,
    device_parts: Vec<(DevicePart, ChromeTexture)>,
    device_ready: Vec<DevicePart>,
}

impl FrameLayer {
    pub fn new(device: &wgpu::Device, pipeline: Arc<CompositeVideoFramePipeline>) -> Self {
        Self {
            chrome: ChromeTexture::new(device),
            pipeline,
            device_parts: Vec::new(),
            device_ready: Vec::new(),
        }
    }

    pub fn prepare(&mut self, constants: &RenderVideoConstants, uniforms: &ProjectUniforms) {
        self.chrome.ready = false;
        self.device_ready.clear();
        let Some(chrome) = uniforms.frame_chrome.as_ref() else {
            return;
        };
        if chrome.composite.opacity <= 0.001 {
            return;
        }

        if let Some(device) = chrome.device.as_ref() {
            for part in &device.parts {
                self.prepare_device_part(
                    constants,
                    device.spec,
                    device.finish,
                    device.landscape,
                    part,
                );
            }
            return;
        }

        let (tex_w, tex_h) =
            frame_chrome::chrome_texture_size(chrome.raster_size.x, chrome.raster_size.y);
        let key = ChromeCacheKey::Chrome {
            style: chrome.style,
            theme: chrome.theme,
            url: chrome.url.clone(),
            title: chrome.title.clone(),
            tex_size: (tex_w, tex_h),
        };
        let scale = tex_w as f64 / chrome.raster_size.x.max(1.0);
        let content_h_px = chrome.content_height * scale;
        self.chrome.prepare(
            constants,
            &self.pipeline,
            key,
            (tex_w, tex_h),
            chrome.composite,
            || {
                frame_chrome::rasterize_chrome(
                    chrome.style,
                    chrome.theme,
                    &chrome.url,
                    &chrome.title,
                    tex_w,
                    tex_h,
                    content_h_px,
                )
            },
        );
    }

    fn prepare_device_part(
        &mut self,
        constants: &RenderVideoConstants,
        spec: &'static cap_project::DeviceSpec,
        finish: &'static cap_project::DeviceFinish,
        landscape: bool,
        part: &DevicePartUniforms,
    ) {
        if part.composite.opacity <= 0.001 {
            return;
        }
        let (tex_w, tex_h) =
            frame_chrome::chrome_texture_size(part.raster_size.x, part.raster_size.y);
        let key = ChromeCacheKey::Device {
            model: spec.id,
            finish: finish.id,
            landscape,
            part: part.part,
            tex_size: (tex_w, tex_h),
        };
        let scale = part.px_per_unit * tex_w as f64 / part.raster_size.x.max(1.0);
        let index = match self.device_parts.iter().position(|(p, _)| *p == part.part) {
            Some(index) => index,
            None => {
                self.device_parts
                    .push((part.part, ChromeTexture::new(&constants.device)));
                self.device_parts.len() - 1
            }
        };
        let texture = &mut self.device_parts[index].1;
        let (w, h) = (tex_w as f64, tex_h as f64);
        texture.prepare(
            constants,
            &self.pipeline,
            key,
            (tex_w, tex_h),
            part.composite,
            || {
                let svg = match part.part {
                    DevicePart::Body => {
                        Some(device_frame::body_svg(spec, finish, landscape, w, h, scale))
                    }
                    DevicePart::Edge(edge) => Some(device_frame::edge_svg(
                        spec, finish, edge, landscape, w, h, scale,
                    )),
                    DevicePart::Cutout => device_frame::cutout_svg(spec, landscape, w, h, scale),
                }?;
                frame_chrome::rasterize_svg(&svg, tex_w, tex_h)
            },
        );
        if texture.ready {
            self.device_ready.push(part.part);
        }
    }

    pub fn has_content(&self) -> bool {
        self.chrome.ready
            || self
                .device_ready
                .iter()
                .any(|part| *part != DevicePart::Cutout)
    }

    pub fn has_overlay(&self) -> bool {
        self.device_ready.contains(&DevicePart::Cutout)
    }

    fn device_part(&self, part: DevicePart) -> Option<&ChromeTexture> {
        if !self.device_ready.contains(&part) {
            return None;
        }
        self.device_parts
            .iter()
            .find(|(p, _)| *p == part)
            .map(|(_, texture)| texture)
    }

    pub fn render(&self, pass: &mut wgpu::RenderPass<'_>) {
        self.chrome.render(&self.pipeline, pass);
        if let Some(body) = self.device_part(DevicePart::Body) {
            body.render(&self.pipeline, pass);
        }
        for (part, texture) in &self.device_parts {
            if matches!(part, DevicePart::Edge(_)) && self.device_ready.contains(part) {
                texture.render(&self.pipeline, pass);
            }
        }
    }

    pub fn render_overlay(&self, pass: &mut wgpu::RenderPass<'_>) {
        if let Some(cutout) = self.device_part(DevicePart::Cutout) {
            cutout.render(&self.pipeline, pass);
        }
    }
}
