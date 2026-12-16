use bytemuck::{Pod, Zeroable};
use cap_project::{AnimatedGradientConfig, BackgroundSource};
use image::GenericImageView;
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
    let (source_width, source_height) = img.dimensions();

    let img = if source_width > max_dimension || source_height > max_dimension {
        tracing::info!(
            "Downscaling background image '{}' from {}x{} to fit within {}px",
            path,
            source_width,
            source_height,
            max_dimension
        );
        img.resize(
            max_dimension,
            max_dimension,
            image::imageops::FilterType::Triangle,
        )
    } else {
        img
    };

    let (width, height) = img.dimensions();
    Ok((img.to_rgba8().into_raw(), width, height))
}

/// BC1 keeps an opaque background at 4 bits per pixel, an eighth of RGBA8:
/// 2 MB instead of 16 MB for a 2560×1600 wallpaper. `None` for images with
/// transparency or sides that are not multiples of the 4×4 block.
fn encode_bc1(rgba: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    use rayon::prelude::*;
    let (width, height) = (width as usize, height as usize);
    if !width.is_multiple_of(4)
        || !height.is_multiple_of(4)
        || rgba.len() != width * height * 4
        || rgba.as_chunks::<4>().0.iter().any(|pixel| pixel[3] != 255)
    {
        return None;
    }
    let blocks_per_row = width / 4;
    let mut out = vec![0u8; blocks_per_row * (height / 4) * 8];
    out.par_chunks_mut(blocks_per_row * 8)
        .enumerate()
        .for_each(|(block_row, out_row)| {
            for (block_x, out_block) in out_row.as_chunks_mut::<8>().0.iter_mut().enumerate() {
                let mut pixels = [[0u8; 3]; 16];
                for (i, pixel) in pixels.iter_mut().enumerate() {
                    let offset = ((block_row * 4 + i / 4) * width + block_x * 4 + i % 4) * 4;
                    *pixel = [rgba[offset], rgba[offset + 1], rgba[offset + 2]];
                }
                *out_block = encode_bc1_block(&pixels);
            }
        });
    Some(out)
}

fn rgb565(color: [f32; 3]) -> u16 {
    let quantize = |value: f32, max: f32| (value.clamp(0.0, 255.0) * max / 255.0).round() as u16;
    (quantize(color[0], 31.0) << 11) | (quantize(color[1], 63.0) << 5) | quantize(color[2], 31.0)
}

fn expand565(color: u16) -> [i32; 3] {
    let (r, g, b) = (
        i32::from(color >> 11),
        i32::from((color >> 5) & 63),
        i32::from(color & 31),
    );
    [
        (r << 3) | (r >> 2),
        (g << 2) | (g >> 4),
        (b << 3) | (b >> 2),
    ]
}

// Endpoints are the block's extremes along its principal colour axis (power
// iteration on the covariance), then each pixel takes the nearest of the four
// palette entries the decoder interpolates.
fn encode_bc1_block(pixels: &[[u8; 3]; 16]) -> [u8; 8] {
    let mut mean = [0f32; 3];
    for pixel in pixels {
        for c in 0..3 {
            mean[c] += f32::from(pixel[c]) / 16.0;
        }
    }
    let mut cov = [0f32; 6];
    for pixel in pixels {
        let d = [0, 1, 2].map(|c| f32::from(pixel[c]) - mean[c]);
        cov[0] += d[0] * d[0];
        cov[1] += d[0] * d[1];
        cov[2] += d[0] * d[2];
        cov[3] += d[1] * d[1];
        cov[4] += d[1] * d[2];
        cov[5] += d[2] * d[2];
    }
    // Start from the covariance column of the widest channel: a fixed grey
    // axis is orthogonal to blocks like red against green, whose iteration
    // then collapses to zero and leaves the block one flat colour.
    let widest = [0, 3, 5]
        .into_iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| cov[*a].total_cmp(&cov[*b]))
        .map_or(0, |(channel, _)| channel);
    let mut axis = match widest {
        0 => [cov[0], cov[1], cov[2]],
        1 => [cov[1], cov[3], cov[4]],
        _ => [cov[2], cov[4], cov[5]],
    };
    for _ in 0..4 {
        let next = [
            cov[0] * axis[0] + cov[1] * axis[1] + cov[2] * axis[2],
            cov[1] * axis[0] + cov[3] * axis[1] + cov[4] * axis[2],
            cov[2] * axis[0] + cov[4] * axis[1] + cov[5] * axis[2],
        ];
        let scale = next.iter().fold(0f32, |m, v| m.max(v.abs()));
        if scale <= f32::EPSILON {
            break;
        }
        axis = next.map(|v| v / scale);
    }
    let (mut low, mut high) = (f32::MAX, f32::MIN);
    for pixel in pixels {
        let t: f32 = (0..3)
            .map(|c| (f32::from(pixel[c]) - mean[c]) * axis[c])
            .sum();
        low = low.min(t);
        high = high.max(t);
    }
    let length = axis.iter().map(|v| v * v).sum::<f32>().max(f32::EPSILON);
    let endpoint = |t: f32| [0, 1, 2].map(|c| mean[c] + axis[c] * t / length);
    let (mut c0, mut c1) = (rgb565(endpoint(high)), rgb565(endpoint(low)));
    if c0 < c1 {
        std::mem::swap(&mut c0, &mut c1);
    }
    let mut indices = 0u32;
    if c0 != c1 {
        let (e0, e1) = (expand565(c0), expand565(c1));
        let palette = [
            e0,
            e1,
            [0, 1, 2].map(|c| (2 * e0[c] + e1[c]) / 3),
            [0, 1, 2].map(|c| (e0[c] + 2 * e1[c]) / 3),
        ];
        for (i, pixel) in pixels.iter().enumerate() {
            let distance = |entry: &[i32; 3]| -> i32 {
                (0..3)
                    .map(|c| (i32::from(pixel[c]) - entry[c]).pow(2))
                    .sum()
            };
            let best = (0..4).min_by_key(|&k| distance(&palette[k])).unwrap_or(0);
            indices |= (best as u32) << (2 * i);
        }
    }
    let mut block = [0u8; 8];
    block[..2].copy_from_slice(&c0.to_le_bytes());
    block[2..4].copy_from_slice(&c1.to_le_bytes());
    block[4..].copy_from_slice(&indices.to_le_bytes());
    block
}

struct CachedBackgroundTexture {
    texture: wgpu::Texture,
    last_used: u64,
}

/// Process-wide cache of decoded background image textures keyed by resolved path.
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

    async fn get(&self, path: &str) -> Option<wgpu::Texture> {
        let mut inner = self.inner.write().await;
        inner.counter += 1;
        let counter = inner.counter;
        let entry = inner.entries.get_mut(path)?;
        entry.last_used = counter;
        Some(entry.texture.clone())
    }

    async fn insert(&self, path: String, texture: wgpu::Texture) {
        let mut inner = self.inner.write().await;
        inner.counter += 1;
        let counter = inner.counter;
        inner.entries.insert(
            path,
            CachedBackgroundTexture {
                texture,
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
        if let Some(texture) = self.get(path).await {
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

        if let Some(texture) = self.get(path).await {
            self.clear_in_flight(path).await;
            return Some(texture);
        }

        let texture = self.decode_and_upload(device, queue, path).await;
        self.clear_in_flight(path).await;
        texture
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

        let bc1 = if device
            .features()
            .contains(wgpu::Features::TEXTURE_COMPRESSION_BC)
        {
            tokio::task::spawn_blocking(move || {
                let blocks = encode_bc1(&rgba, width, height);
                (rgba, blocks)
            })
            .await
            .ok()
        } else {
            Some((rgba, None))
        };
        let (rgba, bc1) = bc1?;
        let (format, data, bytes_per_row, rows) = match &bc1 {
            Some(blocks) => (
                wgpu::TextureFormat::Bc1RgbaUnorm,
                blocks.as_slice(),
                width / 4 * 8,
                height / 4,
            ),
            None => (
                wgpu::TextureFormat::Rgba8Unorm,
                rgba.as_slice(),
                4 * width,
                height,
            ),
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
            format,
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
            data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bytes_per_row),
                rows_per_image: Some(rows),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );

        self.insert(path.to_string(), texture.clone()).await;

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

    fn decode_bc1(blocks: &[u8], width: usize, height: usize) -> Vec<u8> {
        let mut rgba = vec![255u8; width * height * 4];
        for (index, block) in blocks.as_chunks::<8>().0.iter().enumerate() {
            let (bx, by) = (index % (width / 4), index / (width / 4));
            let c0 = u16::from_le_bytes([block[0], block[1]]);
            let c1 = u16::from_le_bytes([block[2], block[3]]);
            let (e0, e1) = (expand565(c0), expand565(c1));
            let palette = if c0 > c1 {
                [
                    e0,
                    e1,
                    [0, 1, 2].map(|c| (2 * e0[c] + e1[c]) / 3),
                    [0, 1, 2].map(|c| (e0[c] + 2 * e1[c]) / 3),
                ]
            } else {
                [e0, e1, [0, 1, 2].map(|c| (e0[c] + e1[c]) / 2), [0; 3]]
            };
            let indices = u32::from_le_bytes([block[4], block[5], block[6], block[7]]);
            for i in 0..16 {
                let entry = palette[((indices >> (2 * i)) & 3) as usize];
                let offset = ((by * 4 + i / 4) * width + bx * 4 + i % 4) * 4;
                for c in 0..3 {
                    rgba[offset + c] = entry[c] as u8;
                }
            }
        }
        rgba
    }

    fn psnr(a: &[u8], b: &[u8]) -> f64 {
        let (mut sum, mut count) = (0f64, 0f64);
        for (a, b) in a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0) {
            for c in 0..3 {
                sum += (f64::from(a[c]) - f64::from(b[c])).powi(2);
                count += 1.0;
            }
        }
        10.0 * (255.0f64.powi(2) / (sum / count).max(1e-9)).log10()
    }

    #[test]
    fn bc1_keeps_flat_565_colours_exact_and_smooth_gradients_close() {
        let (width, height) = (64usize, 32usize);
        let mut flat = vec![255u8; width * height * 4];
        for pixel in flat.as_chunks_mut::<4>().0 {
            *pixel = [255, 130, 0, 255];
        }
        let blocks = encode_bc1(&flat, width as u32, height as u32).unwrap();
        assert_eq!(blocks.len(), width * height / 2);
        assert_eq!(decode_bc1(&blocks, width, height), flat);

        let mut line = vec![255u8; width * height * 4];
        for (i, pixel) in line.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let x = i % width;
            *pixel = [(x * 4) as u8, (x * 2) as u8, (255 - x * 3) as u8, 255];
        }
        let blocks = encode_bc1(&line, width as u32, height as u32).unwrap();
        assert!(psnr(&decode_bc1(&blocks, width, height), &line) > 42.0);

        // BC1 stores one colour line per block, so a gradient that moves
        // along x and y at once loses more: 37.6 dB measured.
        let mut gradient = vec![255u8; width * height * 4];
        for (i, pixel) in gradient.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x, y) = (i % width, i / width);
            *pixel = [(x * 4) as u8, (y * 8) as u8, ((x + y) * 2) as u8, 255];
        }
        let blocks = encode_bc1(&gradient, width as u32, height as u32).unwrap();
        assert!(psnr(&decode_bc1(&blocks, width, height), &gradient) > 37.0);
    }

    #[test]
    fn bc1_keeps_both_colours_of_a_two_colour_block() {
        let (width, height) = (8usize, 8usize);
        for (a, b) in [
            ([255, 0, 0], [0, 255, 0]),
            ([0, 0, 255], [255, 255, 0]),
            ([0, 255, 255], [255, 0, 255]),
            ([255, 0, 255], [0, 255, 0]),
            ([0, 0, 0], [255, 255, 255]),
        ] {
            let mut checker = vec![255u8; width * height * 4];
            for (i, pixel) in checker.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let colour = if (i % width + i / width) % 2 == 0 {
                    a
                } else {
                    b
                };
                pixel[..3].copy_from_slice(&colour);
            }
            let blocks = encode_bc1(&checker, width as u32, height as u32).unwrap();
            assert_eq!(
                decode_bc1(&blocks, width, height),
                checker,
                "{a:?} and {b:?}"
            );
        }
    }

    #[test]
    fn bc1_leaves_transparent_and_unaligned_images_to_rgba() {
        let mut rgba = vec![255u8; 8 * 8 * 4];
        assert!(encode_bc1(&rgba, 8, 8).is_some());
        assert!(encode_bc1(&rgba[..6 * 8 * 4], 6, 8).is_none());
        rgba[3] = 254;
        assert!(encode_bc1(&rgba, 8, 8).is_none());
    }

    #[test]
    #[ignore = "release timing bench over the bundled wallpapers, run with --ignored --nocapture"]
    fn bench_bundled_wallpapers() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../apps/desktop-gpui/assets/backgrounds");
        let mut paths: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .flat_map(|dir| std::fs::read_dir(dir.unwrap().path()).unwrap())
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                let name = path.to_string_lossy();
                name.ends_with(".jpg") && !name.contains("thumbnail")
            })
            .collect();
        paths.sort();
        let (mut decode_total, mut encode_total, mut worst) = (0f64, 0f64, f64::MAX);
        let (mut rgba_bytes, mut bc1_bytes) = (0usize, 0usize);
        for path in &paths {
            let start = std::time::Instant::now();
            let (rgba, width, height) =
                decode_background_rgba(path.to_str().unwrap(), MAX_BACKGROUND_DIMENSION).unwrap();
            let decode = start.elapsed().as_secs_f64() * 1e3;
            let start = std::time::Instant::now();
            let blocks = encode_bc1(&rgba, width, height).unwrap();
            let encode = start.elapsed().as_secs_f64() * 1e3;
            let quality = psnr(&decode_bc1(&blocks, width as usize, height as usize), &rgba);
            println!(
                "{:<32} {width}x{height} decode {decode:6.1} ms, bc1 {encode:5.1} ms, {:.1} MB -> {:.2} MB, {quality:.1} dB",
                path.strip_prefix(&root).unwrap().display(),
                rgba.len() as f64 / 1e6,
                blocks.len() as f64 / 1e6
            );
            decode_total += decode;
            encode_total += encode;
            worst = worst.min(quality);
            rgba_bytes += rgba.len();
            bc1_bytes += blocks.len();
        }
        let n = paths.len() as f64;
        println!(
            "{} wallpapers: mean decode {:.1} ms, mean bc1 {:.1} ms, texture memory {:.0} MB -> {:.0} MB, worst {worst:.1} dB",
            paths.len(),
            decode_total / n,
            encode_total / n,
            rgba_bytes as f64 / 1e6,
            bc1_bytes as f64 / 1e6
        );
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
