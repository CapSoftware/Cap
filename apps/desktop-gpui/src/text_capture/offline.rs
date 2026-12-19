use std::fs::OpenOptions;
use std::io::{Cursor, Read};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::Path;
use std::thread;

use anyhow::{Context, Result, ensure};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, RgbImage};
use ort::session::Session;
use ort::value::Tensor;

use super::format::{Recognized, TextLine};

const LATIN: &str = include_str!("ocr-latin-keys.txt");
const CJK: &str = include_str!("ocr-cjk-keys.txt");
const MAX_FILE_BYTES: u64 = 24 * 1024 * 1024;
const MAX_SIDE: u32 = 2560;
const MAX_PIXELS: u64 = 4 * 1024 * 1024;
const DETECTOR_SIDE: usize = 1280;
const MAX_LINES: usize = 64;
const MAX_LINE_WIDTH: usize = 2048;
const MAX_TOTAL_WIDTH: usize = 24_576;
const LINE_HEIGHT: usize = 48;

pub(super) fn recognize(path: &Path, dir: &Path) -> Result<Recognized, String> {
    let image = open_image(path).map_err(|error| format!("Cannot read the selection: {error}"))?;
    if is_uniform(&image) {
        return Ok(Recognized::default());
    }
    let models = super::model_files::load_verified(dir)
        .map_err(|error| format!("Invalid model: {error}"))?;
    cap_camera_effects::initialize_onnx_runtime()
        .map_err(|error| format!("Cannot start offline text recognition: {error}"))?;
    run(image, models).map_err(|error| format!("Offline text recognition failed: {error}"))
}

fn open_image(path: &Path) -> Result<RgbImage> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file() && metadata.len() <= MAX_FILE_BYTES,
        "Unsupported image size"
    );
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes)?;
    decode_image(&bytes)
}

fn decode_image(bytes: &[u8]) -> Result<RgbImage> {
    ensure!(bytes.len() as u64 <= MAX_FILE_BYTES, "Image is too large");
    let format = image::guess_format(bytes)?;
    ensure!(
        matches!(format, ImageFormat::Png | ImageFormat::Jpeg),
        "Unsupported image type"
    );
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(32 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader.into_decoder()?;
    let (w, h) = decoder.dimensions();
    ensure!(
        w > 0 && h > 0 && u64::from(w) * u64::from(h) <= MAX_PIXELS,
        "Unsupported image dimensions"
    );
    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    if image.color().has_alpha() {
        let rgba = image.as_rgba8().context("Unsupported alpha channel")?;
        ensure!(
            rgba.as_raw().chunks_exact(4).all(|pixel| pixel[3] == 255),
            "Non-opaque selection"
        );
    }
    image.apply_orientation(orientation);
    Ok(image.into_rgb8())
}

fn is_uniform(image: &RgbImage) -> bool {
    let bytes = image.as_raw();
    bytes[3..] == bytes[..bytes.len() - 3]
}

fn session(bytes: Vec<u8>) -> ort::Result<Session> {
    Session::builder()?
        .with_intra_threads(2)?
        .with_inter_threads(1)?
        .with_intra_op_spinning(false)?
        .with_inter_op_spinning(false)?
        .commit_from_memory(&bytes)
}

fn run(image: RgbImage, [detector, latin, cjk]: [Vec<u8>; 3]) -> Result<Recognized> {
    let (regions, latin, cjk) = thread::scope(|scope| -> Result<_> {
        let latin = thread::Builder::new().spawn_scoped(scope, move || session(latin))?;
        let cjk = thread::Builder::new().spawn_scoped(scope, move || session(cjk))?;
        let regions = detect(&mut session(detector)?, &image);
        let latin = latin
            .join()
            .map_err(|_| anyhow::anyhow!("Latin model failed to load"))??;
        let cjk = cjk
            .join()
            .map_err(|_| anyhow::anyhow!("CJK model failed to load"))??;
        Ok((regions?, latin, cjk))
    })?;
    let inputs = line_inputs(&image, &regions)?;
    drop(image);
    let (latin, cjk) = thread::scope(|scope| -> Result<_> {
        let western = thread::Builder::new()
            .stack_size(16 * 1024 * 1024)
            .spawn_scoped(scope, || read_lines(latin, &inputs, LATIN))?;
        let east = read_lines(cjk, &inputs, CJK);
        let western = western
            .join()
            .map_err(|_| anyhow::anyhow!("Latin recognition failed"))?;
        Ok((western?, east?))
    })?;
    assemble(regions, latin, cjk)
}

fn assemble(
    regions: Vec<Region>,
    latin: Vec<Prediction>,
    cjk: Vec<Prediction>,
) -> Result<Recognized> {
    ensure!(
        !regions.is_empty() && regions.len() == latin.len() && regions.len() == cjk.len(),
        "Incomplete recognition"
    );
    let mut found = Recognized::default();
    for ((region, latin), cjk) in regions.into_iter().zip(latin).zip(cjk) {
        let text = select(latin, cjk)?;
        found.lines.push(TextLine::new(
            text,
            region.x as f32,
            region.y as f32,
            region.w as f32,
            region.h as f32,
        ));
    }
    Ok(found)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Region {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

impl Region {
    fn twice_center_y(self) -> usize {
        self.y * 2 + self.h
    }

    fn line_width(self) -> Result<usize> {
        ensure!(
            self.w > 0 && self.h > 0 && self.h <= self.w * 2,
            "Unsupported text orientation"
        );
        let width = (LINE_HEIGHT * self.w).div_ceil(self.h);
        ensure!(width <= MAX_LINE_WIDTH, "Text line is too long");
        Ok(width)
    }
}

fn line_inputs(image: &RgbImage, regions: &[Region]) -> Result<Vec<Tensor<f32>>> {
    let mut total = 0;
    let mut inputs = Vec::with_capacity(regions.len());
    for &region in regions {
        let width = region.line_width()?;
        let stride = width.max(320);
        total += stride;
        ensure!(
            total <= MAX_TOTAL_WIDTH,
            "Too much text for offline recognition"
        );
        inputs.push(input(
            image,
            region,
            width,
            LINE_HEIGHT,
            stride,
            [0.5; 3],
            [0.5; 3],
        )?);
    }
    Ok(inputs)
}

fn axis(i: usize, size: usize, extent: usize) -> (usize, usize, f32) {
    let pos = ((i as f32 + 0.5) * size as f32 / extent as f32 - 0.5).clamp(0., (size - 1) as f32);
    let lo = pos as usize;
    (lo, (lo + 1).min(size - 1), pos - lo as f32)
}

fn input(
    image: &RgbImage,
    area: Region,
    width: usize,
    height: usize,
    stride: usize,
    mean: [f32; 3],
    deviation: [f32; 3],
) -> ort::Result<Tensor<f32>> {
    let planes = input_planes(image, area, width, height, stride, mean, deviation);
    Tensor::from_array(([1, 3, height, stride], planes))
}

fn input_planes(
    image: &RgbImage,
    area: Region,
    width: usize,
    height: usize,
    stride: usize,
    mean: [f32; 3],
    deviation: [f32; 3],
) -> Vec<f32> {
    let mut planes = vec![0.; 3 * height * stride];
    let (blue, rest) = planes.split_at_mut(height * stride);
    let (green, red) = rest.split_at_mut(height * stride);
    let columns: Vec<_> = (0..width).map(|x| axis(x, area.w, width)).collect();
    let row_width = image.width() as usize;
    let pixels = image.as_raw().as_chunks::<3>().0;
    for y in 0..height {
        let (a, b, dy) = axis(y, area.h, height);
        let top = &pixels[(a + area.y) * row_width + area.x..];
        let bottom = &pixels[(b + area.y) * row_width + area.x..];
        for (x, &(l, r, dx)) in columns.iter().enumerate() {
            let (tl, tr, bl, br) = (top[l], top[r], bottom[l], bottom[r]);
            let value = |channel: usize| {
                let c = 2 - channel;
                let p = tl[c] as f32;
                let q = bl[c] as f32;
                let upper = p + (tr[c] as f32 - p) * dx;
                let lower = q + (br[c] as f32 - q) * dx;
                let sample = (upper + (lower - upper) * dy) / 255.;
                (sample - mean[channel]) / deviation[channel]
            };
            let i = y * stride + x;
            blue[i] = value(0);
            green[i] = value(1);
            red[i] = value(2);
        }
    }
    planes
}

fn detect(model: &mut Session, image: &RgbImage) -> Result<Vec<Region>> {
    let (w, h) = (image.width() as usize, image.height() as usize);
    let scale = (96. / h as f32)
        .clamp(1., 2.)
        .min(DETECTOR_SIDE as f32 / w.max(h) as f32);
    let align = |n: usize| (n as f32 * scale / 32.).round() as usize * 32;
    let (width, height) = (align(w), align(h));
    ensure!(width > 0 && height > 0, "Selection is too narrow");
    let area = Region { x: 0, y: 0, w, h };
    let tensor = input(
        image,
        area,
        width,
        height,
        width,
        [0.485, 0.456, 0.406],
        [0.229, 0.224, 0.225],
    )?;
    let outputs = model.run(ort::inputs![tensor])?;
    ensure!(outputs.len() == 1, "Missing detector output");
    let (shape, data) = outputs[0].try_extract_tensor::<f32>()?;
    ensure!(
        shape[..] == [1, 1, height as i64, width as i64],
        "Unexpected detector shape"
    );
    regions(data, width, height, w, h)
}

fn regions(
    data: &[f32],
    width: usize,
    height: usize,
    source_width: usize,
    source_height: usize,
) -> Result<Vec<Region>> {
    ensure!(
        source_width > 0
            && source_height > 0
            && width > 0
            && height > 0
            && width <= DETECTOR_SIDE
            && height <= DETECTOR_SIDE
            && data.len() == width * height,
        "Invalid text map"
    );
    let mut marks = Vec::with_capacity(data.len());
    for &value in data {
        ensure!((0.0..=1.0).contains(&value), "Invalid text score");
        marks.push(value >= 0.3);
    }
    let mut boxes = Vec::new();
    let mut stack = Vec::new();
    let mut candidates = 0;
    for i in 0..marks.len() {
        if !marks[i] {
            continue;
        }
        candidates += 1;
        ensure!(candidates <= 1000, "Too many possible text regions");
        marks[i] = false;
        stack.push(i);
        let (mut left, mut top, mut right, mut bottom) = (width, height, 0, 0);
        let (mut sum, mut count) = (0., 0usize);
        while let Some(p) = stack.pop() {
            let (x, y) = (p % width, p / width);
            left = left.min(x);
            top = top.min(y);
            right = right.max(x + 1);
            bottom = bottom.max(y + 1);
            sum += data[p];
            count += 1;
            for row in y.saturating_sub(1)..=(y + 1).min(height - 1) {
                for col in x.saturating_sub(1)..=(x + 1).min(width - 1) {
                    let next = row * width + col;
                    if marks[next] {
                        marks[next] = false;
                        stack.push(next);
                    }
                }
            }
        }
        let (w, h) = (right - left, bottom - top);
        if count < 12 || w < 3 || h < 3 {
            continue;
        }
        ensure!(sum / count as f32 >= 0.6, "Uncertain text region");
        ensure!(boxes.len() < MAX_LINES, "Too many text regions");
        let margin = (w * h) as f32 / ((h + w) as f32 * 2.) * 1.55;
        let sx = source_width as f32 / width as f32;
        let sy = source_height as f32 / height as f32;
        let x = ((left as f32 - margin) * sx).floor() as usize;
        let y = ((top as f32 - margin) * sy).floor() as usize;
        let x2 = (((right as f32 + margin) * sx).ceil() as usize).min(source_width);
        let y2 = (((bottom as f32 + margin) * sy).ceil() as usize).min(source_height);
        boxes.push(Region {
            x,
            y,
            w: x2 - x,
            h: y2 - y,
        });
    }
    ensure!(!boxes.is_empty(), "No definite text regions");
    boxes.sort_unstable_by_key(|area| area.twice_center_y());
    let mut rest = &mut boxes[..];
    while let Some(&first) = rest.first() {
        let count = rest
            .iter()
            .take_while(|area| area.twice_center_y() - first.twice_center_y() < first.h.min(area.h))
            .count();
        let (row, tail) = rest.split_at_mut(count);
        row.sort_unstable_by_key(|area| area.x);
        rest = tail;
    }
    Ok(boxes)
}

struct Prediction {
    text: String,
    mean: f32,
    minimum: f32,
}

fn read_lines(
    mut model: Session,
    inputs: &[Tensor<f32>],
    dictionary: &str,
) -> Result<Vec<Prediction>> {
    let keys: Vec<_> = dictionary.lines().collect();
    let mut lines = Vec::with_capacity(inputs.len());
    for input in inputs {
        let outputs = model.run(ort::inputs![input])?;
        ensure!(outputs.len() == 1, "Missing recognition output");
        let (shape, scores) = outputs[0].try_extract_tensor::<f32>()?;
        lines.push(decode(&keys, shape, scores)?);
    }
    Ok(lines)
}

#[link(name = "Accelerate", kind = "framework")]
unsafe extern "C" {
    fn vDSP_maxvi(
        values: *const f32,
        stride: isize,
        max: *mut f32,
        index: *mut usize,
        count: usize,
    );
    fn vDSP_sve(values: *const f32, stride: isize, sum: *mut f32, count: usize);
}

fn decode(keys: &[&str], shape: &[i64], scores: &[f32]) -> Result<Prediction> {
    let classes = keys.len() + 2;
    let &[1, steps, n] = shape else {
        anyhow::bail!("Unexpected recognition shape");
    };
    ensure!(
        (1..=MAX_LINE_WIDTH as i64).contains(&steps)
            && n == classes as i64
            && steps as usize * classes == scores.len(),
        "Unexpected character scores"
    );
    let mut text = String::new();
    let mut previous = 0;
    let mut total = 0.;
    let mut minimum = 1f32;
    let mut count = 0usize;
    for step in scores.chunks_exact(classes) {
        let (mut index, mut probability, mut sum) = (0, 0., 0.);
        // The CJK model emits 18,385 probabilities per step. Both routines read
        // one nonempty contiguous slice and write only to the local scalars.
        unsafe {
            vDSP_maxvi(step.as_ptr(), 1, &mut probability, &mut index, step.len());
            vDSP_sve(step.as_ptr(), 1, &mut sum, step.len());
        }
        ensure!(
            index < classes && (0.0..=1.0).contains(&probability) && (sum - 1.).abs() < 0.01,
            "Invalid character probabilities"
        );
        if index != 0 && index != previous {
            text.push_str(keys.get(index - 1).copied().unwrap_or(" "));
            total += probability;
            minimum = minimum.min(probability);
            count += 1;
        }
        previous = index;
    }
    Ok(Prediction {
        text,
        mean: total / count.max(1) as f32,
        minimum,
    })
}

fn east_asian(c: char) -> bool {
    matches!(c as u32, 0x3040..=0x30ff | 0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xf900..=0xfaff | 0x20000..=0x323af)
}

fn select(latin: Prediction, cjk: Prediction) -> Result<String> {
    let selected = if cjk.text.chars().any(east_asian) {
        cjk
    } else {
        let same = latin
            .text
            .chars()
            .filter(|c| !c.is_whitespace())
            .eq(cjk.text.chars().filter(|c| !c.is_whitespace()));
        let address =
            latin.text.contains(['@', '/']) || super::format::single_link(&latin.text).is_some();
        let required = if address { 0.99 } else { 0.97 };
        ensure!(
            (same || (!address && latin.mean >= 0.98 && !cjk.text.trim().is_empty()))
                && latin.mean.max(cjk.mean) >= required,
            "Ambiguous text"
        );
        latin
    };
    let text = selected.text.trim();
    ensure!(
        !text.is_empty()
            && !text.contains("  ")
            && selected.mean >= 0.95
            && selected.minimum >= 0.5,
        "Uncertain text"
    );
    Ok(text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(image: DynamicImage) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        image.write_to(&mut bytes, ImageFormat::Png).unwrap();
        bytes.into_inner()
    }

    #[test]
    fn input_planes_interpolate_the_crop_in_bgr_order_and_leave_padding_zero() {
        let mut image = RgbImage::from_pixel(4, 4, image::Rgb([255; 3]));
        for (x, y, v) in [(1, 1, 0), (2, 1, 40), (1, 2, 80), (2, 2, 120)] {
            image.put_pixel(x, y, image::Rgb([v, v + 10, v + 20]));
        }
        let crop = Region {
            x: 1,
            y: 1,
            w: 2,
            h: 2,
        };
        let planes = input_planes(&image, crop, 3, 1, 4, [0., 0.5, 0.25], [1., 0.5, 0.25]);
        for (i, v) in [40., 60., 80.].into_iter().enumerate() {
            assert_eq!(planes[i], (v + 20.) / 255.);
            assert_eq!(planes[i + 4], ((v + 10.) / 255. - 0.5) / 0.5);
            assert_eq!(planes[i + 8], (v / 255. - 0.25) / 0.25);
        }
        assert_eq!([planes[3], planes[7], planes[11]], [0.; 3]);
    }

    #[test]
    #[ignore = "manual offline detector input benchmark"]
    fn benchmark_detector_input() {
        let image = RgbImage::from_fn(1920, 1080, |x, y| {
            image::Rgb([(x * y) as u8, (x + 3 * y) as u8, (x ^ y) as u8])
        });
        let area = Region {
            x: 0,
            y: 0,
            w: 1920,
            h: 1080,
        };
        let mut times = [0; 11];
        for time in &mut times {
            let start = std::time::Instant::now();
            let planes = input_planes(
                &image,
                area,
                1280,
                736,
                1280,
                [0.485, 0.456, 0.406],
                [0.229, 0.224, 0.225],
            );
            *time = start.elapsed().as_micros();
            std::hint::black_box(planes);
        }
        times.sort_unstable();
        eprintln!("detector input {} us", times[5]);
    }

    #[test]
    fn only_a_uniform_opaque_image_is_definitely_blank() {
        let mut image = RgbImage::from_pixel(16, 10, image::Rgb([3, 4, 5]));
        assert!(is_uniform(&image));
        image.put_pixel(15, 9, image::Rgb([4, 4, 5]));
        assert!(!is_uniform(&image));
        assert!(regions(&[0.; 16], 4, 4, 16, 10).is_err());
        assert!(decode_image(&png(DynamicImage::new_rgba8(1, 1))).is_err());
        let image = decode_image(include_bytes!("warmup.png")).unwrap();
        assert!(!is_uniform(&image));
    }

    #[test]
    fn decoding_rejects_broken_and_oversized_images() {
        assert!(decode_image(b"not an image").is_err());
        assert!(decode_image(&png(DynamicImage::new_rgb8(MAX_SIDE + 1, 1))).is_err());
        assert!(decode_image(&include_bytes!("warmup.png")[..64]).is_err());
    }

    #[test]
    fn regions_are_clipped_to_the_source_and_ordered_by_row_then_column() {
        let mut map = [0.; 32 * 24];
        for (x, y) in [(23, 1), (0, 2), (24, 20)] {
            for row in y..y + 4 {
                map[row * 32 + x..row * 32 + x + 8].fill(0.99);
            }
        }
        let boxes = regions(&map, 32, 24, 64, 72).unwrap();
        assert_eq!(boxes.len(), 3);
        assert_eq!(boxes[0].x, 0);
        assert_eq!(boxes[1].y, 0);
        assert_eq!(boxes[2].x + boxes[2].w, 64);
        assert_eq!(boxes[2].y + boxes[2].h, 72);
    }

    #[test]
    fn a_bad_or_overloaded_text_map_cannot_yield_a_partial_result() {
        assert!(regions(&[0.99; 12], 4, 4, 4, 4).is_err());
        assert!(regions(&[f32::NAN; 16], 4, 4, 4, 4).is_err());
        let mut map = vec![0.; 4 * 6 * (MAX_LINES + 1)];
        for group in map.chunks_exact_mut(24) {
            group[..16].fill(0.99);
        }
        assert!(regions(&map, 4, map.len() / 4, 4, map.len() / 4).is_err());
        map[24..40].fill(0.45);
        assert!(regions(&map[..48], 4, 12, 4, 12).is_err());
        let wide = Region {
            x: 0,
            y: 0,
            w: 2000,
            h: 12,
        };
        assert!(wide.line_width().is_err());
    }

    #[test]
    fn ctc_collapses_repeats_except_across_blanks_and_keeps_spaces() {
        let mut scores = [0.; 7 * 4];
        for (row, index) in scores.chunks_exact_mut(4).zip([1, 1, 0, 1, 3, 2, 2]) {
            row[index] = 1.;
        }
        let line = decode(&["o", "图"], &[1, 7, 4], &scores).unwrap();
        assert_eq!(line.text, "oo 图");
        assert_eq!(line.mean, 1.);
        assert_eq!(line.minimum, 1.);
        assert_eq!(LATIN.lines().count(), 836);
        assert_eq!(CJK.lines().count(), 18_383);
    }

    #[test]
    fn ctc_rejects_wrong_dictionaries_bad_scores_and_incomplete_output() {
        let keys = ["a"];
        assert!(decode(&keys, &[1, 1, 4], &[0., 1., 0., 0.]).is_err());
        assert!(decode(&keys, &[1, 2, 3], &[0., 1., 0.]).is_err());
        assert!(decode(&keys, &[1, 1, 3], &[0., 1., f32::NAN]).is_err());
        assert!(decode(&keys, &[1, 1, 3], &[0., 0., 0.]).is_err());
    }

    fn prediction(text: &str) -> Prediction {
        Prediction {
            text: text.to_owned(),
            mean: 0.99,
            minimum: 0.90,
        }
    }

    #[test]
    fn the_two_readers_preserve_mixed_scripts_and_prefer_latin_spacing() {
        assert_eq!(
            select(prediction("Cap videos"), prediction("Cap 图像 videos")).unwrap(),
            "Cap 图像 videos"
        );
        assert_eq!(
            select(prediction("me@example.org"), prediction("me@ example.org")).unwrap(),
            "me@example.org"
        );
        assert!(
            select(
                prediction("https://cap.so/1"),
                prediction("https://cap.so/l")
            )
            .is_err()
        );
        assert!(select(prediction("A  B"), prediction("A B")).is_err());
        let weak = |text| Prediction {
            mean: 0.98,
            ..prediction(text)
        };
        assert!(select(weak("cap.so/01"), weak("cap.so/01")).is_err());
        assert!(select(prediction("partial"), prediction("")).is_err());
    }

    #[test]
    fn a_missing_or_uncertain_line_rejects_the_whole_read() {
        let rect = Region {
            x: 10,
            y: 8,
            w: 200,
            h: 24,
        };
        let rows = || vec![prediction("One"), prediction("Two")];
        assert!(assemble(vec![rect, rect], rows(), vec![prediction("One")]).is_err());
        let mut uncertain = rows();
        uncertain[1].minimum = 0.2;
        assert!(assemble(vec![rect, rect], uncertain, rows()).is_err());
        let mut uncertain = rows();
        uncertain[1].mean = 0.9;
        assert!(assemble(vec![rect, rect], uncertain, rows()).is_err());
        let result = assemble(vec![rect, rect], rows(), rows()).unwrap();
        assert!(!result.transcript);
        assert!(result.codes.is_empty());
        assert_eq!(result.lines[0], TextLine::new("One", 10., 8., 200., 24.));
    }
}
