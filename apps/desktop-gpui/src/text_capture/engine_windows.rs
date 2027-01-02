use std::path::Path;

use windows::{
    Globalization::Language,
    Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap},
    Media::Ocr::OcrEngine,
    Storage::Streams::DataWriter,
    core::HSTRING,
};

use super::format::{Recognized, TextLine};

pub fn recognize_file(path: &Path, language: Option<&str>) -> Result<Recognized, String> {
    let image = image::open(path)
        .map_err(|error| format!("Could not read the image: {error}"))?
        .into_rgba8();
    recognize(image, language)
}

fn engine(language: Option<&str>) -> windows::core::Result<OcrEngine> {
    if let Some(tag) = language
        && let Ok(language) = Language::CreateLanguage(&HSTRING::from(tag))
        && OcrEngine::IsLanguageSupported(&language).unwrap_or(false)
    {
        return OcrEngine::TryCreateFromLanguage(&language);
    }
    OcrEngine::TryCreateFromUserProfileLanguages()
}

/// Text from Windows.Media.Ocr and codes from the shared QR decoder (the OCR
/// engine has no barcode reader), read side by side so the code scan adds no
/// time to a capture. A code still copies when no OCR language is installed.
pub fn recognize(image: image::RgbaImage, language: Option<&str>) -> Result<Recognized, String> {
    let (text, codes) = std::thread::scope(|scope| {
        let codes = scope.spawn(|| {
            let started = std::time::Instant::now();
            let codes = super::qr::decode(&image);
            tracing::info!(
                qr_ms = started.elapsed().as_millis() as u64,
                codes = codes.len(),
                "text capture code scan done"
            );
            codes
        });
        let text = recognize_text(&image, language);
        (text, codes.join().unwrap_or_default())
    });
    let mut found = match text {
        Ok(found) => found,
        Err(error) if !codes.is_empty() => {
            tracing::warn!(%error, "text recognition failed; copying the code");
            Recognized::default()
        }
        Err(error) => return Err(error),
    };
    found.codes = codes;
    Ok(found)
}

fn recognize_text(image: &image::RgbaImage, language: Option<&str>) -> Result<Recognized, String> {
    let engine = engine(language)
        .map_err(|error| format!("No text recognition language is installed: {error}"))?;

    let max = OcrEngine::MaxImageDimension().unwrap_or(4096).max(1);
    let (width, height, bgra) = if image.width() > max || image.height() > max {
        let scale = f64::from(max) / f64::from(image.width().max(image.height()));
        let resized = image::imageops::resize(
            image,
            ((f64::from(image.width()) * scale) as u32).max(1),
            ((f64::from(image.height()) * scale) as u32).max(1),
            image::imageops::FilterType::Triangle,
        );
        let (width, height) = resized.dimensions();
        let mut bgra = resized.into_raw();
        cap_gpui_kernels::frame::swap_red_blue(&mut bgra);
        (width, height, bgra)
    } else {
        let (width, height) = image.dimensions();
        let bgra = cap_gpui_kernels::frame::unpad_rgba_to_bgra(
            image.as_raw(),
            width as usize,
            width as usize * 4,
            height as usize,
        )
        .ok_or_else(|| "Invalid text capture dimensions".to_string())?;
        (width, height, bgra)
    };

    let read = || -> windows::core::Result<Recognized> {
        let writer = DataWriter::new()?;
        writer.WriteBytes(&bgra)?;
        let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
            &writer.DetachBuffer()?,
            BitmapPixelFormat::Bgra8,
            width as i32,
            height as i32,
            BitmapAlphaMode::Premultiplied,
        )?;
        let result = engine.RecognizeAsync(&bitmap)?.get()?;
        let mut found = Recognized::default();
        for line in result.Lines()? {
            let text = line.Text()?.to_string_lossy();
            let mut bounds: Option<(f32, f32, f32, f32)> = None;
            for word in line.Words()? {
                let rect = word.BoundingRect()?;
                let (left, top) = (rect.X, rect.Y);
                let (right, bottom) = (rect.X + rect.Width, rect.Y + rect.Height);
                bounds = Some(match bounds {
                    Some((l, t, r, b)) => (l.min(left), t.min(top), r.max(right), b.max(bottom)),
                    None => (left, top, right, bottom),
                });
            }
            let (left, top, right, bottom) = bounds.unwrap_or_default();
            found
                .lines
                .push(TextLine::new(text, left, top, right - left, bottom - top));
        }
        Ok(found)
    };
    read().map_err(|error| format!("Text recognition failed: {error}"))
}

pub fn supported_languages() -> Vec<String> {
    OcrEngine::AvailableRecognizerLanguages()
        .map(|languages| {
            languages
                .into_iter()
                .filter_map(|language| language.LanguageTag().ok())
                .map(|tag| tag.to_string_lossy())
                .collect()
        })
        .unwrap_or_default()
}

pub fn language_name(code: &str, _ui_locale: &str) -> Option<String> {
    Language::CreateLanguage(&HSTRING::from(code))
        .and_then(|language| language.DisplayName())
        .map(|name| name.to_string_lossy())
        .ok()
}
