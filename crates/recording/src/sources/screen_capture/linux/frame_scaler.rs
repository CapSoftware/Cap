use super::super::box_downscale::{area_4to3, box2x, covers, exact_downscale};
use super::VideoInfo;
use anyhow::{bail, ensure};
use ffmpeg::format::Pixel;
use ffmpeg::frame::Video;

// Instant capture stays in packed BGRZ so the camera bubble can blend before
// encode. This scaler never calls the encoder BT.709 kernel. Exact 2× is a
// 2×2 average and exact 4:3 (2560×1440 → 1920×1080) is an area box. Every
// other ratio, and any format conversion, stays on swscale bilinear.
pub(super) struct FrameScaler {
    source_format: Pixel,
    source_width: u32,
    source_height: u32,
    output_format: Pixel,
    output_width: u32,
    output_height: u32,
    kind: Kind,
    scratch: Vec<u16>,
}

enum Kind {
    Bilinear(ffmpeg::software::scaling::Context),
    Box2x,
    Area4to3,
}

impl FrameScaler {
    pub(super) fn new(
        source_format: Pixel,
        source_width: u32,
        source_height: u32,
        output: VideoInfo,
    ) -> anyhow::Result<Self> {
        let kind = if source_format == output.pixel_format
            && packed_4byte(source_format)
            && exact_downscale(
                source_width,
                source_height,
                output.width,
                output.height,
                2,
                1,
            ) {
            Kind::Box2x
        } else if source_format == output.pixel_format
            && packed_4byte(source_format)
            && exact_downscale(
                source_width,
                source_height,
                output.width,
                output.height,
                4,
                3,
            )
        {
            Kind::Area4to3
        } else {
            Kind::Bilinear(bilinear_context(
                source_format,
                source_width,
                source_height,
                output,
            )?)
        };
        let mut scratch = Vec::new();
        if matches!(kind, Kind::Area4to3) {
            let len = usize::try_from(output.width)
                .ok()
                .and_then(|width| width.checked_mul(16))
                .ok_or_else(|| anyhow::anyhow!("frame dimensions overflow"))?;
            scratch.resize(len, 0);
        }
        Ok(Self {
            source_format,
            source_width,
            source_height,
            output_format: output.pixel_format,
            output_width: output.width,
            output_height: output.height,
            kind,
            scratch,
        })
    }

    fn matches(&self, frame: &Video, output: VideoInfo) -> bool {
        self.source_format == frame.format()
            && self.source_width == frame.width()
            && self.source_height == frame.height()
            && self.output_format == output.pixel_format
            && self.output_width == output.width
            && self.output_height == output.height
    }

    pub(super) fn scale(&mut self, frame: &Video, output: VideoInfo) -> anyhow::Result<Video> {
        if frame.format() == output.pixel_format
            && frame.width() == output.width
            && frame.height() == output.height
        {
            return Ok(frame.clone());
        }
        if !self.matches(frame, output) {
            *self = Self::new(frame.format(), frame.width(), frame.height(), output)?;
        }
        match &mut self.kind {
            Kind::Bilinear(context) => {
                let mut scaled = Video::empty();
                context.run(frame, &mut scaled)?;
                scaled.set_pts(frame.pts());
                Ok(scaled)
            }
            Kind::Box2x => scale_box2x(frame, output),
            Kind::Area4to3 => scale_area43(frame, output, &mut self.scratch),
        }
    }
}

fn bilinear_context(
    source_format: Pixel,
    source_width: u32,
    source_height: u32,
    output: VideoInfo,
) -> anyhow::Result<ffmpeg::software::scaling::Context> {
    Ok(ffmpeg::software::scaling::Context::get(
        source_format,
        source_width,
        source_height,
        output.pixel_format,
        output.width,
        output.height,
        ffmpeg::software::scaling::Flags::BILINEAR,
    )?)
}

fn packed_4byte(format: Pixel) -> bool {
    matches!(
        format,
        Pixel::BGRA
            | Pixel::BGRZ
            | Pixel::RGBA
            | Pixel::RGBZ
            | Pixel::ABGR
            | Pixel::ZBGR
            | Pixel::ARGB
            | Pixel::ZRGB
    )
}

fn scale_box2x(frame: &Video, output: VideoInfo) -> anyhow::Result<Video> {
    let dw = output.width as usize;
    let dh = output.height as usize;
    ensure!(
        frame.width() as usize == dw.saturating_mul(2)
            && frame.height() as usize == dh.saturating_mul(2),
        "2× box scale expected {}x{} from {}x{}",
        output.width,
        output.height,
        frame.width(),
        frame.height()
    );
    let mut scaled = Video::new(output.pixel_format, output.width, output.height);
    scaled.set_pts(frame.pts());
    let (src, src_stride) = plane(frame)?;
    let dst_stride = scaled.stride(0);
    let dst = scaled.data_mut(0);
    ensure!(
        covers(src_stride, dw * 8, dh * 2, src.len()) && covers(dst_stride, dw * 4, dh, dst.len()),
        "2× box scale frame is shorter than its stride"
    );
    box2x(src, src_stride, dst, dst_stride, dw, dh);
    Ok(scaled)
}

fn scale_area43(frame: &Video, output: VideoInfo, scratch: &mut Vec<u16>) -> anyhow::Result<Video> {
    let dw = output.width as usize;
    let dh = output.height as usize;
    ensure!(
        exact_downscale(
            frame.width(),
            frame.height(),
            output.width,
            output.height,
            4,
            3
        ),
        "4:3 area scale expected {}x{} from {}x{}",
        output.width,
        output.height,
        frame.width(),
        frame.height()
    );
    let band = dw
        .checked_mul(16)
        .ok_or_else(|| anyhow::anyhow!("frame dimensions overflow"))?;
    if scratch.len() < band {
        scratch.resize(band, 0);
    }
    let mut scaled = Video::new(output.pixel_format, output.width, output.height);
    scaled.set_pts(frame.pts());
    let (src, src_stride) = plane(frame)?;
    let dst_stride = scaled.stride(0);
    let dst = scaled.data_mut(0);
    ensure!(
        covers(
            src_stride,
            frame.width() as usize * 4,
            frame.height() as usize,
            src.len()
        ) && covers(dst_stride, dw * 4, dh, dst.len()),
        "4:3 area scale frame is shorter than its stride"
    );
    area_4to3(
        src,
        src_stride,
        dst,
        dst_stride,
        frame.width() as usize,
        frame.height() as usize,
        &mut scratch[..band],
    );
    Ok(scaled)
}

fn plane(frame: &Video) -> anyhow::Result<(&[u8], usize)> {
    let stride = frame.stride(0);
    let row = frame.width() as usize * 4;
    if stride < row {
        bail!(
            "packed frame stride {stride} is shorter than a {}px row",
            frame.width()
        );
    }
    Ok((frame.data(0), stride))
}

#[cfg(test)]
mod tests {
    use super::super::super::box_downscale::{area_reference, box2x_reference};
    use super::*;
    use std::time::Instant;

    #[test]
    fn exact_2x_bgrz_keeps_format_pts_and_matches_the_average() {
        ffmpeg::init().expect("FFmpeg initializes");
        let frame = painted(Pixel::BGRZ, 32, 18, Some(41), |x, y| {
            [(x * 3) as u8, (y * 5) as u8, (x + y) as u8, 0]
        });
        let output = VideoInfo::from_raw_ffmpeg(Pixel::BGRZ, 16, 9, 60);
        let scaled = scale_twice(&frame, output);
        assert_eq!(scaled.format(), Pixel::BGRZ);
        assert_eq!((scaled.width(), scaled.height()), (16, 9));
        assert_eq!(scaled.pts(), Some(41));
        assert_eq!(
            active(&scaled),
            reference_box2x_frame(&frame),
            "2× FrameScaler drifted from the 2×2 average"
        );
    }

    #[test]
    fn exact_4to3_bgrz_keeps_format_pts_and_matches_the_area_box() {
        ffmpeg::init().expect("FFmpeg initializes");
        let frame = painted(Pixel::BGRZ, 32, 24, Some(7), |x, y| {
            [(x * 13 + y) as u8, (y * 9) as u8, (x ^ y) as u8, 0]
        });
        let output = VideoInfo::from_raw_ffmpeg(Pixel::BGRZ, 24, 18, 60);
        let scaled = scale_twice(&frame, output);
        assert_eq!(scaled.format(), Pixel::BGRZ);
        assert_eq!((scaled.width(), scaled.height()), (24, 18));
        assert_eq!(scaled.pts(), Some(7));
        assert_eq!(active(&scaled), reference_area_frame(&frame));
    }

    #[test]
    fn checkerboard_2x_is_the_rounded_average_and_not_bilinear() {
        ffmpeg::init().expect("FFmpeg initializes");
        let frame = painted(Pixel::BGRZ, 16, 12, None, |x, y| {
            let on = u8::from((x + y) % 2 == 0).wrapping_mul(255);
            [on, on, on, 0]
        });
        let output = VideoInfo::from_raw_ffmpeg(Pixel::BGRZ, 8, 6, 60);
        let scaled = scale_twice(&frame, output);
        let pixels = active(&scaled);
        assert!(
            pixels
                .chunks_exact(4)
                .all(|pixel| pixel == [128, 128, 128, 0]),
            "2×2 average of a checkerboard is 128, got {pixels:?}"
        );
        let bilinear = bilinear(&frame, output);
        assert_ne!(
            pixels,
            active(&bilinear),
            "checkerboard 2× matched bilinear, so the box path did not run"
        );
        let delta = bgr_delta(&scaled, &bilinear);
        assert!(
            delta.max > 0,
            "checkerboard BGR delta vs bilinear was empty"
        );
    }

    #[test]
    fn non_matching_ratio_matches_bilinear_bytes() {
        ffmpeg::init().expect("FFmpeg initializes");
        let frame = painted(Pixel::BGRZ, 18, 12, Some(3), |x, y| {
            [(x * 19) as u8, (y * 17) as u8, ((x + y) % 2) as u8 * 255, 0]
        });
        let output = VideoInfo::from_raw_ffmpeg(Pixel::BGRZ, 12, 8, 60);
        let scaled = scale_twice(&frame, output);
        assert_eq!(scaled.format(), Pixel::BGRZ);
        assert_eq!(scaled.pts(), Some(3));
        assert_eq!(active(&scaled), active(&bilinear(&frame, output)));
    }

    #[test]
    fn format_conversion_at_an_exact_2x_ratio_stays_on_bilinear() {
        ffmpeg::init().expect("FFmpeg initializes");
        let frame = painted(Pixel::RGBZ, 16, 12, Some(11), |x, y| {
            [x as u8, y as u8, 40, 0]
        });
        let output = VideoInfo::from_raw_ffmpeg(Pixel::BGRZ, 8, 6, 60);
        let scaled = scale_twice(&frame, output);
        assert_eq!(scaled.format(), Pixel::BGRZ);
        assert_eq!((scaled.width(), scaled.height()), (8, 6));
        assert_eq!(active(&scaled), active(&bilinear(&frame, output)));
    }

    #[test]
    fn constant_bgrz_field_matches_bilinear() {
        ffmpeg::init().expect("FFmpeg initializes");
        for (src_w, src_h, dst_w, dst_h) in [(16u32, 12, 8, 6), (16, 12, 12, 9)] {
            let frame = painted(Pixel::BGRZ, src_w, src_h, None, |_, _| [40, 80, 120, 0]);
            let output = VideoInfo::from_raw_ffmpeg(Pixel::BGRZ, dst_w, dst_h, 60);
            let scaled = scale_twice(&frame, output);
            assert_eq!(
                active(&scaled),
                active(&bilinear(&frame, output)),
                "{src_w}x{src_h}->{dst_w}x{dst_h} constant field diverged from bilinear"
            );
        }
    }

    #[test]
    fn ramp_bgr_delta_against_bilinear_stays_within_a_few_levels() {
        ffmpeg::init().expect("FFmpeg initializes");
        let cases = [(64u32, 36, 32, 18, "2x"), (64, 48, 48, 36, "4:3")];
        for (src_w, src_h, dst_w, dst_h, label) in cases {
            let (w, h) = (src_w as usize, src_h as usize);
            let frame = painted(Pixel::BGRZ, src_w, src_h, None, |x, y| {
                [
                    (x * 255 / w.max(1)) as u8,
                    (y * 255 / h.max(1)) as u8,
                    ((x + y) % 256) as u8,
                    0,
                ]
            });
            let output = VideoInfo::from_raw_ffmpeg(Pixel::BGRZ, dst_w, dst_h, 60);
            let scaled = scale_twice(&frame, output);
            let delta = bgr_delta(&scaled, &bilinear(&frame, output));
            assert!(
                delta.max <= 16,
                "{label} ramp BGR delta vs bilinear max {} mean {:.3} over {} samples",
                delta.max,
                delta.mean,
                delta.count
            );
        }
    }

    #[test]
    fn scaler_follows_a_new_output_ratio() {
        ffmpeg::init().expect("FFmpeg initializes");
        let source = painted(Pixel::BGRZ, 16, 12, Some(5), |x, y| {
            [(x * 8) as u8, (y * 8) as u8, 200, 0]
        });
        let fast = VideoInfo::from_raw_ffmpeg(Pixel::BGRZ, 8, 6, 60);
        let other = VideoInfo::from_raw_ffmpeg(Pixel::BGRZ, 10, 8, 30);
        let mut scaler = FrameScaler::new(source.format(), source.width(), source.height(), fast)
            .expect("scaler");
        let averaged = scaler.scale(&source, fast).unwrap();
        assert_eq!(active(&averaged), reference_box2x_frame(&source));
        let bilinear_out = scaler.scale(&source, other).unwrap();
        assert_eq!(bilinear_out.pts(), Some(5));
        assert_eq!(active(&bilinear_out), active(&bilinear(&source, other)));

        let next = painted(Pixel::BGRZ, 16, 16, Some(9), |x, y| {
            [(x + y) as u8, 10, 20, 0]
        });
        let area = VideoInfo::from_raw_ffmpeg(Pixel::BGRZ, 12, 12, 60);
        let boxed = scaler.scale(&next, area).unwrap();
        assert_eq!(boxed.pts(), Some(9));
        assert_eq!(active(&boxed), reference_area_frame(&next));
    }

    #[test]
    #[ignore = "release timing; cargo test -p cap-recording --release --lib frame_scaler -- --ignored --nocapture"]
    fn bench_box_downscale_against_bilinear() {
        ffmpeg::init().expect("FFmpeg initializes");
        let runs = 11;
        for (src_w, src_h, dst_w, dst_h, label) in [
            (3840u32, 2160, 1920, 1080, "2x"),
            (2560, 1440, 1920, 1080, "4:3"),
            (1920, 1080, 1280, 720, "bilinear"),
        ] {
            let frame = painted(Pixel::BGRZ, src_w, src_h, None, |x, y| {
                [
                    (x * 13 + y * 7) as u8,
                    (x * 3 + y) as u8,
                    (x.wrapping_mul(17) ^ y.wrapping_mul(29)) as u8,
                    0,
                ]
            });
            let (w, h) = (src_w as usize, src_h as usize);
            let ramp = painted(Pixel::BGRZ, src_w, src_h, None, |x, y| {
                [
                    (x * 255 / w.max(1)) as u8,
                    (y * 255 / h.max(1)) as u8,
                    ((x + y) % 256) as u8,
                    0,
                ]
            });
            let output = VideoInfo::from_raw_ffmpeg(Pixel::BGRZ, dst_w, dst_h, 60);
            let mut scaler =
                FrameScaler::new(frame.format(), frame.width(), frame.height(), output).unwrap();
            let box_times = time_runs(runs, || {
                let scaled = scaler.scale(&frame, output).unwrap();
                std::hint::black_box(scaled.data(0)[scaled.stride(0)]);
            });
            let bilinear_times = time_bilinear(&frame, output, runs);
            let scaled = scaler.scale(&frame, output).unwrap();
            let sw = bilinear(&frame, output);
            let noise = bgr_delta(&scaled, &sw);
            let ramp_scaled = scaler.scale(&ramp, output).unwrap();
            let ramp_sw = bilinear(&ramp, output);
            let smooth = bgr_delta(&ramp_scaled, &ramp_sw);
            println!(
                "{src_w}x{src_h} -> {dst_w}x{dst_h} {label:<10} scaler median {:6.2} ms (min {:6.2})  bilinear median {:6.2} ms (min {:6.2})  noise BGR max {} mean {:.3} changed {}/{}  ramp BGR max {} mean {:.3} changed {}/{}",
                median(&box_times),
                min_ms(&box_times),
                median(&bilinear_times),
                min_ms(&bilinear_times),
                noise.max,
                noise.mean,
                noise.changed,
                noise.count,
                smooth.max,
                smooth.mean,
                smooth.changed,
                smooth.count,
            );
        }
    }

    fn active_buf(buf: &[u8], stride: usize, width: usize, height: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(width * height * 4);
        for y in 0..height {
            out.extend_from_slice(&buf[y * stride..y * stride + width * 4]);
        }
        out
    }

    fn painted(
        format: Pixel,
        width: u32,
        height: u32,
        pts: Option<i64>,
        pixel: impl Fn(usize, usize) -> [u8; 4],
    ) -> Video {
        let mut frame = Video::new(format, width, height);
        frame.set_pts(pts);
        let stride = frame.stride(0);
        let data = frame.data_mut(0);
        for y in 0..height as usize {
            for x in 0..width as usize {
                let i = y * stride + x * 4;
                data[i..i + 4].copy_from_slice(&pixel(x, y));
            }
        }
        frame
    }

    fn scale_twice(frame: &Video, output: VideoInfo) -> Video {
        let mut scaler = FrameScaler::new(frame.format(), frame.width(), frame.height(), output)
            .expect("scaler");
        let first = scaler.scale(frame, output).expect("scale");
        let second = scaler.scale(frame, output).expect("scale again");
        assert_eq!(
            active(&first),
            active(&second),
            "reused scaler changed pixels"
        );
        second
    }

    fn bilinear(frame: &Video, output: VideoInfo) -> Video {
        let mut context = bilinear_context(frame.format(), frame.width(), frame.height(), output)
            .expect("bilinear context");
        let mut scaled = Video::empty();
        context.run(frame, &mut scaled).expect("bilinear scale");
        scaled.set_pts(frame.pts());
        scaled
    }

    fn active(frame: &Video) -> Vec<u8> {
        active_buf(
            frame.data(0),
            frame.stride(0),
            frame.width() as usize,
            frame.height() as usize,
        )
    }

    fn reference_box2x_frame(frame: &Video) -> Vec<u8> {
        let dw = frame.width() as usize / 2;
        let dh = frame.height() as usize / 2;
        let mut dst = vec![0u8; dw * dh * 4];
        box2x_reference(frame.data(0), frame.stride(0), &mut dst, dw * 4, dw, dh);
        dst
    }

    fn reference_area_frame(frame: &Video) -> Vec<u8> {
        let dw = frame.width() as usize / 4 * 3;
        let dh = frame.height() as usize / 4 * 3;
        let mut dst = vec![0u8; dw * dh * 4];
        area_reference(
            frame.data(0),
            frame.stride(0),
            &mut dst,
            dw * 4,
            frame.width() as usize,
            frame.height() as usize,
        );
        dst
    }

    struct Delta {
        max: u8,
        mean: f64,
        changed: usize,
        count: usize,
    }

    fn bgr_delta(left: &Video, right: &Video) -> Delta {
        let a = active(left);
        let b = active(right);
        assert_eq!(a.len(), b.len());
        let mut max = 0u8;
        let mut sum = 0u64;
        let mut changed = 0usize;
        let mut count = 0usize;
        for (pa, pb) in a.chunks_exact(4).zip(b.chunks_exact(4)) {
            for c in 0..3 {
                let diff = pa[c].abs_diff(pb[c]);
                max = max.max(diff);
                sum += u64::from(diff);
                changed += usize::from(diff != 0);
                count += 1;
            }
        }
        Delta {
            max,
            mean: if count == 0 {
                0.0
            } else {
                sum as f64 / count as f64
            },
            changed,
            count,
        }
    }

    fn time_runs(runs: usize, mut body: impl FnMut()) -> Vec<f64> {
        for _ in 0..3 {
            body();
        }
        let mut times = Vec::with_capacity(runs);
        for _ in 0..runs {
            let started = Instant::now();
            body();
            times.push(started.elapsed().as_secs_f64() * 1000.0);
        }
        times
    }

    fn time_bilinear(frame: &Video, output: VideoInfo, runs: usize) -> Vec<f64> {
        let mut context = bilinear_context(frame.format(), frame.width(), frame.height(), output)
            .expect("bilinear context");
        time_runs(runs, || {
            let mut scaled = Video::empty();
            context.run(frame, &mut scaled).expect("bilinear scale");
            std::hint::black_box(scaled.data(0).first().copied());
        })
    }

    fn median(times: &[f64]) -> f64 {
        let mut sorted = times.to_vec();
        sorted.sort_by(f64::total_cmp);
        sorted[sorted.len() / 2]
    }

    fn min_ms(times: &[f64]) -> f64 {
        times.iter().copied().fold(f64::INFINITY, f64::min)
    }
}
