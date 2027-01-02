use bytemuck::{Pod, Zeroable};
use cap_project::{AnimatedGradientConfig, BackgroundSource};
use image::{DynamicImage, GenericImageView};
use rayon::prelude::*;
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

const TRIANGLE_WEIGHT_SHIFT: u32 = 14;
const TRIANGLE_WEIGHT_SCALE: u32 = 1 << TRIANGLE_WEIGHT_SHIFT;
const TRIANGLE_BAND_ROWS: usize = 32;

struct TriangleAxisTaps {
    ranges: Vec<(u32, u32, u32)>,
    weights: Vec<u16>,
    max_len: usize,
}

fn resize_dimensions_fit(width: u32, height: u32, max_dimension: u32) -> (u32, u32) {
    let wratio = f64::from(max_dimension) / f64::from(width);
    let hratio = f64::from(max_dimension) / f64::from(height);
    let ratio = wratio.min(hratio);
    let nw = ((f64::from(width) * ratio).round() as u64).clamp(1, u64::from(u32::MAX)) as u32;
    let nh = ((f64::from(height) * ratio).round() as u64).clamp(1, u64::from(u32::MAX)) as u32;
    (nw, nh)
}

fn build_triangle_taps(src_len: u32, dst_len: u32) -> TriangleAxisTaps {
    let ratio = src_len as f32 / dst_len as f32;
    let sratio = ratio.max(1.0);
    let mut ranges = Vec::with_capacity(dst_len as usize);
    let mut weights = Vec::with_capacity(dst_len as usize * 4);
    let mut raw = Vec::new();
    let mut max_len = 0usize;

    for out in 0..dst_len {
        let center = (out as f32 + 0.5) * ratio;
        let left = (center - sratio).floor().clamp(0.0, (src_len - 1) as f32) as u32;
        let right = (center + sratio)
            .ceil()
            .clamp((left + 1) as f32, src_len as f32) as u32;
        let center_shift = center - 0.5;

        raw.clear();
        let mut sum = 0.0f32;
        for i in left..right {
            let dist = ((i as f32 - center_shift) / sratio).abs();
            let w = (1.0 - dist).max(0.0);
            raw.push(w);
            sum += w;
        }

        let offset = weights.len() as u32;
        let len = raw.len();
        max_len = max_len.max(len);

        // Cumulative rounding guarantees non-negative weights summing to TRIANGLE_WEIGHT_SCALE.
        let mut cum = 0.0f64;
        let mut prev_q = 0u32;
        let inv_sum = f64::from(TRIANGLE_WEIGHT_SCALE) / f64::from(sum);
        for (idx, &w) in raw.iter().enumerate() {
            cum += f64::from(w) * inv_sum;
            let next_q = if idx + 1 == len {
                TRIANGLE_WEIGHT_SCALE
            } else {
                (cum.round() as u32).clamp(prev_q, TRIANGLE_WEIGHT_SCALE)
            };
            weights.push((next_q - prev_q) as u16);
            prev_q = next_q;
        }
        ranges.push((left, offset, len as u32));
    }

    TriangleAxisTaps {
        ranges,
        weights,
        max_len,
    }
}

fn horizontal_triangle_row<const CH: usize>(
    src_row: &[u8],
    dst_row: &mut [u16],
    x_taps: &TriangleAxisTaps,
) {
    for (out, &(left, off, len)) in dst_row.chunks_exact_mut(CH).zip(&x_taps.ranges) {
        let ws = &x_taps.weights[off as usize..(off + len) as usize];
        let src_slice = &src_row[left as usize * CH..][..len as usize * CH];
        let mut acc = [0u32; CH];
        for (px, &w) in src_slice.chunks_exact(CH).zip(ws) {
            let w = u32::from(w);
            for (sum, &channel) in acc.iter_mut().zip(px) {
                *sum += u32::from(channel) * w;
            }
        }
        // Shift Q14 -> Q8 (max 255 * 256 = 65_280, fits u16) so vertical Q14 fits u32.
        for (dst, sum) in out.iter_mut().zip(acc) {
            *dst = ((sum + 32) >> 6) as u16;
        }
    }
}

fn resize_triangle_to_rgba8<const CH: usize>(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
) -> Vec<u8> {
    let x_taps = build_triangle_taps(src_w, dst_w);
    let y_taps = build_triangle_taps(src_h, dst_h);
    let src_stride = src_w as usize * CH;
    let h_stride = dst_w as usize * CH;
    let dst_stride = dst_w as usize * 4;
    let ring_len = y_taps.max_len.max(1);
    let mut dst = vec![0u8; dst_stride * dst_h as usize];

    dst.par_chunks_mut(TRIANGLE_BAND_ROWS * dst_stride)
        .enumerate()
        .for_each(|(band_idx, band)| {
            let y_start = band_idx * TRIANGLE_BAND_ROWS;
            let band_rows = band.len() / dst_stride;
            let mut ring = vec![0u16; ring_len * h_stride];
            let mut cached_y = vec![u32::MAX; ring_len];
            let mut acc = vec![0u32; h_stride];

            for local_y in 0..band_rows {
                let (left, off, len) = y_taps.ranges[y_start + local_y];
                let ws = &y_taps.weights[off as usize..(off + len) as usize];
                acc.fill(0);
                for (k, &w) in ws.iter().enumerate() {
                    let sy = left + k as u32;
                    let slot = sy as usize % ring_len;
                    let row_buf = &mut ring[slot * h_stride..(slot + 1) * h_stride];
                    if cached_y[slot] != sy {
                        let srow = &src[sy as usize * src_stride..(sy as usize + 1) * src_stride];
                        horizontal_triangle_row::<CH>(srow, row_buf, &x_taps);
                        cached_y[slot] = sy;
                    }
                    let w = u32::from(w);
                    for (sum, &val) in acc.iter_mut().zip(row_buf.iter()) {
                        *sum += u32::from(val) * w;
                    }
                }
                let out_row = &mut band[local_y * dst_stride..(local_y + 1) * dst_stride];
                if CH == 3 {
                    for (dpx, sum) in out_row.chunks_exact_mut(4).zip(acc.chunks_exact(3)) {
                        dpx[0] = ((sum[0] + (1 << 21)) >> 22).min(255) as u8;
                        dpx[1] = ((sum[1] + (1 << 21)) >> 22).min(255) as u8;
                        dpx[2] = ((sum[2] + (1 << 21)) >> 22).min(255) as u8;
                        dpx[3] = 255;
                    }
                } else {
                    for (dst_byte, &sum) in out_row.iter_mut().zip(acc.iter()) {
                        *dst_byte = ((sum + (1 << 21)) >> 22).min(255) as u8;
                    }
                }
            }
        });

    dst
}

fn decode_background_rgba(
    path: &str,
    max_dimension: u32,
) -> Result<(Vec<u8>, u32, u32), image::ImageError> {
    let img = image::open(path)?;
    let (source_width, source_height) = img.dimensions();

    if source_width > max_dimension || source_height > max_dimension {
        tracing::info!(
            "Downscaling background image '{}' from {}x{} to fit within {}px",
            path,
            source_width,
            source_height,
            max_dimension
        );
        let (width, height) =
            resize_dimensions_fit(source_width, source_height, max_dimension.max(1));
        let rgba = match img {
            DynamicImage::ImageRgba8(buf) if source_width > 0 && source_height > 0 => {
                resize_triangle_to_rgba8::<4>(
                    buf.as_raw(),
                    source_width,
                    source_height,
                    width,
                    height,
                )
            }
            DynamicImage::ImageRgb8(buf) if source_width > 0 && source_height > 0 => {
                resize_triangle_to_rgba8::<3>(
                    buf.as_raw(),
                    source_width,
                    source_height,
                    width,
                    height,
                )
            }
            other => other
                .resize(
                    max_dimension,
                    max_dimension,
                    image::imageops::FilterType::Triangle,
                )
                .into_rgba8()
                .into_raw(),
        };
        return Ok((rgba, width, height));
    }

    Ok((img.into_rgba8().into_raw(), source_width, source_height))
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

    #[test]
    fn triangle_taps_sum_exactly_for_extreme_ratios() {
        for (src, dst) in [(100_000, 7), (4000, 1), (3951, 2560), (2221, 1439), (3, 1)] {
            let taps = build_triangle_taps(src, dst);
            assert_eq!(taps.ranges.len(), dst as usize);
            for &(left, off, len) in &taps.ranges {
                assert!(left + len <= src);
                let ws = &taps.weights[off as usize..(off + len) as usize];
                let sum: u32 = ws.iter().map(|&w| u32::from(w)).sum();
                assert_eq!(sum, TRIANGLE_WEIGHT_SCALE);
            }
        }
    }

    #[test]
    fn decode_background_rgba_matches_image_triangle_resize() {
        let dir = tempfile::tempdir().unwrap();
        let cases = [
            ("landscape_rgb.png", 380u32, 210u32, 160u32, false),
            ("landscape_rgba.png", 380, 210, 160, true),
            ("portrait_rgba.png", 120, 420, 160, true),
            ("strip_rgb.png", 400, 1, 128, false),
            ("extreme_rgba.png", 320, 200, 16, true),
        ];
        for (name, w, h, max_dim, has_alpha) in cases {
            let path = dir.path().join(name);
            let img = if has_alpha {
                let mut raw = vec![0u8; (w * h * 4) as usize];
                for y in 0..h {
                    for x in 0..w {
                        let i = ((y * w + x) * 4) as usize;
                        raw[i] = ((x * 13 + y * 5) & 255) as u8;
                        raw[i + 1] = ((x * 7 + y * 11) & 255) as u8;
                        raw[i + 2] = ((x * 3 + y * 17) & 255) as u8;
                        raw[i + 3] = ((x * 5 + y * 9) & 255) as u8;
                    }
                }
                DynamicImage::ImageRgba8(image::RgbaImage::from_raw(w, h, raw).unwrap())
            } else {
                let mut raw = vec![0u8; (w * h * 3) as usize];
                for y in 0..h {
                    for x in 0..w {
                        let i = ((y * w + x) * 3) as usize;
                        raw[i] = ((x * 13 + y * 5) & 255) as u8;
                        raw[i + 1] = ((x * 7 + y * 11) & 255) as u8;
                        raw[i + 2] = ((x * 3 + y * 17) & 255) as u8;
                    }
                }
                DynamicImage::ImageRgb8(image::RgbImage::from_raw(w, h, raw).unwrap())
            };
            img.save(&path).unwrap();
            let expected = img
                .resize(max_dim, max_dim, image::imageops::FilterType::Triangle)
                .to_rgba8();
            let (actual, aw, ah) = decode_background_rgba(path.to_str().unwrap(), max_dim).unwrap();
            assert_eq!((aw, ah), expected.dimensions(), "{name}");
            let max_diff = actual
                .iter()
                .zip(expected.as_raw())
                .map(|(a, b)| a.abs_diff(*b))
                .max()
                .unwrap_or(0);
            assert!(max_diff <= 1, "{name}: max_diff={max_diff}");
        }

        let same_path = dir.path().join("no_resize.png");
        let same = DynamicImage::ImageRgba8(image::RgbaImage::from_fn(32, 24, |x, y| {
            image::Rgba([(x * 8) as u8, (y * 10) as u8, 127, 200])
        }));
        same.save(&same_path).unwrap();
        let (actual, aw, ah) = decode_background_rgba(same_path.to_str().unwrap(), 64).unwrap();
        assert_eq!((aw, ah), (32, 24));
        assert_eq!(actual, same.into_rgba8().into_raw());
    }
}
