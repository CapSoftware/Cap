use std::path::Path;

use cidre::{cg, ns, vn};

use super::format::{Code, Recognized, TextLine};

/// Vision boxes are normalised with the origin at the bottom-left; lines are
/// laid out in image pixels from the top-left.
fn to_pixels(rect: cg::Rect, (image_width, image_height): (u32, u32)) -> (f32, f32, f32, f32) {
    let (w, h) = (image_width as f32, image_height as f32);
    let (x, y) = (rect.origin.x as f32, rect.origin.y as f32);
    let (width, height) = (rect.size.width as f32, rect.size.height as f32);
    (x * w, (1. - (y + height)) * h, width * w, height * h)
}

fn text_request(language: Option<&str>) -> cidre::arc::R<vn::RecognizeTextRequest> {
    let mut request = vn::RecognizeTextRequest::new();
    request.set_recognition_level(vn::RequestTextRecognitionLevel::Accurate);
    request.set_uses_lang_correction(true);
    match language {
        Some(code) => {
            let code = ns::String::with_str(code);
            let code: &ns::String = &code;
            request.set_recognition_langs(&ns::Array::from_slice(&[code]));
        }
        None => {
            if objc2::available!(macos = 13.0) {
                set_automatically_detects_language(&request);
            }
        }
    }
    request
}

/// `automaticallyDetectsLanguage = YES` (macOS 13). The Vision bindings only
/// expose it behind a newer SDK feature than this app builds with.
fn set_automatically_detects_language(request: &vn::RecognizeTextRequest) {
    use objc2::msg_send;
    use objc2::runtime::{AnyObject, Bool};

    let id: &ns::Id = request.as_ref();
    let object = id as *const ns::Id as *const AnyObject;
    unsafe {
        let _: () = msg_send![&*object, setAutomaticallyDetectsLanguage: Bool::YES];
    }
}

pub fn recognize_file(path: &Path, language: Option<&str>) -> Result<Recognized, String> {
    recognize(path, Some(language))
}

/// Only the codes: the barcode detector compiles in about a second, where the
/// text recogniser takes 25 s.
pub fn recognize_codes(path: &Path) -> Result<Recognized, String> {
    recognize(path, None)
}

/// `text`: read text too, in this language (`Some(None)` detects it).
fn recognize(path: &Path, text: Option<Option<&str>>) -> Result<Recognized, String> {
    let size = image::image_dimensions(path)
        .map_err(|error| format!("Could not read the image: {error}"))?;
    let path = path
        .to_str()
        .ok_or_else(|| "The image path is not valid Unicode".to_string())?;
    cidre::objc::ar_pool(|| {
        let url = ns::Url::with_fs_path_str(path, false);
        let handler = vn::ImageRequestHandler::with_url(&url, None);
        let text = text.map(text_request);
        let codes = vn::DetectBarcodesRequest::new();
        let codes_request: &vn::Request = &codes;
        let mut requests = vec![codes_request];
        if let Some(text) = &text {
            let text: &vn::Request = text;
            requests.insert(0, text);
        }
        let started = std::time::Instant::now();
        handler
            .perform(&ns::Array::from_slice(&requests))
            .map_err(|error| format!("Text recognition failed: {error}"))?;
        tracing::info!(
            perform_ms = started.elapsed().as_millis() as u64,
            "text capture vision requests done"
        );

        let mut found = Recognized::default();
        if let Some(results) = text.as_ref().and_then(|text| text.results()) {
            for observation in results.iter() {
                let candidates = observation.top_candidates(1);
                let Ok(best) = candidates.get(0) else {
                    continue;
                };
                let (x, y, width, height) = to_pixels(observation.bounding_box(), size);
                found
                    .lines
                    .push(TextLine::new(best.string().to_string(), x, y, width, height));
            }
        }
        if let Some(results) = codes.results() {
            for observation in results.iter() {
                if let Some(payload) = barcode_payload(observation) {
                    found.codes.push(Code::new(payload));
                }
            }
        }
        Ok(found)
    })
}

fn barcode_payload(observation: &vn::BarcodeObservation) -> Option<String> {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    use objc2_foundation::NSString;

    let id: &ns::Id = observation.as_ref();
    let object = id as *const ns::Id as *const AnyObject;
    unsafe {
        let payload: *mut AnyObject = msg_send![&*object, payloadStringValue];
        if payload.is_null() {
            return None;
        }
        let payload = &*(payload as *const NSString);
        Some(payload.to_string())
    }
}

pub fn supported_languages() -> Vec<String> {
    if !objc2::available!(macos = 12.0) {
        return Vec::new();
    }
    cidre::objc::ar_pool(|| {
        let mut request = vn::RecognizeTextRequest::new();
        request.set_recognition_level(vn::RequestTextRecognitionLevel::Accurate);
        match request.supported_recognition_langs() {
            Ok(languages) => languages.iter().map(|code| code.to_string()).collect(),
            Err(error) => {
                tracing::warn!(%error, "could not list the text recognition languages");
                Vec::new()
            }
        }
    })
}

pub fn compare_names(a: &str, b: &str) -> std::cmp::Ordering {
    use objc2::msg_send;
    use objc2_foundation::NSString;

    objc2::rc::autoreleasepool(|_| {
        let a = NSString::from_str(a);
        let b = NSString::from_str(b);
        // SAFETY: both are live NSStrings and the method returns an NSComparisonResult.
        let result: isize = unsafe { msg_send![&*a, localizedStandardCompare: &*b] };
        result.cmp(&0)
    })
}

pub fn language_name(code: &str, ui_locale: &str) -> Option<String> {
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    use objc2_foundation::NSString;

    objc2::rc::autoreleasepool(|_| unsafe {
        let identifier = NSString::from_str(ui_locale);
        let locale: *mut AnyObject =
            msg_send![class!(NSLocale), localeWithLocaleIdentifier: &*identifier];
        if locale.is_null() {
            return None;
        }
        let code = NSString::from_str(code);
        let name: *mut AnyObject = msg_send![locale, localizedStringForLocaleIdentifier: &*code];
        let name: Option<Retained<NSString>> = Retained::retain(name as *mut NSString);
        name.map(|name| name.to_string())
    })
}
