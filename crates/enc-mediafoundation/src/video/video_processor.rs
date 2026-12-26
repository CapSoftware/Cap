use std::mem::ManuallyDrop;

use windows::{
    Graphics::{RectInt32, SizeInt32},
    Win32::{
        Foundation::RECT,
        Graphics::{
            Direct3D11::{
                D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BIND_VIDEO_ENCODER,
                D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
                D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE, D3D11_VIDEO_PROCESSOR_COLOR_SPACE,
                D3D11_VIDEO_PROCESSOR_CONTENT_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC,
                D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_NOMINAL_RANGE_0_255,
                D3D11_VIDEO_PROCESSOR_NOMINAL_RANGE_16_235, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC,
                D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_STREAM,
                D3D11_VIDEO_USAGE_OPTIMAL_QUALITY, D3D11_VPIV_DIMENSION_TEXTURE2D,
                D3D11_VPOV_DIMENSION_TEXTURE2D, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
                ID3D11VideoContext, ID3D11VideoDevice, ID3D11VideoProcessor,
                ID3D11VideoProcessorEnumerator, ID3D11VideoProcessorInputView,
                ID3D11VideoProcessorOutputView,
            },
            Dxgi::Common::{DXGI_FORMAT, DXGI_RATIONAL, DXGI_SAMPLE_DESC},
        },
    },
    core::Interface,
};
use windows_numerics::Vector2;

const INPUT_VIEW_CACHE_CAPACITY: usize = 8;
const INPUT_VIEW_CACHE_MAX_IDLE_FRAMES: u64 = 64;

#[derive(Clone)]
struct CachedInputView<V> {
    texture_key: usize,
    last_used_frame: u64,
    view: V,
}

#[derive(Clone)]
struct InputViewCache<V> {
    entries: Vec<CachedInputView<V>>,
    capacity: usize,
    frame_counter: u64,
}

impl<V: Clone> InputViewCache<V> {
    fn with_capacity(capacity: usize) -> Self {
        Self {
            entries: Vec::with_capacity(capacity),
            capacity,
            frame_counter: 0,
        }
    }

    fn get_or_try_insert<F>(&mut self, texture_key: usize, create: F) -> Option<V>
    where
        F: FnOnce() -> Option<V>,
    {
        if self.capacity == 0 {
            return None;
        }

        self.frame_counter = self.frame_counter.wrapping_add(1);
        let now = self.frame_counter;
        self.entries.retain(|entry| {
            now.wrapping_sub(entry.last_used_frame) < INPUT_VIEW_CACHE_MAX_IDLE_FRAMES
        });

        if let Some(pos) = self
            .entries
            .iter()
            .position(|entry| entry.texture_key == texture_key)
        {
            self.entries[pos].last_used_frame = now;
            if pos != 0 {
                self.entries[..=pos].rotate_right(1);
            }
            return Some(self.entries[0].view.clone());
        }

        let view = create()?;
        if self.entries.len() >= self.capacity {
            self.entries.pop();
        }
        self.entries.insert(
            0,
            CachedInputView {
                texture_key,
                last_used_frame: now,
                view: view.clone(),
            },
        );
        Some(view)
    }
}

fn input_texture_matches(
    desc: &D3D11_TEXTURE2D_DESC,
    expected_width: u32,
    expected_height: u32,
    expected_format: DXGI_FORMAT,
) -> bool {
    desc.Width == expected_width
        && desc.Height == expected_height
        && desc.Format == expected_format
        && desc.SampleDesc.Count == 1
        && desc.BindFlags != D3D11_BIND_SHADER_RESOURCE.0 as u32
}

#[derive(Clone)]
pub struct VideoProcessor {
    _d3d_device: ID3D11Device,
    d3d_context: ID3D11DeviceContext,

    video_device: ID3D11VideoDevice,
    video_enum: ID3D11VideoProcessorEnumerator,
    video_context: ID3D11VideoContext,
    video_processor: ID3D11VideoProcessor,
    video_output_texture: ID3D11Texture2D,
    video_output: ID3D11VideoProcessorOutputView,
    video_input_texture: ID3D11Texture2D,
    video_input: ID3D11VideoProcessorInputView,
    input_format: DXGI_FORMAT,
    input_width: u32,
    input_height: u32,
    input_view_cache: InputViewCache<ID3D11VideoProcessorInputView>,
}

#[derive(Clone, Debug, thiserror::Error)]
pub enum NewVideoProcessorError {
    #[error("GetDevice: {0}")]
    GetDevice(windows::core::Error),
    #[error("GetContext: {0}")]
    GetContext(windows::core::Error),
    #[error("CreateVideoProcessor: {0}")]
    CreateVideoProcessor(windows::core::Error),
    #[error("CreateInput: {0}")]
    CreateInput(windows::core::Error),
    #[error("CreateOutput: {0}")]
    CreateOutput(windows::core::Error),
}

impl VideoProcessor {
    pub fn new(
        d3d_device: ID3D11Device,
        input_format: DXGI_FORMAT,
        input_size: SizeInt32,
        output_format: DXGI_FORMAT,
        output_size: SizeInt32,
        frame_rate: u32,
    ) -> Result<Self, NewVideoProcessorError> {
        let d3d_context = unsafe { d3d_device.GetImmediateContext() }
            .map_err(NewVideoProcessorError::GetDevice)?;

        // Setup video conversion
        let video_device: ID3D11VideoDevice = d3d_device
            .cast()
            .map_err(NewVideoProcessorError::GetDevice)?;
        let video_context: ID3D11VideoContext = d3d_context
            .cast()
            .map_err(NewVideoProcessorError::GetDevice)?;

        let video_desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: DXGI_RATIONAL {
                Numerator: frame_rate,
                Denominator: 1,
            },
            InputWidth: input_size.Width as u32,
            InputHeight: input_size.Height as u32,
            OutputFrameRate: DXGI_RATIONAL {
                Numerator: frame_rate,
                Denominator: 1,
            },
            OutputWidth: output_size.Width as u32,
            OutputHeight: output_size.Height as u32,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_QUALITY,
        };
        let video_enum = unsafe { video_device.CreateVideoProcessorEnumerator(&video_desc) }
            .map_err(NewVideoProcessorError::CreateVideoProcessor)?;

        let video_processor = unsafe { video_device.CreateVideoProcessor(&video_enum, 0) }
            .map_err(NewVideoProcessorError::CreateVideoProcessor)?;

        let mut color_space = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
            _bitfield: 1 | D3D11_VIDEO_PROCESSOR_NOMINAL_RANGE_0_255.0 as u32,
        };
        unsafe { video_context.VideoProcessorSetOutputColorSpace(&video_processor, &color_space) };
        color_space._bitfield = 1 | D3D11_VIDEO_PROCESSOR_NOMINAL_RANGE_16_235.0 as u32;
        unsafe {
            video_context.VideoProcessorSetStreamColorSpace(&video_processor, 0, &color_space)
        };

        // If the input and output resolutions don't match, setup the
        // video processor to preserve the aspect ratio when scaling.
        if input_size.Width != output_size.Width || input_size.Height != output_size.Height {
            let dest_rect = compute_dest_rect(&output_size, &input_size);
            let rect = RECT {
                left: dest_rect.X,
                top: dest_rect.Y,
                right: dest_rect.X + dest_rect.Width,
                bottom: dest_rect.Y + dest_rect.Height,
            };
            unsafe {
                video_context.VideoProcessorSetStreamDestRect(
                    &video_processor,
                    0,
                    true,
                    Some(&rect),
                )
            };
        }

        let mut texture_desc = D3D11_TEXTURE2D_DESC {
            Width: output_size.Width as u32,
            Height: output_size.Height as u32,
            ArraySize: 1,
            MipLevels: 1,
            Format: output_format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                ..Default::default()
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_VIDEO_ENCODER.0) as u32,
            ..Default::default()
        };
        let video_output_texture = unsafe {
            let mut texture = None;
            d3d_device
                .CreateTexture2D(&texture_desc, None, Some(&mut texture))
                .map_err(NewVideoProcessorError::CreateOutput)?;
            texture.unwrap()
        };

        let output_view_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
            },
        };
        let video_output = unsafe {
            let mut output = None;
            video_device
                .CreateVideoProcessorOutputView(
                    &video_output_texture,
                    &video_enum,
                    &output_view_desc,
                    Some(&mut output),
                )
                .map_err(NewVideoProcessorError::CreateOutput)?;
            output.unwrap()
        };

        texture_desc.Width = input_size.Width as u32;
        texture_desc.Height = input_size.Height as u32;
        texture_desc.Format = input_format;
        texture_desc.BindFlags = (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32;
        let video_input_texture = unsafe {
            let mut texture = None;
            d3d_device
                .CreateTexture2D(&texture_desc, None, Some(&mut texture))
                .map_err(NewVideoProcessorError::CreateInput)?;
            texture.unwrap()
        };

        let input_view_desc = default_input_view_desc();
        let video_input = unsafe {
            let mut input = None;
            video_device
                .CreateVideoProcessorInputView(
                    &video_input_texture,
                    &video_enum,
                    &input_view_desc,
                    Some(&mut input),
                )
                .map_err(NewVideoProcessorError::CreateInput)?;
            input.unwrap()
        };

        Ok(Self {
            _d3d_device: d3d_device,
            d3d_context,

            video_device,
            video_enum,
            video_context,
            video_processor,
            video_output_texture,
            video_output,
            video_input_texture,
            video_input,
            input_format,
            input_width: input_size.Width as u32,
            input_height: input_size.Height as u32,
            input_view_cache: InputViewCache::with_capacity(INPUT_VIEW_CACHE_CAPACITY),
        })
    }

    pub fn output_texture(&self) -> &ID3D11Texture2D {
        &self.video_output_texture
    }

    fn get_or_create_input_view(
        &mut self,
        input_texture: &ID3D11Texture2D,
    ) -> Option<ID3D11VideoProcessorInputView> {
        let texture_key = input_texture.as_raw() as usize;
        let expected_width = self.input_width;
        let expected_height = self.input_height;
        let expected_format = self.input_format;
        let video_device = &self.video_device;
        let video_enum = &self.video_enum;

        self.input_view_cache.get_or_try_insert(texture_key, || {
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            unsafe { input_texture.GetDesc(&mut desc) };
            if !input_texture_matches(&desc, expected_width, expected_height, expected_format) {
                return None;
            }

            let input_view_desc = default_input_view_desc();
            unsafe {
                let mut input = None;
                video_device
                    .CreateVideoProcessorInputView(
                        input_texture,
                        video_enum,
                        &input_view_desc,
                        Some(&mut input),
                    )
                    .ok()?;
                input
            }
        })
    }

    pub fn disable_input_view_cache(&mut self) {
        self.input_view_cache.capacity = 0;
        self.input_view_cache.entries.clear();
    }

    pub fn process_texture(
        &mut self,
        input_texture: &ID3D11Texture2D,
    ) -> windows::core::Result<()> {
        let input_view = match self.get_or_create_input_view(input_texture) {
            Some(view) => view,
            None => {
                unsafe {
                    self.d3d_context
                        .CopyResource(&self.video_input_texture, input_texture);
                }
                self.video_input.clone()
            }
        };

        unsafe {
            let mut video_streams = [D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                OutputIndex: 0,
                InputFrameOrField: 0,
                pInputSurface: ManuallyDrop::new(Some(input_view)),
                ..Default::default()
            }];
            let result = self.video_context.VideoProcessorBlt(
                &self.video_processor,
                &self.video_output,
                0,
                &video_streams,
            );
            // D3D11_VIDEO_PROCESSOR_STREAM holds pInputSurface in ManuallyDrop;
            // drop it explicitly so cached input views are not leaked on every frame.
            ManuallyDrop::drop(&mut video_streams[0].pInputSurface);
            result
        }
    }
}

fn default_input_view_desc() -> D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
        ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
        Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
            Texture2D: D3D11_TEX2D_VPIV {
                MipSlice: 0,
                ..Default::default()
            },
        },
        ..Default::default()
    }
}

fn compute_scale_factor(output_size: Vector2, input_size: Vector2) -> f32 {
    let output_ratio = output_size.X / output_size.Y;
    let input_ratio = input_size.X / input_size.Y;

    let mut scale_factor = output_size.X / input_size.X;
    if output_ratio > input_ratio {
        scale_factor = output_size.Y / input_size.Y;
    }

    scale_factor
}

fn compute_dest_rect(output_size: &SizeInt32, input_size: &SizeInt32) -> RectInt32 {
    let scale = compute_scale_factor(
        Vector2 {
            X: output_size.Width as f32,
            Y: output_size.Height as f32,
        },
        Vector2 {
            X: input_size.Width as f32,
            Y: input_size.Height as f32,
        },
    );
    let new_size = SizeInt32 {
        Width: (input_size.Width as f32 * scale) as i32,
        Height: (input_size.Height as f32 * scale) as i32,
    };
    let mut offset_x = 0;
    let mut offset_y = 0;
    if new_size.Width != output_size.Width {
        offset_x = (output_size.Width - new_size.Width) / 2;
    }
    if new_size.Height != output_size.Height {
        offset_y = (output_size.Height - new_size.Height) / 2;
    }
    RectInt32 {
        X: offset_x,
        Y: offset_y,
        Width: new_size.Width,
        Height: new_size.Height,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::{
        Foundation::HMODULE,
        Graphics::{
            Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_11_0},
            Direct3D11::{
                D3D11_CPU_ACCESS_READ, D3D11_CPU_ACCESS_WRITE, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION,
                D3D11_SUBRESOURCE_DATA, D3D11_USAGE_STAGING, D3D11CreateDevice,
            },
            Dxgi::Common::{
                DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_FORMAT_R8G8B8A8_UNORM,
            },
        },
    };

    fn create_warp_device() -> ID3D11Device {
        let mut device = None;
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )
            .expect("D3D11 WARP device should be available on Windows")
        };
        device.unwrap()
    }

    fn create_default_texture(
        device: &ID3D11Device,
        width: u32,
        height: u32,
        format: DXGI_FORMAT,
        pixel: [u8; 4],
    ) -> ID3D11Texture2D {
        let pixels: Vec<u8> = pixel
            .iter()
            .copied()
            .cycle()
            .take((width * height * 4) as usize)
            .collect();
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            ..Default::default()
        };
        let init_data = D3D11_SUBRESOURCE_DATA {
            pSysMem: pixels.as_ptr().cast(),
            SysMemPitch: width * 4,
            SysMemSlicePitch: 0,
        };
        let mut texture = None;
        unsafe {
            device
                .CreateTexture2D(&desc, Some(&init_data), Some(&mut texture))
                .expect("CreateTexture2D should succeed")
        };
        texture.unwrap()
    }

    fn create_staging_texture(
        device: &ID3D11Device,
        width: u32,
        height: u32,
        format: DXGI_FORMAT,
        pixel: [u8; 4],
    ) -> ID3D11Texture2D {
        let pixels: Vec<u8> = pixel
            .iter()
            .copied()
            .cycle()
            .take((width * height * 4) as usize)
            .collect();
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: (D3D11_CPU_ACCESS_READ.0 | D3D11_CPU_ACCESS_WRITE.0) as u32,
            ..Default::default()
        };
        let init_data = D3D11_SUBRESOURCE_DATA {
            pSysMem: pixels.as_ptr().cast(),
            SysMemPitch: width * 4,
            SysMemSlicePitch: 0,
        };
        let mut texture = None;
        unsafe {
            device
                .CreateTexture2D(&desc, Some(&init_data), Some(&mut texture))
                .expect("CreateTexture2D for staging texture should succeed")
        };
        texture.unwrap()
    }

    fn read_output_center_luma(
        device: &ID3D11Device,
        output_texture: &ID3D11Texture2D,
        width: u32,
        height: u32,
    ) -> u8 {
        let staging_desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..Default::default()
        };
        let mut staging = None;
        unsafe {
            device
                .CreateTexture2D(&staging_desc, None, Some(&mut staging))
                .expect("CreateTexture2D for NV12 readback should succeed");
        }
        let staging = staging.unwrap();
        let context = unsafe { device.GetImmediateContext() }.unwrap();
        unsafe {
            context.CopyResource(&staging, output_texture);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .expect("Map should succeed");
            let row_offset = (height / 2) as usize * mapped.RowPitch as usize;
            let luma = *mapped
                .pData
                .cast::<u8>()
                .add(row_offset + (width / 2) as usize);
            context.Unmap(&staging, 0);
            luma
        }
    }

    #[test]
    fn input_view_cache_reuses_views_for_warp_textures() {
        let device = create_warp_device();
        let tex_a =
            create_default_texture(&device, 64, 64, DXGI_FORMAT_B8G8R8A8_UNORM, [0, 0, 0, 255]);
        let tex_b = create_default_texture(
            &device,
            64,
            64,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            [255, 255, 255, 255],
        );

        let mut cache = InputViewCache::with_capacity(INPUT_VIEW_CACHE_CAPACITY);
        let mut create_calls = 0usize;

        fn resolve(
            cache: &mut InputViewCache<usize>,
            create_calls: &mut usize,
            tex: &ID3D11Texture2D,
        ) -> Option<usize> {
            cache.get_or_try_insert(tex.as_raw() as usize, || {
                let mut desc = D3D11_TEXTURE2D_DESC::default();
                unsafe { tex.GetDesc(&mut desc) };
                if !input_texture_matches(&desc, 64, 64, DXGI_FORMAT_B8G8R8A8_UNORM) {
                    return None;
                }
                *create_calls += 1;
                Some(*create_calls)
            })
        }

        assert_eq!(resolve(&mut cache, &mut create_calls, &tex_a), Some(1));
        assert_eq!(resolve(&mut cache, &mut create_calls, &tex_a), Some(1));
        assert_eq!(create_calls, 1);

        assert_eq!(resolve(&mut cache, &mut create_calls, &tex_b), Some(2));
        assert_eq!(create_calls, 2);
        assert_eq!(cache.entries.len(), 2);
        assert_eq!(cache.entries[0].texture_key, tex_b.as_raw() as usize);

        assert_eq!(resolve(&mut cache, &mut create_calls, &tex_a), Some(1));
        assert_eq!(create_calls, 2);
        assert_eq!(cache.entries[0].texture_key, tex_a.as_raw() as usize);
    }

    #[test]
    fn input_view_cache_evicts_least_recently_used_entry_at_capacity() {
        let device = create_warp_device();
        let textures: Vec<ID3D11Texture2D> = (0..(INPUT_VIEW_CACHE_CAPACITY + 2))
            .map(|i| {
                create_default_texture(
                    &device,
                    64,
                    64,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    [(i * 20) as u8, 128, 128, 255],
                )
            })
            .collect();

        let mut cache = InputViewCache::with_capacity(INPUT_VIEW_CACHE_CAPACITY);
        for (idx, tex) in textures[..INPUT_VIEW_CACHE_CAPACITY].iter().enumerate() {
            assert_eq!(
                cache.get_or_try_insert(tex.as_raw() as usize, || Some(idx)),
                Some(idx)
            );
        }
        assert_eq!(cache.entries.len(), INPUT_VIEW_CACHE_CAPACITY);

        assert_eq!(
            cache.get_or_try_insert(textures[0].as_raw() as usize, || {
                panic!("cached texture should not be recreated")
            }),
            Some(0)
        );
        assert_eq!(cache.entries[0].texture_key, textures[0].as_raw() as usize);

        assert_eq!(
            cache.get_or_try_insert(
                textures[INPUT_VIEW_CACHE_CAPACITY].as_raw() as usize,
                || Some(INPUT_VIEW_CACHE_CAPACITY)
            ),
            Some(INPUT_VIEW_CACHE_CAPACITY)
        );
        assert_eq!(cache.entries.len(), INPUT_VIEW_CACHE_CAPACITY);
        assert!(
            cache
                .entries
                .iter()
                .any(|e| e.texture_key == textures[0].as_raw() as usize),
            "recently accessed texture should remain cached"
        );
        assert!(
            !cache
                .entries
                .iter()
                .any(|e| e.texture_key == textures[1].as_raw() as usize),
            "least recently used texture should be evicted"
        );

        assert_eq!(
            cache.get_or_try_insert(
                textures[INPUT_VIEW_CACHE_CAPACITY + 1].as_raw() as usize,
                || Some(INPUT_VIEW_CACHE_CAPACITY + 1)
            ),
            Some(INPUT_VIEW_CACHE_CAPACITY + 1)
        );
        assert_eq!(cache.entries.len(), INPUT_VIEW_CACHE_CAPACITY);
        assert!(
            !cache
                .entries
                .iter()
                .any(|e| e.texture_key == textures[2].as_raw() as usize),
            "next least recently used texture should be evicted"
        );
    }

    #[test]
    fn input_view_cache_falls_back_on_creation_failure_or_desc_mismatch() {
        let device = create_warp_device();
        let context = unsafe { device.GetImmediateContext() }.unwrap();
        let fallback_target =
            create_default_texture(&device, 64, 64, DXGI_FORMAT_B8G8R8A8_UNORM, [0, 0, 0, 255]);

        let mut cache: InputViewCache<usize> =
            InputViewCache::with_capacity(INPUT_VIEW_CACHE_CAPACITY);

        let staging_tex = create_staging_texture(
            &device,
            64,
            64,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            [255, 255, 255, 255],
        );
        let staging_result = cache.get_or_try_insert(staging_tex.as_raw() as usize, || {
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            unsafe { staging_tex.GetDesc(&mut desc) };
            assert!(input_texture_matches(
                &desc,
                64,
                64,
                DXGI_FORMAT_B8G8R8A8_UNORM
            ));
            None
        });
        assert!(staging_result.is_none());
        assert!(cache.entries.is_empty());
        unsafe { context.CopyResource(&fallback_target, &staging_tex) };

        let wrong_size_tex = create_default_texture(
            &device,
            32,
            32,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            [128, 128, 128, 255],
        );
        let wrong_size_result = cache.get_or_try_insert(wrong_size_tex.as_raw() as usize, || {
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            unsafe { wrong_size_tex.GetDesc(&mut desc) };
            input_texture_matches(&desc, 64, 64, DXGI_FORMAT_B8G8R8A8_UNORM).then_some(1)
        });
        assert!(wrong_size_result.is_none());
        assert!(cache.entries.is_empty());

        let wrong_format_tex = create_default_texture(
            &device,
            64,
            64,
            DXGI_FORMAT_R8G8B8A8_UNORM,
            [128, 128, 128, 255],
        );
        let wrong_format_result =
            cache.get_or_try_insert(wrong_format_tex.as_raw() as usize, || {
                let mut desc = D3D11_TEXTURE2D_DESC::default();
                unsafe { wrong_format_tex.GetDesc(&mut desc) };
                input_texture_matches(&desc, 64, 64, DXGI_FORMAT_B8G8R8A8_UNORM).then_some(1)
            });
        assert!(wrong_format_result.is_none());
        assert!(cache.entries.is_empty());
    }

    #[test]
    #[ignore = "needs a hardware D3D11 device with ID3D11VideoDevice support"]
    fn hardware_video_processor_direct_input_view_and_fallback() {
        let mut device = None;
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )
            .expect("hardware D3D11 device required")
        };
        let device = device.unwrap();
        let size = SizeInt32 {
            Width: 64,
            Height: 64,
        };
        let mut processor = VideoProcessor::new(
            device.clone(),
            DXGI_FORMAT_B8G8R8A8_UNORM,
            size,
            DXGI_FORMAT_NV12,
            size,
            30,
        )
        .expect("VideoProcessor::new should succeed on hardware D3D11 device");

        let dark_tex =
            create_default_texture(&device, 64, 64, DXGI_FORMAT_B8G8R8A8_UNORM, [0, 0, 0, 255]);
        let bright_tex = create_default_texture(
            &device,
            64,
            64,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            [255, 255, 255, 255],
        );

        processor.process_texture(&dark_tex).unwrap();
        assert_eq!(processor.input_view_cache.entries.len(), 1);
        let dark_view_ptr = processor.input_view_cache.entries[0].view.as_raw();
        assert!(read_output_center_luma(&device, processor.output_texture(), 64, 64) < 40);

        processor.process_texture(&bright_tex).unwrap();
        assert_eq!(processor.input_view_cache.entries.len(), 2);
        assert!(read_output_center_luma(&device, processor.output_texture(), 64, 64) > 200);

        processor.process_texture(&dark_tex).unwrap();
        assert_eq!(
            processor.input_view_cache.entries[0].view.as_raw(),
            dark_view_ptr
        );

        let staging_tex = create_staging_texture(
            &device,
            64,
            64,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            [255, 255, 255, 255],
        );
        processor.process_texture(&staging_tex).unwrap();
        assert_eq!(processor.input_view_cache.entries.len(), 2);
        assert!(read_output_center_luma(&device, processor.output_texture(), 64, 64) > 200);
    }

    #[test]
    fn input_view_cache_prunes_stale_entries_after_capture_restart() {
        let mut cache = InputViewCache::with_capacity(INPUT_VIEW_CACHE_CAPACITY);

        assert_eq!(cache.get_or_try_insert(1, || Some(101usize)), Some(101));
        assert_eq!(cache.get_or_try_insert(2, || Some(102usize)), Some(102));
        assert_eq!(cache.entries.len(), 2);

        for i in 0..INPUT_VIEW_CACHE_MAX_IDLE_FRAMES {
            let key = if i % 2 == 0 { 10 } else { 11 };
            assert!(cache.get_or_try_insert(key, || Some(key + 100)).is_some());
        }

        let keys: Vec<usize> = cache.entries.iter().map(|e| e.texture_key).collect();
        assert_eq!(keys.len(), 2);
        assert!(keys.contains(&10));
        assert!(keys.contains(&11));

        for _ in 0..INPUT_VIEW_CACHE_MAX_IDLE_FRAMES {
            assert_eq!(cache.get_or_try_insert(99, || None), None);
        }
        assert!(cache.entries.is_empty());
    }

    #[test]
    fn scaled_frames_skip_input_views_and_age_out_the_capture_pool() {
        let mut cache = InputViewCache::with_capacity(INPUT_VIEW_CACHE_CAPACITY);
        let mut desc = D3D11_TEXTURE2D_DESC {
            Width: 64,
            Height: 64,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            ..Default::default()
        };
        assert_eq!(cache.get_or_try_insert(1, || Some(1)), Some(1));
        for _ in 0..INPUT_VIEW_CACHE_MAX_IDLE_FRAMES {
            let view = cache.get_or_try_insert(2, || {
                input_texture_matches(&desc, 64, 64, DXGI_FORMAT_B8G8R8A8_UNORM).then_some(2)
            });
            assert_eq!(view, None);
        }
        assert!(cache.entries.is_empty());

        desc.BindFlags |= D3D11_BIND_RENDER_TARGET.0 as u32;
        assert!(input_texture_matches(
            &desc,
            64,
            64,
            DXGI_FORMAT_B8G8R8A8_UNORM
        ));
    }

    #[test]
    fn input_view_cache_disabled_skips_view_creation() {
        let mut cache = InputViewCache::with_capacity(INPUT_VIEW_CACHE_CAPACITY);
        assert_eq!(cache.get_or_try_insert(1, || Some(101usize)), Some(101));
        assert_eq!(cache.entries.len(), 1);

        cache.capacity = 0;
        cache.entries.clear();

        let mut create_calls = 0usize;
        for key in 2..16 {
            assert_eq!(
                cache.get_or_try_insert(key, || {
                    create_calls += 1;
                    Some(key + 100)
                }),
                None
            );
            assert!(cache.entries.is_empty());
        }
        assert_eq!(create_calls, 0);
    }
}
