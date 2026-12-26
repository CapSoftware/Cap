//! QR codes in a Capture Text selection where the system recogniser reads
//! text only (Windows.Media.Ocr, and the Linux engine). Pure Rust, so the one
//! decoder serves every platform that is not macOS (Vision reads codes there).

use super::format::Code;

/// Frames larger than this on their long side are also tried at half size:
/// the detector looks for finder patterns at a fixed scale, and a code that
/// fills a 5K selection can have modules too large for it at full size.
const HALF_SIZE_FROM: u32 = 2048;

/// Every distinct payload in the image, in the order the detector found them.
pub fn decode(image: &image::RgbaImage) -> Vec<Code> {
    let mut payloads: Vec<String> = Vec::new();
    let mut add = |found: Vec<String>| {
        for payload in found {
            if !payloads.contains(&payload) {
                payloads.push(payload);
            }
        }
    };
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 {
        return Vec::new();
    }
    let gray = luma(image);
    add(scan(&gray, width as usize, height as usize));
    if width.max(height) > HALF_SIZE_FROM {
        let (half, half_width, half_height) = halve(&gray, width as usize, height as usize);
        add(scan(&half, half_width, half_height));
    }
    payloads.into_iter().map(Code::new).collect()
}

/// Rec. 601 luma, with transparent pixels read as white (a pinned PNG with a
/// clear margin must not turn its margin into a dark frame).
fn luma(image: &image::RgbaImage) -> Vec<u8> {
    let intensity = |[r, g, b, _]: [u8; 4]| {
        (299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b)) / 1000
    };
    if cap_gpui_kernels::screenshot::is_opaque(image.as_raw()) {
        return image.pixels().map(|p| intensity(p.0) as u8).collect();
    }
    image
        .pixels()
        .map(|p| {
            let a = u32::from(p[3]);
            ((intensity(p.0) * a + 255 * (255 - a)) / 255) as u8
        })
        .collect()
}

fn halve(gray: &[u8], width: usize, height: usize) -> (Vec<u8>, usize, usize) {
    let (half_width, half_height) = ((width / 2).max(1), (height / 2).max(1));
    let mut half = Vec::with_capacity(half_width * half_height);
    for y in 0..half_height {
        for x in 0..half_width {
            let (x0, y0) = (x * 2, y * 2);
            let (x1, y1) = ((x0 + 1).min(width - 1), (y0 + 1).min(height - 1));
            let sum = u32::from(gray[y0 * width + x0])
                + u32::from(gray[y0 * width + x1])
                + u32::from(gray[y1 * width + x0])
                + u32::from(gray[y1 * width + x1]);
            half.push((sum / 4) as u8);
        }
    }
    (half, half_width, half_height)
}

fn scan(gray: &[u8], width: usize, height: usize) -> Vec<String> {
    let mut prepared =
        rqrr::PreparedImage::prepare_from_greyscale(width, height, |x, y| gray[y * width + x]);
    prepared
        .detect_grids()
        .into_iter()
        .filter_map(|grid| match grid.decode() {
            Ok((_, content)) => Some(content),
            Err(error) => {
                tracing::debug!(%error, "a QR code was found but could not be read");
                None
            }
        })
        .filter(|content| !content.trim().is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Draws `payload` as a QR code with a quiet zone at `(left, top)` on a
    /// white `width` x `height` canvas, `module` pixels per module.
    fn canvas_with_code(
        payload: &str,
        module: u32,
        (left, top): (u32, u32),
        (width, height): (u32, u32),
    ) -> image::RgbaImage {
        let mut canvas = image::RgbaImage::from_pixel(width, height, image::Rgba([255; 4]));
        draw_code(&mut canvas, payload, module, (left, top));
        canvas
    }

    fn draw_code(canvas: &mut image::RgbaImage, payload: &str, module: u32, (left, top): (u32, u32)) {
        let code = qrcode::QrCode::new(payload.as_bytes()).unwrap();
        let side = code.width() as u32;
        let colors = code.to_colors();
        let quiet = 4 * module;
        for row in 0..side {
            for column in 0..side {
                if colors[(row * side + column) as usize] != qrcode::Color::Dark {
                    continue;
                }
                for dy in 0..module {
                    for dx in 0..module {
                        canvas.put_pixel(
                            left + quiet + column * module + dx,
                            top + quiet + row * module + dy,
                            image::Rgba([0, 0, 0, 255]),
                        );
                    }
                }
            }
        }
    }

    fn payloads(image: &image::RgbaImage) -> Vec<String> {
        decode(image).into_iter().map(|code| code.payload).collect()
    }

    #[test]
    fn luma_composites_every_alpha_over_white() {
        let image = image::RgbaImage::from_fn(256, 1, |x, _| image::Rgba([20, 100, 230, x as u8]));
        let gray = luma(&image);
        for (value, alpha) in gray.into_iter().zip(0u32..) {
            assert_eq!(value, ((90 * alpha + 255 * (255 - alpha)) / 255) as u8);
        }
        let opaque = image::RgbaImage::from_pixel(17, 1, image::Rgba([20, 100, 230, 255]));
        assert_eq!(luma(&opaque), vec![90; 17]);
    }
    #[test]
    #[ignore = "manual release benchmark"]
    fn benchmark_qr_luma() {
        let input = canvas_with_code("https://cap.so", 8, (400, 250), (1920, 1080));
        let expected: Vec<_> = input.pixels().map(|p| p[0]).collect();
        let mut samples = [0; 21];
        for sample in &mut samples {
            let start = std::time::Instant::now();
            let result = std::hint::black_box(luma(&input));
            *sample = start.elapsed().as_micros();
            assert!(result == expected);
        }
        samples.sort_unstable();
        eprintln!("qr_luma {} us", samples[10]);
    }

    #[test]
    fn reads_a_link_code_exactly_as_encoded() {
        let image = canvas_with_code("https://cap.so/s/abc?x=1&y=2", 6, (40, 30), (400, 320));
        assert_eq!(payloads(&image), ["https://cap.so/s/abc?x=1&y=2"]);
    }

    #[test]
    fn reads_a_non_link_payload_untrimmed() {
        let payload = "WIFI:T:WPA;S:Cap Office;P:hunter2;;";
        let image = canvas_with_code(payload, 5, (10, 10), (300, 300));
        assert_eq!(payloads(&image), [payload]);
    }

    #[test]
    fn reads_two_codes_and_drops_repeats() {
        let mut image = image::RgbaImage::from_pixel(900, 300, image::Rgba([255; 4]));
        draw_code(&mut image, "one", 6, (10, 10));
        draw_code(&mut image, "https://two.com", 6, (330, 10));
        draw_code(&mut image, "one", 6, (640, 10));
        let mut found = payloads(&image);
        found.sort();
        assert_eq!(found, ["https://two.com", "one"]);
    }

    #[test]
    fn a_code_on_a_transparent_margin_still_reads() {
        let mut image = canvas_with_code("https://cap.so", 6, (60, 60), (360, 360));
        for (x, y, pixel) in image.enumerate_pixels_mut() {
            if x < 40 || y < 40 || x >= 320 || y >= 320 {
                *pixel = image::Rgba([0, 0, 0, 0]);
            }
        }
        assert_eq!(payloads(&image), ["https://cap.so"]);
    }

    #[test]
    fn a_huge_code_in_a_5k_frame_reads_at_half_size_too() {
        let image = canvas_with_code("https://cap.so/download", 60, (200, 100), (5120, 2880));
        assert_eq!(payloads(&image), ["https://cap.so/download"]);
    }

    #[test]
    fn text_only_and_empty_images_have_no_codes() {
        assert!(decode(&image::RgbaImage::new(0, 0)).is_empty());
        let mut stripes = image::RgbaImage::from_pixel(400, 200, image::Rgba([255; 4]));
        for (x, _, pixel) in stripes.enumerate_pixels_mut() {
            if x % 7 < 2 {
                *pixel = image::Rgba([20, 20, 20, 255]);
            }
        }
        assert!(decode(&stripes).is_empty());
    }
}
