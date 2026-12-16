//! Windows fragmented-recording sequential encoder benchmark: shipped
//! software-frame path (D3D11 staging CopyResource + Map + CPU copy into RGBA
//! AVFrame + CPU scale/convert + encoder upload) against zero-copy D3D11
//! hardware-frame input (GPU VideoProcessorBlt directly into D3D11VA/QSV NV12
//! surface pool).
//!
//! Both paths drive a real `SegmentedVideoEncoder` (DASH init.mp4 + .m4s
//! segments) sequentially (convert then encode; production overlaps those
//! stages across threads) over identical GPU-resident RGBA `ID3D11Texture2D`
//! frames, run in interleaved pairs, measure both wall-clock time and process
//! CPU time (user + kernel via `GetProcessTimes`), verify every measured pair's
//! codec, decoded frame count, dimensions, and luma parity (MAE/PSNR), and
//! additionally measure an isolated `h264_qsv` `look_ahead=1` vs `look_ahead=0`
//! control on identical pre-converted NV12 frames to separate zero-copy savings
//! from QSV's rate-control difference.
//!
//! Run: cargo run -p cap-recording --example d3d11-hwframe-encode-benchmark --release

#[cfg(not(windows))]
fn main() {
    eprintln!("Windows only");
}

#[cfg(windows)]
fn main() {
    win::run();
}

#[cfg(windows)]
mod win {
    use std::path::Path;
    use std::time::{Duration, Instant};

    use cap_enc_ffmpeg::h264::{H264EncoderBuilder, H264Preset};
    use cap_enc_ffmpeg::remux::concatenate_m4s_segments_with_init;
    use cap_enc_ffmpeg::segmented_stream::{SegmentedVideoEncoder, SegmentedVideoEncoderConfig};
    use cap_media_info::{Pixel, VideoInfo};
    use windows::Win32::Foundation::{FILETIME, HMODULE};
    use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0};
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_READ,
        D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_MAP_READ,
        D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE2D_DESC,
        D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device,
        ID3D11DeviceContext, ID3D11Texture2D,
    };
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC};
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

    const WARMUP_FRAMES: usize = 30;
    const BENCH_FRAMES: usize = 180;
    const UNIQUE_FRAMES: usize = 30;
    const PAIRS: usize = 3;

    fn process_cpu_seconds() -> f64 {
        let mut creation = FILETIME::default();
        let mut exit = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        unsafe {
            let _ = GetProcessTimes(
                GetCurrentProcess(),
                &mut creation,
                &mut exit,
                &mut kernel,
                &mut user,
            );
        }
        let to_secs = |ft: FILETIME| {
            let ticks = ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64);
            ticks as f64 * 1e-7
        };
        to_secs(kernel) + to_secs(user)
    }

    fn create_device() -> (ID3D11Device, ID3D11DeviceContext) {
        let mut device = None;
        let mut context = None;
        let levels = [D3D_FEATURE_LEVEL_11_0];
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .expect("create hardware D3D11 device");
        }
        (device.unwrap(), context.unwrap())
    }

    /// Generates animated RGBA screen-like textures (UI header + sidebar + moving
    /// diagonal gradient panels) resident in GPU memory.
    fn build_gpu_frames(
        device: &ID3D11Device,
        width: u32,
        height: u32,
        count: usize,
    ) -> Vec<ID3D11Texture2D> {
        let mut rgba = vec![0u8; (width * height * 4) as usize];
        let mut textures = Vec::with_capacity(count);
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
            ..Default::default()
        };

        for idx in 0..count {
            let shift = (idx * 6) as u32;
            for y in 0..height {
                let row_off = (y * width * 4) as usize;
                for x in 0..width {
                    let off = row_off + (x * 4) as usize;
                    if y < 60 {
                        rgba[off] = 28;
                        rgba[off + 1] = 32;
                        rgba[off + 2] = 44;
                    } else if x < 240 {
                        rgba[off] = 36;
                        rgba[off + 1] = 42;
                        rgba[off + 2] = 56;
                    } else {
                        rgba[off] = ((x + shift) % 240) as u8;
                        rgba[off + 1] = ((y + shift * 2) % 240) as u8;
                        rgba[off + 2] = (((x ^ y) + shift) % 240) as u8;
                    }
                    rgba[off + 3] = 255;
                }
            }
            let init = D3D11_SUBRESOURCE_DATA {
                pSysMem: rgba.as_ptr().cast(),
                SysMemPitch: width * 4,
                SysMemSlicePitch: 0,
            };
            unsafe {
                let mut tex = None;
                device
                    .CreateTexture2D(&desc, Some(&init), Some(&mut tex))
                    .expect("create GPU RGBA frame");
                textures.push(tex.unwrap());
            }
        }
        textures
    }

    fn create_staging_texture(device: &ID3D11Device, width: u32, height: u32) -> ID3D11Texture2D {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..Default::default()
        };
        unsafe {
            let mut tex = None;
            device
                .CreateTexture2D(&desc, None, Some(&mut tex))
                .expect("create staging texture");
            tex.unwrap()
        }
    }

    /// Mirrors `scap_direct3d::Frame::as_buffer` + `scap_ffmpeg::AsFFmpeg::as_ffmpeg`
    /// (the shipped software-frame path in `win_fragmented_m4s.rs`, reusing a
    /// pre-allocated frame buffer just like `scap-ffmpeg`'s `AVBufferPool`).
    fn readback_to_ffmpeg(
        context: &ID3D11DeviceContext,
        staging: &ID3D11Texture2D,
        src: &ID3D11Texture2D,
        dst: &mut ffmpeg::frame::Video,
        width: u32,
        height: u32,
    ) {
        unsafe {
            context.CopyResource(staging, src);
        }
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            context
                .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .expect("Map staging texture");
        }
        let src_stride = mapped.RowPitch as usize;
        let dst_stride = dst.stride(0);
        let row_bytes = (width * 4) as usize;
        let src_slice = unsafe {
            std::slice::from_raw_parts(mapped.pData.cast::<u8>(), src_stride * height as usize)
        };
        let dst_slice = dst.data_mut(0);
        if src_stride == row_bytes && dst_stride == row_bytes {
            dst_slice[..row_bytes * height as usize]
                .copy_from_slice(&src_slice[..row_bytes * height as usize]);
        } else {
            for y in 0..height as usize {
                let s = y * src_stride;
                let d = y * dst_stride;
                dst_slice[d..d + row_bytes].copy_from_slice(&src_slice[s..s + row_bytes]);
            }
        }
        unsafe {
            context.Unmap(staging, 0);
        }
    }

    fn ref_frame(src: &ffmpeg::frame::Video) -> ffmpeg::frame::Video {
        let mut dst = ffmpeg::frame::Video::empty();
        unsafe {
            assert!(
                ffmpeg::ffi::av_frame_ref(dst.as_mut_ptr(), src.as_ptr()) >= 0,
                "av_frame_ref failed"
            );
        }
        dst
    }

    #[derive(Clone, Copy)]
    struct BenchCase {
        label: &'static str,
        in_w: u32,
        in_h: u32,
        out_w: u32,
        out_h: u32,
        bpp: f32,
    }

    #[derive(Clone, Copy)]
    struct RunMetrics {
        wall_ms: f64,
        cpu_ms: f64,
        convert_ms: f64,
        encode_ms: f64,
        bytes: u64,
    }

    fn run_software_path(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        frames: &[ID3D11Texture2D],
        case: BenchCase,
        total_frames: usize,
        dir: &Path,
    ) -> (RunMetrics, String) {
        let staging = create_staging_texture(device, case.in_w, case.in_h);
        let mut pooled_sw_frame =
            ffmpeg::frame::Video::new(ffmpeg::format::Pixel::RGBA, case.in_w, case.in_h);
        let video_info = VideoInfo {
            pixel_format: Pixel::RGBA,
            width: case.in_w,
            height: case.in_h,
            time_base: ffmpeg::Rational(1, 1_000_000),
            frame_rate: ffmpeg::Rational(30, 1),
        };
        let config = SegmentedVideoEncoderConfig {
            segment_duration: Duration::from_secs(2),
            preset: H264Preset::Ultrafast,
            bpp: case.bpp,
            output_size: Some((case.out_w, case.out_h)),
            d3d11_device: None,
            ..Default::default()
        };
        let mut encoder =
            SegmentedVideoEncoder::init(dir.to_path_buf(), video_info, config).expect("sw init");
        let codec_name = encoder
            .current_encoder()
            .map(|e| e.codec_name())
            .unwrap_or_default();

        let wall_start = Instant::now();
        let cpu_start = process_cpu_seconds();
        let mut convert_s = 0.0;
        let mut encode_s = 0.0;

        for i in 0..total_frames {
            let tex = &frames[i % frames.len()];
            let t0 = Instant::now();
            readback_to_ffmpeg(
                context,
                &staging,
                tex,
                &mut pooled_sw_frame,
                case.in_w,
                case.in_h,
            );
            let ff_frame = ref_frame(&pooled_sw_frame);
            convert_s += t0.elapsed().as_secs_f64();

            let t1 = Instant::now();
            encoder
                .queue_frame(ff_frame, Duration::from_micros(i as u64 * 33_333))
                .expect("sw queue_frame");
            encode_s += t1.elapsed().as_secs_f64();
        }
        let t_fin = Instant::now();
        encoder.finish().expect("sw finish");
        encode_s += t_fin.elapsed().as_secs_f64();

        let wall_ms = wall_start.elapsed().as_secs_f64() * 1000.0;
        let cpu_ms = (process_cpu_seconds() - cpu_start) * 1000.0;
        let bytes = dir_m4s_bytes(dir);
        (
            RunMetrics {
                wall_ms,
                cpu_ms,
                convert_ms: convert_s * 1000.0,
                encode_ms: encode_s * 1000.0,
                bytes,
            },
            codec_name,
        )
    }

    fn run_d3d11_hw_path(
        device: &ID3D11Device,
        frames: &[ID3D11Texture2D],
        case: BenchCase,
        total_frames: usize,
        dir: &Path,
    ) -> (RunMetrics, String) {
        let video_info = VideoInfo {
            pixel_format: Pixel::RGBA,
            width: case.in_w,
            height: case.in_h,
            time_base: ffmpeg::Rational(1, 1_000_000),
            frame_rate: ffmpeg::Rational(30, 1),
        };
        let config = SegmentedVideoEncoderConfig {
            segment_duration: Duration::from_secs(2),
            preset: H264Preset::Ultrafast,
            bpp: case.bpp,
            output_size: Some((case.out_w, case.out_h)),
            d3d11_device: Some(device.clone()),
            ..Default::default()
        };
        let mut encoder =
            SegmentedVideoEncoder::init(dir.to_path_buf(), video_info, config).expect("hw init");
        assert!(
            encoder.is_d3d11_hw_input(),
            "D3D11 zero-copy input did not activate on this adapter"
        );
        let hw_frames = encoder.d3d11_hw_frames().expect("hw frames");
        let codec_name = encoder
            .current_encoder()
            .map(|e| e.codec_name())
            .unwrap_or_default();

        let wall_start = Instant::now();
        let cpu_start = process_cpu_seconds();
        let mut convert_s = 0.0;
        let mut encode_s = 0.0;

        for i in 0..total_frames {
            let tex = &frames[i % frames.len()];
            let t0 = Instant::now();
            let hw_frame = hw_frames.convert_texture(tex).expect("hw convert_texture");
            convert_s += t0.elapsed().as_secs_f64();

            let t1 = Instant::now();
            encoder
                .queue_frame(hw_frame, Duration::from_micros(i as u64 * 33_333))
                .expect("hw queue_frame");
            encode_s += t1.elapsed().as_secs_f64();
        }
        assert!(
            encoder.is_d3d11_hw_input(),
            "D3D11 zero-copy input fell back to software during measured run"
        );
        let end_codec = encoder
            .current_encoder()
            .map(|e| e.codec_name())
            .unwrap_or_default();
        assert_eq!(end_codec, codec_name, "encoder changed during measured run");
        let t_fin = Instant::now();
        encoder.finish().expect("hw finish");
        encode_s += t_fin.elapsed().as_secs_f64();

        let wall_ms = wall_start.elapsed().as_secs_f64() * 1000.0;
        let cpu_ms = (process_cpu_seconds() - cpu_start) * 1000.0;
        let bytes = dir_m4s_bytes(dir);
        (
            RunMetrics {
                wall_ms,
                cpu_ms,
                convert_ms: convert_s * 1000.0,
                encode_ms: encode_s * 1000.0,
                bytes,
            },
            codec_name,
        )
    }

    fn dir_m4s_bytes(dir: &Path) -> u64 {
        std::fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| {
                matches!(
                    e.path().extension().and_then(|s| s.to_str()),
                    Some("m4s" | "mp4")
                )
            })
            .map(|e| e.metadata().map(|m| m.len()).unwrap_or(0))
            .sum()
    }

    struct DecodedVerification {
        count: usize,
        width: u32,
        height: u32,
        sample_y_planes: Vec<Vec<u8>>,
    }

    fn extract_y_plane(frame: &ffmpeg::frame::Video) -> Vec<u8> {
        let w = frame.width() as usize;
        let h = frame.height() as usize;
        let stride = frame.stride(0);
        let src = frame.data(0);
        let mut out = Vec::with_capacity(w * h);
        for y in 0..h {
            out.extend_from_slice(&src[y * stride..y * stride + w]);
        }
        out
    }

    fn luma_mae_and_psnr(a: &[Vec<u8>], b: &[Vec<u8>]) -> (f64, f64) {
        assert_eq!(a.len(), b.len());
        let mut abs_sum = 0.0f64;
        let mut sq_sum = 0.0f64;
        let mut n = 0usize;
        for (fa, fb) in a.iter().zip(b.iter()) {
            assert_eq!(fa.len(), fb.len());
            for (&pa, &pb) in fa.iter().zip(fb.iter()) {
                let d = (pa as f64) - (pb as f64);
                abs_sum += d.abs();
                sq_sum += d * d;
                n += 1;
            }
        }
        let mae = abs_sum / n.max(1) as f64;
        let mse = sq_sum / n.max(1) as f64;
        let psnr = if mse <= 1e-12 {
            99.9
        } else {
            10.0 * (255.0f64 * 255.0 / mse).log10()
        };
        (mae, psnr)
    }

    fn remux_and_verify_decoded(dir: &Path, sample_indices: &[usize]) -> DecodedVerification {
        let mut m4s: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("m4s"))
            .collect();
        m4s.sort();
        let mp4 = dir.join("combined.mp4");
        concatenate_m4s_segments_with_init(&dir.join("init.mp4"), &m4s, &mp4).expect("remux");
        let mut ictx = ffmpeg::format::input(&mp4).expect("open mp4");
        let stream = ictx.streams().best(ffmpeg::media::Type::Video).unwrap();
        let idx = stream.index();
        let ctx = ffmpeg::codec::context::Context::from_parameters(stream.parameters()).unwrap();
        let mut dec = ctx.decoder().video().unwrap();
        let mut frame = ffmpeg::frame::Video::empty();
        let mut count = 0usize;
        let mut dims = (0u32, 0u32);
        let mut sample_y_planes = Vec::with_capacity(sample_indices.len());
        for (s, pkt) in ictx.packets() {
            if s.index() != idx {
                continue;
            }
            dec.send_packet(&pkt).unwrap();
            while dec.receive_frame(&mut frame).is_ok() {
                dims = (frame.width(), frame.height());
                if sample_indices.contains(&count) {
                    sample_y_planes.push(extract_y_plane(&frame));
                }
                count += 1;
            }
        }
        dec.send_eof().unwrap();
        while dec.receive_frame(&mut frame).is_ok() {
            dims = (frame.width(), frame.height());
            if sample_indices.contains(&count) {
                sample_y_planes.push(extract_y_plane(&frame));
            }
            count += 1;
        }
        DecodedVerification {
            count,
            width: dims.0,
            height: dims.1,
            sample_y_planes,
        }
    }

    /// Measures raw `h264_qsv` (`preset=faster`) on identical pre-converted
    /// software NV12 frames with `look_ahead=1` vs `look_ahead=0` so the
    /// rate-control delta can be attributed separately from zero-copy savings.
    fn run_qsv_lookahead_control(
        case: BenchCase,
        total_frames: usize,
        look_ahead: &str,
    ) -> Option<(f64, f64)> {
        let codec = ffmpeg::encoder::find_by_name("h264_qsv")?;
        let mut nv12_frames = Vec::with_capacity(UNIQUE_FRAMES);
        for idx in 0..UNIQUE_FRAMES {
            let mut frame =
                ffmpeg::frame::Video::new(ffmpeg::format::Pixel::NV12, case.out_w, case.out_h);
            let y_stride = frame.stride(0);
            let y_data = frame.data_mut(0);
            for y in 0..case.out_h as usize {
                let val = ((y + idx * 7) % 200 + 20) as u8;
                y_data[y * y_stride..y * y_stride + case.out_w as usize].fill(val);
            }
            let uv_stride = frame.stride(1);
            let uv_data = frame.data_mut(1);
            for y in 0..(case.out_h as usize / 2) {
                uv_data[y * uv_stride..y * uv_stride + case.out_w as usize].fill(128);
            }
            nv12_frames.push(frame);
        }

        let bitrate =
            ((case.out_w as f64) * (case.out_h as f64) * 30.0 * (case.bpp as f64)).round() as usize;

        let enc_ctx = ffmpeg::codec::context::Context::new_with_codec(codec);
        let mut encoder = enc_ctx.encoder().video().ok()?;
        encoder.set_width(case.out_w);
        encoder.set_height(case.out_h);
        encoder.set_format(ffmpeg::format::Pixel::NV12);
        encoder.set_time_base(ffmpeg::Rational(1, 1_000_000));
        encoder.set_frame_rate(Some(ffmpeg::Rational(30, 1)));
        encoder.set_colorspace(ffmpeg::color::Space::BT709);
        encoder.set_color_range(ffmpeg::color::Range::MPEG);
        encoder.set_bit_rate(bitrate);
        encoder.set_max_bit_rate(bitrate * 3 / 2);

        let mut opts = ffmpeg::Dictionary::new();
        opts.set("preset", "faster");
        opts.set("look_ahead", look_ahead);
        opts.set("g", "60");
        let mut opened = encoder.open_as_with(codec, opts).ok()?;

        let wall_start = Instant::now();
        let cpu_start = process_cpu_seconds();
        let mut packet = ffmpeg::Packet::empty();
        let frame_count = nv12_frames.len();
        for i in 0..total_frames {
            let f = &mut nv12_frames[i % frame_count];
            f.set_pts(Some(i as i64 * 33_333));
            opened.send_frame(f).ok()?;
            while opened.receive_packet(&mut packet).is_ok() {}
        }
        opened.send_eof().ok()?;
        while opened.receive_packet(&mut packet).is_ok() {}

        Some((
            wall_start.elapsed().as_secs_f64() * 1000.0,
            (process_cpu_seconds() - cpu_start) * 1000.0,
        ))
    }

    fn median(mut values: Vec<f64>) -> f64 {
        values.sort_by(|a, b| a.total_cmp(b));
        values[values.len() / 2]
    }

    pub fn run() {
        ffmpeg::init().expect("ffmpeg init");
        ffmpeg::log::set_level(ffmpeg::log::Level::Warning);
        let (device, context) = create_device();

        println!("Windows D3D11 Zero-Copy Sequential Fragmented Recording Benchmark");
        println!(
            "Frames per run: {} (30 fps = {:.1}s), {} interleaved pairs (sequential convert+encode; production overlaps stages)\n",
            BENCH_FRAMES,
            BENCH_FRAMES as f64 / 30.0,
            PAIRS
        );

        let cases = [
            BenchCase {
                label: "1080p -> 1080p (Studio)",
                in_w: 1920,
                in_h: 1080,
                out_w: 1920,
                out_h: 1080,
                bpp: H264EncoderBuilder::QUALITY_BPP,
            },
            BenchCase {
                label: "1440p -> 1080p (Instant/Scaled)",
                in_w: 2560,
                in_h: 1440,
                out_w: 1920,
                out_h: 1080,
                bpp: H264EncoderBuilder::INSTANT_MODE_BPP,
            },
            BenchCase {
                label: "4K -> 1080p (Instant/Scaled)",
                in_w: 3840,
                in_h: 2160,
                out_w: 1920,
                out_h: 1080,
                bpp: H264EncoderBuilder::INSTANT_MODE_BPP,
            },
            BenchCase {
                label: "4K -> 4K (4K Studio)",
                in_w: 3840,
                in_h: 2160,
                out_w: 3840,
                out_h: 2160,
                bpp: H264EncoderBuilder::QUALITY_BPP,
            },
        ];

        // Sample five distinct animation phases across the 30-frame texture
        // cycle (0 % 30 = 0, 11 % 30 = 11, 23 % 30 = 23, 97 % 30 = 7,
        // 179 % 30 = 29) so a frozen first frame cannot pass parity checks.
        let sample_indices = [0usize, 11, 23, BENCH_FRAMES / 2 + 7, BENCH_FRAMES - 1];

        for case in cases {
            println!(
                "=== {} ({}x{} -> {}x{}, bpp={:.2}) ===",
                case.label, case.in_w, case.in_h, case.out_w, case.out_h, case.bpp
            );
            let frames = build_gpu_frames(&device, case.in_w, case.in_h, UNIQUE_FRAMES);

            // Warmup both paths (also primes encoder self-test cache & driver JIT).
            let warm_sw = tempfile::tempdir().unwrap();
            let warm_hw = tempfile::tempdir().unwrap();
            let _ = run_software_path(
                &device,
                &context,
                &frames,
                case,
                WARMUP_FRAMES,
                warm_sw.path(),
            );
            let _ = run_d3d11_hw_path(&device, &frames, case, WARMUP_FRAMES, warm_hw.path());

            let mut sw_runs = Vec::with_capacity(PAIRS);
            let mut hw_runs = Vec::with_capacity(PAIRS);
            let mut qsv_la1_runs = Vec::with_capacity(PAIRS);
            let mut qsv_la0_runs = Vec::with_capacity(PAIRS);
            let mut measured_sw_codec = String::new();
            let mut measured_hw_codec = String::new();
            let mut luma_maes = Vec::with_capacity(PAIRS);
            let mut luma_psnrs = Vec::with_capacity(PAIRS);

            for pair in 0..PAIRS {
                let sw_dir = tempfile::tempdir().unwrap();
                let hw_dir = tempfile::tempdir().unwrap();
                let ((sw_m, sw_c), (hw_m, hw_c)) = if pair % 2 == 0 {
                    let sw = run_software_path(
                        &device,
                        &context,
                        &frames,
                        case,
                        BENCH_FRAMES,
                        sw_dir.path(),
                    );
                    let hw = run_d3d11_hw_path(&device, &frames, case, BENCH_FRAMES, hw_dir.path());
                    (sw, hw)
                } else {
                    let hw = run_d3d11_hw_path(&device, &frames, case, BENCH_FRAMES, hw_dir.path());
                    let sw = run_software_path(
                        &device,
                        &context,
                        &frames,
                        case,
                        BENCH_FRAMES,
                        sw_dir.path(),
                    );
                    (sw, hw)
                };

                assert_eq!(
                    sw_c, hw_c,
                    "measured pair {pair} used different codecs ({sw_c} vs {hw_c})"
                );
                measured_sw_codec = sw_c;
                measured_hw_codec = hw_c;

                let sw_dec = remux_and_verify_decoded(sw_dir.path(), &sample_indices);
                let hw_dec = remux_and_verify_decoded(hw_dir.path(), &sample_indices);
                assert_eq!((sw_dec.width, sw_dec.height), (case.out_w, case.out_h));
                assert_eq!((hw_dec.width, hw_dec.height), (case.out_w, case.out_h));
                assert_eq!(
                    sw_dec.count, BENCH_FRAMES,
                    "SW decoded frame count mismatch"
                );
                assert_eq!(
                    hw_dec.count, BENCH_FRAMES,
                    "HW decoded frame count mismatch"
                );

                let (mae, psnr) =
                    luma_mae_and_psnr(&sw_dec.sample_y_planes, &hw_dec.sample_y_planes);
                assert_ne!(
                    hw_dec.sample_y_planes[0], hw_dec.sample_y_planes[1],
                    "HW decoded samples at distinct animation phases must not be identical (frozen output)"
                );
                assert!(
                    mae <= 3.0 && psnr >= 35.0,
                    "decoded luma parity out of bounds on pair {pair}: MAE={mae:.2}, PSNR={psnr:.1}dB"
                );
                luma_maes.push(mae);
                luma_psnrs.push(psnr);

                if measured_hw_codec == "h264_qsv"
                    && let (Some(la1), Some(la0)) = (
                        run_qsv_lookahead_control(case, BENCH_FRAMES, "1"),
                        run_qsv_lookahead_control(case, BENCH_FRAMES, "0"),
                    )
                {
                    qsv_la1_runs.push(la1);
                    qsv_la0_runs.push(la0);
                }

                sw_runs.push(sw_m);
                hw_runs.push(hw_m);
            }

            let sw_wall = median(sw_runs.iter().map(|r| r.wall_ms).collect());
            let hw_wall = median(hw_runs.iter().map(|r| r.wall_ms).collect());
            let sw_cpu = median(sw_runs.iter().map(|r| r.cpu_ms).collect());
            let hw_cpu = median(hw_runs.iter().map(|r| r.cpu_ms).collect());
            let sw_conv = median(sw_runs.iter().map(|r| r.convert_ms).collect());
            let hw_conv = median(hw_runs.iter().map(|r| r.convert_ms).collect());
            let sw_enc = median(sw_runs.iter().map(|r| r.encode_ms).collect());
            let hw_enc = median(hw_runs.iter().map(|r| r.encode_ms).collect());
            let med_mae = median(luma_maes);
            let med_psnr = median(luma_psnrs);

            let wall_reduction = (1.0 - hw_wall / sw_wall) * 100.0;
            let wall_speedup = sw_wall / hw_wall;
            let cpu_reduction = (1.0 - hw_cpu / sw_cpu) * 100.0;
            let cpu_speedup = sw_cpu / hw_cpu;

            println!(
                "  BEFORE ({measured_sw_codec}, shipped SW readback): wall={sw_wall:.1}ms ({:.1} fps), CPU={sw_cpu:.1}ms ({:.2}ms/f), readback={sw_conv:.1}ms, encode={sw_enc:.1}ms, size={:.1}KB",
                BENCH_FRAMES as f64 / (sw_wall / 1000.0),
                sw_cpu / BENCH_FRAMES as f64,
                sw_runs[0].bytes as f64 / 1024.0
            );
            if !qsv_la1_runs.is_empty() && !qsv_la0_runs.is_empty() {
                let la1_wall = median(qsv_la1_runs.iter().map(|r| r.0).collect());
                let la0_wall = median(qsv_la0_runs.iter().map(|r| r.0).collect());
                let la1_cpu = median(qsv_la1_runs.iter().map(|r| r.1).collect());
                let la0_cpu = median(qsv_la0_runs.iter().map(|r| r.1).collect());
                let la_wall_delta = la1_wall - la0_wall;
                let la_cpu_delta = la1_cpu - la0_cpu;
                println!(
                    "  QSV LOOKAHEAD MICRO-CONTROL (synthetic NV12 only, preset=faster): look_ahead=1 wall={la1_wall:.1}ms CPU={la1_cpu:.1}ms vs look_ahead=0 wall={la0_wall:.1}ms CPU={la0_cpu:.1}ms (delta: wall {la_wall_delta:+.1}ms, CPU {la_cpu_delta:+.1}ms)"
                );
            }
            println!(
                "  AFTER  ({measured_hw_codec}, D3D11 zero-copy): wall={hw_wall:.1}ms ({:.1} fps), CPU={hw_cpu:.1}ms ({:.2}ms/f), gpu_vpp={hw_conv:.1}ms, encode={hw_enc:.1}ms, size={:.1}KB",
                BENCH_FRAMES as f64 / (hw_wall / 1000.0),
                hw_cpu / BENCH_FRAMES as f64,
                hw_runs[0].bytes as f64 / 1024.0
            );
            println!(
                "  SHIPPED GAIN: wall {wall_reduction:+.1}% ({wall_speedup:.2}x faster) | CPU {cpu_reduction:+.1}% ({cpu_speedup:.2}x less CPU) | decoded luma MAE={med_mae:.2}, PSNR={med_psnr:.1}dB (all {PAIRS} pairs verified)\n"
            );
        }
    }
}
