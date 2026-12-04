//! Probe only: the copy path's output against today's on the quality corpus.
use super::*;

fn chunks(png: &[u8]) -> Vec<String> {
    let mut names = Vec::new();
    let mut at = 8;
    while at + 8 <= png.len() {
        let len = u32::from_be_bytes([png[at], png[at + 1], png[at + 2], png[at + 3]]) as usize;
        names.push(String::from_utf8_lossy(&png[at + 4..at + 8]).into_owned());
        at += 12 + len;
    }
    names
}

const PROFILE: [&str; 5] = ["iCCP", "sRGB", "gAMA", "cHRM", "cICP"];

#[test]
#[ignore]
fn corpus_copy_identity() {
    let dir = std::env::var("CAP_CORPUS").expect("CAP_CORPUS");
    let tmp = tempfile::tempdir().unwrap();
    let settings = OutputSettings::default();
    let mut checked = 0;
    let mut paths: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("png"))
        .collect();
    paths.sort();
    for path in paths {
        let name = path.file_stem().unwrap().to_string_lossy().into_owned();
        let source = image::open(&path).unwrap();
        // The capture as Cap writes it: RGB unless the image has an alpha channel.
        let (data, color) = if source.color().has_alpha() {
            (source.to_rgba8().into_raw(), image::ExtendedColorType::Rgba8)
        } else {
            (source.to_rgb8().into_raw(), image::ExtendedColorType::Rgb8)
        };
        let (width, height) = (source.width(), source.height());
        let capture = tmp.path().join(format!("{name}.png"));
        let compression = if u64::from(width) * u64::from(height) > 8_000_000 {
            image::codecs::png::CompressionType::Fast
        } else {
            image::codecs::png::CompressionType::Default
        };
        cap_gpui_kernels::codec::write_png_file(
            std::fs::File::create(&capture).unwrap(),
            &data,
            width,
            height,
            color,
            compression,
            image::codecs::png::FilterType::Adaptive,
        )
        .unwrap();
        let original = std::fs::read(&capture).unwrap();
        let pixels = image::load_from_memory(&original).unwrap().to_rgba8();

        // Today: the file from encode_file, the image flavour an RGBA PNG.
        let today_file = encode_file(&pixels, &settings).unwrap();
        let today_image =
            crate::screenshot_export::encode_rgba_png(pixels.as_raw(), width, height).unwrap();

        // Now: the capture's bytes when it is 8-bit RGB, else the file's PNG reused.
        let fast = encode::is_rgb8_png(&original);
        let (new_file, new_image) = if fast {
            (original.clone(), original.clone())
        } else {
            let file = encode_file(&pixels, &settings).unwrap();
            (file.clone(), file)
        };

        assert_eq!(new_file, today_file, "{name}: the file must be byte for byte today's");
        let today_pixels = image::load_from_memory(&today_image).unwrap().to_rgba8();
        let new_pixels = image::load_from_memory(&new_image).unwrap().to_rgba8();
        assert!(new_pixels == today_pixels, "{name}: the clipboard image must keep its pixels");
        let clipboard_rgb = encode::clipboard_png(&pixels).unwrap();
        assert!(
            image::load_from_memory(&clipboard_rgb).unwrap().to_rgba8() == today_pixels,
            "{name}: clipboard_png must keep the pixels"
        );
        for (label, png) in [("file", &new_file), ("image", &new_image), ("today image", &today_image)] {
            let found: Vec<_> = chunks(png).into_iter().filter(|c| PROFILE.contains(&c.as_str())).collect();
            assert!(found.is_empty(), "{name}: {label} carries {found:?}");
        }
        println!(
            "IDENTITY {name} {width}x{height} fast={fast} file_bytes={} (today {}) image_bytes={} (today {}) file_identical={} image_pixels_identical=true profile_chunks=none",
            new_file.len(),
            today_file.len(),
            new_image.len(),
            today_image.len(),
            new_file == today_file
        );
        checked += 1;
    }
    assert!(checked >= 8, "only {checked} corpus images");
    println!("IDENTITY checked {checked}");
}
