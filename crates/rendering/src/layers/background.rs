use bytemuck::{Pod, Zeroable};
use cap_project::{AnimatedGradientConfig, BackgroundSource};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::{Mutex, RwLock};
use wgpu::{include_wgsl, util::DeviceExt};

use crate::{ProjectUniforms, RenderVideoConstants, RenderingError, create_shader_render_pipeline};

use super::AnimatedGradientLayer;

const MAX_BACKGROUND_DIMENSION: u32 = 2560;

const DEFAULT_BACKGROUND_CACHE_CAPACITY: usize = 8;

pub fn clean_background_path(path: &str) -> Option<String> {
    if path.is_empty() {
        return None;
    }

    let clean_path = path
        .replace("asset://localhost/", "/")
        .replace("asset://", "")
        .replace("localhost//", "/");

    std::path::Path::new(&clean_path)
        .exists()
        .then_some(clean_path)
}

fn decode_background_rgba(
    path: &str,
    max_dimension: u32,
) -> Result<(Vec<u8>, u32, u32), image::ImageError> {
    let img = image::open(path)?;
    let (source_width, source_height) = (img.width(), img.height());

    if source_width <= max_dimension && source_height <= max_dimension {
        return Ok((img.into_rgba8().into_raw(), source_width, source_height));
    }

    let (width, height) =
        aspect_fit_dimensions(source_width, source_height, max_dimension, max_dimension);
    tracing::info!(
        "Downscaling background image '{}' from {}x{} to {}x{}",
        path,
        source_width,
        source_height,
        width,
        height
    );

    #[cfg(target_os = "macos")]
    {
        let rgba = img.into_rgba8();
        if let Some(scaled) = accelerate_scale_rgba(&rgba, width, height) {
            return Ok((scaled, width, height));
        }
        let scaled =
            image::imageops::resize(&rgba, width, height, image::imageops::FilterType::Triangle);
        Ok((scaled.into_raw(), width, height))
    }

    #[cfg(not(target_os = "macos"))]
    {
        let scaled = img
            .resize(
                max_dimension,
                max_dimension,
                image::imageops::FilterType::Triangle,
            )
            .into_rgba8();
        let (width, height) = scaled.dimensions();
        Ok((scaled.into_raw(), width, height))
    }
}

/// Same rounding as `image::DynamicImage::resize`, so both scalers produce
/// identical output dimensions.
fn aspect_fit_dimensions(width: u32, height: u32, max_width: u32, max_height: u32) -> (u32, u32) {
    let ratio = f64::min(
        f64::from(max_width) / f64::from(width),
        f64::from(max_height) / f64::from(height),
    );
    let fit = |value: u32| ((f64::from(value) * ratio).round() as u32).max(1);
    (fit(width), fit(height))
}

#[cfg(target_os = "macos")]
fn accelerate_scale_rgba(source: &image::RgbaImage, width: u32, height: u32) -> Option<Vec<u8>> {
    use std::ffi::c_void;

    #[repr(C)]
    struct VImageBuffer {
        data: *mut c_void,
        height: usize,
        width: usize,
        row_bytes: usize,
    }

    #[link(name = "Accelerate", kind = "framework")]
    unsafe extern "C" {
        fn vImageScale_ARGB8888(
            src: *const VImageBuffer,
            dest: *const VImageBuffer,
            temp_buffer: *mut c_void,
            flags: u32,
        ) -> isize;
    }

    const K_VIMAGE_HIGH_QUALITY_RESAMPLING: u32 = 8;

    let (source_width, source_height) = source.dimensions();
    if source_width == 0 || source_height == 0 || width == 0 || height == 0 {
        return None;
    }
    let src_row_bytes = (source_width as usize).checked_mul(4)?;
    let dst_row_bytes = (width as usize).checked_mul(4)?;
    let byte_len = dst_row_bytes.checked_mul(height as usize)?;
    let mut output = vec![0u8; byte_len];
    let src = VImageBuffer {
        data: source.as_ptr() as *mut c_void,
        height: source_height as usize,
        width: source_width as usize,
        row_bytes: src_row_bytes,
    };
    let dest = VImageBuffer {
        data: output.as_mut_ptr().cast(),
        height: height as usize,
        width: width as usize,
        row_bytes: dst_row_bytes,
    };

    // vImage resamples the four interleaved 8-bit channels independently, so
    // RGBA order is preserved even though the entry point is named ARGB.
    let error = unsafe {
        vImageScale_ARGB8888(
            &src,
            &dest,
            std::ptr::null_mut(),
            K_VIMAGE_HIGH_QUALITY_RESAMPLING,
        )
    };
    if error != 0 {
        tracing::warn!(
            error,
            "vImageScale_ARGB8888 failed; falling back to image resize"
        );
        return None;
    }
    Some(output)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct FileStamp {
    len: u64,
    modified: Option<std::time::SystemTime>,
}

impl FileStamp {
    fn read(path: &str) -> Option<Self> {
        let metadata = std::fs::metadata(path).ok()?;
        Some(Self {
            len: metadata.len(),
            modified: metadata.modified().ok(),
        })
    }
}

struct CachedBackgroundTexture {
    texture: wgpu::Texture,
    stamp: FileStamp,
    last_used: u64,
}

/// Process-wide cache of decoded background image textures keyed by resolved
/// path and validated against the file's size and modification time.
///
/// Decoding and downscaling large wallpapers is CPU-heavy (tens of milliseconds),
/// so this cache lets the screenshot editor reuse textures across re-selections,
/// re-opens, export and ahead-of-time prewarming instead of paying the cost on
/// every render. Eviction is least-recently-used; an entry that is still bound by
/// a live render stays valid because wgpu keeps the underlying texture alive
/// through the bind group that references it.
pub struct BackgroundTextureCache {
    inner: RwLock<BackgroundTextureCacheInner>,
    in_flight: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    capacity: usize,
}

struct BackgroundTextureCacheInner {
    entries: HashMap<String, CachedBackgroundTexture>,
    counter: u64,
}

impl std::fmt::Debug for BackgroundTextureCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BackgroundTextureCache")
            .field("capacity", &self.capacity)
            .finish_non_exhaustive()
    }
}

impl Default for BackgroundTextureCache {
    fn default() -> Self {
        Self::new(DEFAULT_BACKGROUND_CACHE_CAPACITY)
    }
}

impl BackgroundTextureCache {
    pub fn new(capacity: usize) -> Self {
        Self {
            inner: RwLock::new(BackgroundTextureCacheInner {
                entries: HashMap::new(),
                counter: 0,
            }),
            in_flight: Mutex::new(HashMap::new()),
            capacity: capacity.max(1),
        }
    }

    async fn get(&self, path: &str, stamp: Option<FileStamp>) -> Option<wgpu::Texture> {
        let mut inner = self.inner.write().await;
        inner.counter += 1;
        let counter = inner.counter;
        let entry = inner.entries.get_mut(path)?;
        if Some(entry.stamp) != stamp {
            inner.entries.remove(path);
            return None;
        }
        entry.last_used = counter;
        Some(entry.texture.clone())
    }

    async fn insert(&self, path: String, stamp: FileStamp, texture: wgpu::Texture) {
        let mut inner = self.inner.write().await;
        inner.counter += 1;
        let counter = inner.counter;
        inner.entries.insert(
            path,
            CachedBackgroundTexture {
                texture,
                stamp,
                last_used: counter,
            },
        );

        while inner.entries.len() > self.capacity {
            let Some(evict_key) = inner
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            inner.entries.remove(&evict_key);
        }
    }

    /// Returns the cached texture for `path`, decoding and uploading it on a
    /// blocking thread first if it is not already cached. Returns `None` when the
    /// image cannot be loaded so callers can fall back gracefully.
    ///
    /// Concurrent calls for the same path (for example an ahead-of-time prewarm
    /// racing the render that follows a click) are de-duplicated so the image is
    /// decoded only once.
    pub async fn ensure(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        path: &str,
    ) -> Option<wgpu::Texture> {
        if let Some(texture) = self.get(path, FileStamp::read(path)).await {
            return Some(texture);
        }

        let path_lock = {
            let mut in_flight = self.in_flight.lock().await;
            in_flight
                .entry(path.to_string())
                .or_insert_with(|| Arc::new(Mutex::new(())))
                .clone()
        };
        let _guard = path_lock.lock().await;

        if let Some(texture) = self.get(path, FileStamp::read(path)).await {
            self.clear_in_flight(path).await;
            return Some(texture);
        }

        let texture = self.decode_and_upload(device, queue, path).await;
        self.clear_in_flight(path).await;
        texture
    }

    /// Starts decoding and uploading an image or wallpaper background in the
    /// background so the first render finds it cached. Other sources are a no-op.
    pub fn prewarm(
        self: &Arc<Self>,
        device: wgpu::Device,
        queue: wgpu::Queue,
        source: &BackgroundSource,
    ) {
        let (BackgroundSource::Image { path: Some(path) }
        | BackgroundSource::Wallpaper { path: Some(path) }) = source
        else {
            return;
        };
        let Some(path) = clean_background_path(path) else {
            return;
        };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let cache = Arc::clone(self);
        runtime.spawn(async move {
            cache.ensure(&device, &queue, &path).await;
        });
    }

    async fn clear_in_flight(&self, path: &str) {
        self.in_flight.lock().await.remove(path);
    }

    async fn decode_and_upload(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        path: &str,
    ) -> Option<wgpu::Texture> {
        let max_dimension = MAX_BACKGROUND_DIMENSION.min(device.limits().max_texture_dimension_2d);
        let stamp = FileStamp::read(path)?;
        let path_owned = path.to_string();

        let decoded =
            tokio::task::spawn_blocking(move || decode_background_rgba(&path_owned, max_dimension))
                .await;

        let (rgba, width, height) = match decoded {
            Ok(Ok(decoded)) => decoded,
            Ok(Err(e)) => {
                tracing::warn!(
                    "Failed to load background image '{}': {}. Falling back to solid color.",
                    path,
                    e
                );
                return None;
            }
            Err(e) => {
                tracing::warn!("Background image decode task failed for '{}': {}", path, e);
                return None;
            }
        };

        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Background Image Texture"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });

        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4 * width),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );

        self.insert(path.to_string(), stamp, texture.clone()).await;

        Some(texture)
    }
}

#[derive(PartialEq, Debug, Clone, Copy, Serialize, Deserialize, Type)]
pub struct Gradient {
    start: [f32; 4],
    end: [f32; 4],
    angle: f32,
    noise_intensity: f32,
    noise_scale: f32,
}

#[derive(PartialEq)]
pub enum ColorOrGradient {
    Color([f32; 4]),
    Gradient(Gradient),
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub enum Background {
    Color([f32; 4]),
    Gradient(Gradient),
    AnimatedGradient(AnimatedGradientConfig),
    Image { path: String },
}

impl From<BackgroundSource> for Background {
    fn from(value: BackgroundSource) -> Self {
        match value {
            BackgroundSource::AnimatedGradient { config } => Background::AnimatedGradient(config),
            BackgroundSource::Color { value, alpha } => Background::Color([
                value[0] as f32 / 255.0,
                value[1] as f32 / 255.0,
                value[2] as f32 / 255.0,
                alpha as f32 / 255.0,
            ]),
            BackgroundSource::Gradient {
                from,
                to,
                angle,
                noise_intensity,
                noise_scale,
                ..
            } => Background::Gradient(Gradient {
                start: [
                    from[0] as f32 / 255.0,
                    from[1] as f32 / 255.0,
                    from[2] as f32 / 255.0,
                    1.0,
                ],
                end: [
                    to[0] as f32 / 255.0,
                    to[1] as f32 / 255.0,
                    to[2] as f32 / 255.0,
                    1.0,
                ],
                angle: angle as f32,
                noise_intensity: noise_intensity.unwrap_or(0.0),
                noise_scale: noise_scale.unwrap_or(3.0),
            }),
            BackgroundSource::Image { path } | BackgroundSource::Wallpaper { path } => {
                Background::image_or_white(path.as_deref().and_then(clean_background_path))
            }
        }
    }
}

fn background_source_is_empty(source: &BackgroundSource) -> bool {
    match source {
        BackgroundSource::Color { alpha, .. } => *alpha == 0,
        BackgroundSource::Image { path } | BackgroundSource::Wallpaper { path } => {
            path.as_deref().map(str::is_empty).unwrap_or(true)
        }
        BackgroundSource::Gradient { .. } | BackgroundSource::AnimatedGradient { .. } => false,
    }
}

impl Background {
    fn image_or_white(path: Option<String>) -> Self {
        match path {
            Some(path) => Background::Image { path },
            None => Background::Color([1.0, 1.0, 1.0, 1.0]),
        }
    }

    pub fn from_source(source: BackgroundSource, transparent_when_empty: bool) -> Self {
        if transparent_when_empty && background_source_is_empty(&source) {
            Background::Color([0.0, 0.0, 0.0, 0.0])
        } else {
            Background::from(source)
        }
    }
}

/// The last image source path and what it resolved to on disk, so the path
/// is only cleaned and checked again when the source changes.
#[derive(Default)]
struct ResolvedImagePath(Option<(String, Option<String>)>);

impl ResolvedImagePath {
    fn background(
        &mut self,
        source: &BackgroundSource,
        transparent_when_empty: bool,
    ) -> Background {
        let (BackgroundSource::Image { path: Some(path) }
        | BackgroundSource::Wallpaper { path: Some(path) }) = source
        else {
            return Background::from_source(source.clone(), transparent_when_empty);
        };
        if path.is_empty() {
            return Background::from_source(source.clone(), transparent_when_empty);
        }

        let resolved = match &self.0 {
            Some((cached, resolved)) if cached == path => resolved.clone(),
            _ => {
                let resolved = clean_background_path(path);
                self.0 = Some((path.clone(), resolved.clone()));
                resolved
            }
        };
        Background::image_or_white(resolved)
    }
}

pub enum Inner {
    AnimatedGradient(Box<AnimatedGradientLayer>),
    Image {
        path: String,
        output_size: (u32, u32),
        bind_group: wgpu::BindGroup,
    },
    ColorOrGradient {
        value: ColorOrGradient,
        output_size: (u32, u32),
        #[allow(unused)]
        buffer: wgpu::Buffer,
        bind_group: wgpu::BindGroup,
    },
}

pub struct BackgroundLayer {
    inner: Option<Inner>,
    /// Bumped whenever `inner` is replaced, so consumers can cache anything
    /// derived from a static background (e.g. its blurred copy).
    generation: u64,
    resolved_image_path: ResolvedImagePath,
    image_pipeline: ImageBackgroundPipeline,
    color_pipeline: GradientOrColorPipeline,
}

impl BackgroundLayer {
    pub fn new(device: &wgpu::Device) -> Self {
        Self {
            inner: None,
            generation: 0,
            resolved_image_path: ResolvedImagePath::default(),
            image_pipeline: ImageBackgroundPipeline::new(device),
            color_pipeline: GradientOrColorPipeline::new(device),
        }
    }

    pub fn background_for(
        &mut self,
        source: &BackgroundSource,
        transparent_when_empty: bool,
    ) -> Background {
        self.resolved_image_path
            .background(source, transparent_when_empty)
    }

    pub async fn prepare(
        &mut self,
        constants: &RenderVideoConstants,
        uniforms: &ProjectUniforms,
        background: Background,
    ) -> Result<(), RenderingError> {
        let device = &constants.device;
        let queue = &constants.queue;

        match background {
            Background::AnimatedGradient(config) => match &mut self.inner {
                Some(Inner::AnimatedGradient(layer)) => {
                    layer.prepare(device, queue, config, uniforms);
                }
                _ => {
                    self.generation += 1;
                    self.inner = Some(Inner::AnimatedGradient(Box::new(
                        AnimatedGradientLayer::new(device, config, uniforms),
                    )));
                }
            },
            Background::Image { path } => {
                match &self.inner {
                    Some(Inner::Image {
                        path: current_path,
                        output_size,
                        ..
                    }) if current_path == &path && *output_size == uniforms.output_size => {}
                    _ => {
                        let texture = match constants
                            .background_textures
                            .ensure(device, queue, &path)
                            .await
                        {
                            Some(texture) => texture,
                            None => {
                                let fallback_background = Background::Color([1.0, 1.0, 1.0, 1.0]);
                                let buffer = GradientOrColorUniforms::from(fallback_background)
                                    .to_buffer(device, uniforms.output_size);
                                self.generation += 1;
                                self.inner = Some(Inner::ColorOrGradient {
                                    value: ColorOrGradient::Color([1.0, 1.0, 1.0, 1.0]),
                                    output_size: uniforms.output_size,
                                    bind_group: self.color_pipeline.bind_group(device, &buffer),
                                    buffer,
                                });
                                return Ok(());
                            }
                        };

                        let output_ar =
                            uniforms.output_size.1 as f32 / uniforms.output_size.0 as f32;
                        let image_ar = texture.height() as f32 / texture.width() as f32;

                        let y_height = if output_ar < image_ar {
                            ((image_ar - output_ar) / 2.0) / image_ar
                        } else {
                            0.0
                        };

                        let x_width = if output_ar > image_ar {
                            let output_ar = 1.0 / output_ar;
                            let image_ar = 1.0 / image_ar;

                            ((image_ar - output_ar) / 2.0) / image_ar
                        } else {
                            0.0
                        };

                        let image_uniforms = ImageBackgroundUniforms {
                            output_size: [
                                uniforms.output_size.0 as f32,
                                uniforms.output_size.1 as f32,
                            ],
                            padding: 0.0,
                            x_width,
                            y_height,
                            _padding: 0.0,
                        };

                        let uniform_buffer =
                            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                                label: Some("Image Background Uniforms"),
                                contents: bytemuck::cast_slice(&[image_uniforms]),
                                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                            });

                        let texture_view =
                            texture.create_view(&wgpu::TextureViewDescriptor::default());

                        self.generation += 1;
                        self.inner = Some(Inner::Image {
                            path,
                            output_size: uniforms.output_size,
                            bind_group: self.image_pipeline.bind_group(
                                device,
                                &uniform_buffer,
                                &texture_view,
                            ),
                        });
                    }
                };
            }
            Background::Color(color) => match &self.inner {
                Some(Inner::ColorOrGradient {
                    value: ColorOrGradient::Color(current_color),
                    ..
                }) if &color == current_color => {}
                _ => {
                    let buffer = GradientOrColorUniforms::from(background)
                        .to_buffer(device, uniforms.output_size);
                    self.generation += 1;
                    self.inner = Some(Inner::ColorOrGradient {
                        value: ColorOrGradient::Color(color),
                        output_size: uniforms.output_size,
                        bind_group: self.color_pipeline.bind_group(device, &buffer),
                        buffer,
                    });
                }
            },
            Background::Gradient(gradient) => match &self.inner {
                Some(Inner::ColorOrGradient {
                    value: ColorOrGradient::Gradient(current_gradient),
                    output_size,
                    ..
                }) if &gradient == current_gradient && *output_size == uniforms.output_size => {}
                _ => {
                    let buffer = GradientOrColorUniforms::from(background)
                        .to_buffer(device, uniforms.output_size);
                    self.generation += 1;
                    self.inner = Some(Inner::ColorOrGradient {
                        value: ColorOrGradient::Gradient(gradient),
                        output_size: uniforms.output_size,
                        bind_group: self.color_pipeline.bind_group(device, &buffer),
                        buffer,
                    });
                }
            },
        }

        Ok(())
    }

    /// Identifies the current background while it renders the same pixels
    /// every frame; `None` for animated backgrounds.
    pub fn static_generation(&self) -> Option<u64> {
        match &self.inner {
            Some(Inner::Image { .. } | Inner::ColorOrGradient { .. }) => Some(self.generation),
            _ => None,
        }
    }

    pub fn render_surface(&mut self, encoder: &mut wgpu::CommandEncoder) {
        if let Some(Inner::AnimatedGradient(layer)) = &mut self.inner {
            layer.render_surface(encoder);
        }
    }

    pub fn render(&self, pass: &mut wgpu::RenderPass<'_>) {
        if let Some(Inner::AnimatedGradient(layer)) = &self.inner {
            layer.render(pass);
            return;
        }
        if let Some(Inner::Image { bind_group, .. }) = &self.inner {
            pass.set_pipeline(&self.image_pipeline.render_pipeline);
            pass.set_bind_group(0, bind_group, &[]);
        } else if let Some(Inner::ColorOrGradient { bind_group, .. }) = &self.inner {
            pass.set_pipeline(&self.color_pipeline.render_pipeline);
            pass.set_bind_group(0, bind_group, &[]);
        } else {
            return;
        }

        pass.draw(0..4, 0..1);
    }
}

pub struct ImageBackgroundPipeline {
    pub bind_group_layout: wgpu::BindGroupLayout,
    pub render_pipeline: wgpu::RenderPipeline,
}

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
pub struct ImageBackgroundUniforms {
    output_size: [f32; 2],
    padding: f32,
    x_width: f32,
    y_height: f32,
    _padding: f32, // For alignment
}

impl ImageBackgroundPipeline {
    pub fn new(device: &wgpu::Device) -> Self {
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ImageBackgroundBindGroupLayout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let shader = device.create_shader_module(include_wgsl!("../shaders/image-background.wgsl"));

        let render_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("ImageBackgroundPipeline"),
            layout: Some(
                &device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("ImageBackgroundPipelineLayout"),
                    bind_group_layouts: &[&bind_group_layout],
                    push_constant_ranges: &[],
                }),
            ),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: &[],
                    zero_initialize_workgroup_memory: false,
                },
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: &[],
                    zero_initialize_workgroup_memory: false,
                },
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: Some(wgpu::Face::Back),
                unclipped_depth: false,
                polygon_mode: wgpu::PolygonMode::Fill,
                conservative: false,
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });

        Self {
            bind_group_layout,
            render_pipeline,
        }
    }

    pub fn bind_group(
        &self,
        device: &wgpu::Device,
        uniforms: &wgpu::Buffer,
        texture: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ImageBackgroundBindGroup"),
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniforms.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(texture),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        })
    }
}

pub struct GradientOrColorPipeline {
    pub bind_group_layout: wgpu::BindGroupLayout,
    pub render_pipeline: wgpu::RenderPipeline,
}

#[derive(Debug, Clone, Copy, Pod, Zeroable, Default)]
#[repr(C)]
pub struct GradientOrColorUniforms {
    pub start: [f32; 4],
    pub end: [f32; 4],
    pub angle: f32,
    pub noise_intensity: f32,
    pub noise_scale: f32,
    aspect_ratio: f32,
}

impl GradientOrColorUniforms {
    fn to_buffer(mut self, device: &wgpu::Device, output_size: (u32, u32)) -> wgpu::Buffer {
        self.aspect_ratio = output_size.0 as f32 / output_size.1 as f32;
        device.create_buffer_init(
            &(wgpu::util::BufferInitDescriptor {
                label: Some("GradientOrColorUniforms Buffer"),
                contents: bytemuck::cast_slice(&[self]),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            }),
        )
    }
}

impl From<Background> for GradientOrColorUniforms {
    fn from(value: Background) -> Self {
        match value {
            Background::Color(color) => Self {
                start: [
                    color[0] * color[3],
                    color[1] * color[3],
                    color[2] * color[3],
                    color[3],
                ],
                end: [
                    color[0] * color[3],
                    color[1] * color[3],
                    color[2] * color[3],
                    color[3],
                ],
                angle: 0.0,
                noise_intensity: 0.0,
                noise_scale: 0.0,
                aspect_ratio: 1.0,
            },
            Background::Gradient(Gradient {
                start,
                end,
                angle,
                noise_intensity,
                noise_scale,
            }) => Self {
                start: [
                    start[0] * start[3],
                    start[1] * start[3],
                    start[2] * start[3],
                    start[3],
                ],
                end: [end[0] * end[3], end[1] * end[3], end[2] * end[3], end[3]],
                angle,
                noise_intensity,
                noise_scale,
                aspect_ratio: 1.0,
            },
            Background::Image { .. } | Background::AnimatedGradient(_) => {
                unreachable!("Textured backgrounds should be handled separately")
            }
        }
    }
}

impl GradientOrColorPipeline {
    pub fn new(device: &wgpu::Device) -> Self {
        let bind_group_layout = Self::bind_group_layout(device);
        let render_pipeline = create_shader_render_pipeline(
            device,
            &bind_group_layout,
            include_wgsl!("../shaders/gradient-or-color.wgsl"),
        );

        Self {
            bind_group_layout,
            render_pipeline,
        }
    }

    fn bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("gradient-or-color.wgsl Bind Group Layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        })
    }

    pub fn bind_group(&self, device: &wgpu::Device, uniforms: &wgpu::Buffer) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            layout: &self.bind_group_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniforms.as_entire_binding(),
            }],
            label: Some("bind_group"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cap_project::BackgroundSource;

    fn write_solid_png(path: &std::path::Path, width: u32, height: u32, rgba: [u8; 4]) {
        image::RgbaImage::from_pixel(width, height, image::Rgba(rgba))
            .save(path)
            .expect("write png");
    }

    #[tokio::test]
    async fn cached_texture_is_reused_until_the_file_changes() {
        let shared = crate::create_shared_device()
            .await
            .expect("shared wgpu device");
        let (device, queue) = (shared.device, shared.queue);
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("wallpaper.png");
        let path_str = path.to_str().expect("utf8 path");
        write_solid_png(&path, 4, 4, [255, 0, 0, 255]);

        let cache = Arc::new(BackgroundTextureCache::default());
        let first = cache
            .ensure(&device, &queue, path_str)
            .await
            .expect("texture");
        let again = cache
            .ensure(&device, &queue, path_str)
            .await
            .expect("texture");
        assert_eq!(first, again);
        assert_eq!((first.width(), first.height()), (4, 4));

        write_solid_png(&path, 8, 6, [0, 255, 0, 255]);
        let changed = cache
            .ensure(&device, &queue, path_str)
            .await
            .expect("texture");
        assert_ne!(first, changed);
        assert_eq!((changed.width(), changed.height()), (8, 6));

        std::fs::remove_file(&path).expect("remove");
        assert!(cache.ensure(&device, &queue, path_str).await.is_none());
    }

    #[test]
    fn aspect_fit_dimensions_match_image_resize() {
        for (width, height, max) in [(3840, 2400, 2560), (2400, 3840, 2560), (5000, 7, 2560)] {
            let expected = image::DynamicImage::new_rgba8(width, height)
                .resize(max, max, image::imageops::FilterType::Nearest)
                .into_rgba8()
                .dimensions();
            assert_eq!(aspect_fit_dimensions(width, height, max, max), expected);
        }
    }

    #[test]
    fn downscale_keeps_aspect_and_channel_order() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("wide.png");
        write_solid_png(&path, 64, 40, [200, 100, 50, 255]);

        let (rgba, width, height) =
            decode_background_rgba(path.to_str().expect("utf8 path"), 32).expect("decode");
        assert_eq!((width, height), (32, 20));
        assert_eq!(rgba.len(), 32 * 20 * 4);
        for pixel in rgba.chunks_exact(4) {
            for (actual, expected) in pixel.iter().zip([200u8, 100, 50, 255]) {
                assert!(actual.abs_diff(expected) <= 1, "{pixel:?}");
            }
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn accelerate_scale_matches_triangle_resize() {
        let source = image::RgbaImage::from_fn(96, 60, |x, y| {
            image::Rgba([(x * 2) as u8, (y * 4) as u8, ((x + y) * 3 % 256) as u8, 255])
        });
        let scaled = accelerate_scale_rgba(&source, 48, 30).expect("vImage scale");
        let reference =
            image::imageops::resize(&source, 48, 30, image::imageops::FilterType::Triangle);
        let total: u64 = scaled
            .iter()
            .zip(reference.as_raw())
            .map(|(a, b)| u64::from(a.abs_diff(*b)))
            .sum();
        let mean = total as f64 / scaled.len() as f64;
        assert!(mean < 3.0, "mean channel difference {mean}");
    }

    #[test]
    fn test_transparent_color_conversion() {
        let source = BackgroundSource::Color {
            value: [255, 0, 0],
            alpha: 128,
        };
        let background = Background::from(source);
        match background {
            Background::Color(color) => {
                assert!((color[0] - 1.0).abs() < 1e-6);
                assert_eq!(color[1], 0.0);
                assert_eq!(color[2], 0.0);
                assert!((color[3] - 0.5).abs() < 0.01);
            }
            _ => panic!("Expected Color variant"),
        }
    }

    #[test]
    fn test_color_conversion_uses_normalized_byte_values() {
        let source = BackgroundSource::Color {
            value: [128, 64, 32],
            alpha: 200,
        };
        let background = Background::from(source);
        match background {
            Background::Color(color) => {
                assert!((color[0] - (128.0 / 255.0)).abs() < 1e-6);
                assert!((color[1] - (64.0 / 255.0)).abs() < 1e-6);
                assert!((color[2] - (32.0 / 255.0)).abs() < 1e-6);
                assert!((color[3] - (200.0 / 255.0)).abs() < 1e-6);
            }
            _ => panic!("Expected Color variant"),
        }
    }

    #[test]
    fn image_path_is_checked_on_disk_only_when_the_source_changes() {
        let directory = tempfile::tempdir().unwrap();
        let first = directory.path().join("first.png");
        let second = directory.path().join("second.png");
        std::fs::write(&first, b"").unwrap();
        std::fs::write(&second, b"").unwrap();
        let source = |path: &std::path::Path| BackgroundSource::Wallpaper {
            path: Some(path.to_string_lossy().into_owned()),
        };
        let is_image = |background: Background, path: &std::path::Path| match background {
            Background::Image { path: resolved } => resolved == path.to_string_lossy(),
            _ => false,
        };

        let mut resolved = ResolvedImagePath::default();
        assert!(is_image(
            resolved.background(&source(&first), false),
            &first
        ));

        std::fs::remove_file(&first).unwrap();
        for _ in 0..3 {
            assert!(is_image(
                resolved.background(&source(&first), false),
                &first
            ));
        }

        assert!(is_image(
            resolved.background(&source(&second), false),
            &second
        ));
        assert!(matches!(
            resolved.background(&source(&first), false),
            Background::Color([1.0, 1.0, 1.0, 1.0])
        ));
        assert!(matches!(
            resolved.background(&BackgroundSource::Wallpaper { path: None }, true),
            Background::Color([0.0, 0.0, 0.0, 0.0])
        ));
    }

    #[test]
    fn test_gradient_conversion() {
        let source = BackgroundSource::Gradient {
            from: [0, 255, 0],
            to: [0, 0, 255],
            angle: 90,
            noise_intensity: Some(50.0),
            noise_scale: Some(30.0),
            animated: None,
            animation_speed: None,
        };
        let background = Background::from(source);
        match background {
            Background::Gradient(gradient) => {
                assert_eq!(gradient.start[0], 0.0);
                assert_eq!(gradient.start[1], 1.0);
                assert_eq!(gradient.start[2], 0.0);
                assert_eq!(gradient.start[3], 1.0);
                assert_eq!(gradient.end[0], 0.0);
                assert_eq!(gradient.end[1], 0.0);
                assert_eq!(gradient.end[2], 1.0);
                assert_eq!(gradient.end[3], 1.0);
                assert_eq!(gradient.angle, 90.0);
                assert_eq!(gradient.noise_intensity, 50.0);
                assert_eq!(gradient.noise_scale, 30.0);
            }
            _ => panic!("Expected Gradient variant"),
        }
    }
}
