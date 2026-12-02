//! Apple Vision on the device: accurate text recognition with language
//! correction, plus QR and barcode detection, in one pass over the image.

use std::path::Path;

use cidre::{cg, ns, vn};

use super::format::{Code, Recognized, TextLine};

/// Vision boxes are normalised with the origin at the bottom-left.
fn top_left(rect: cg::Rect) -> (f32, f32, f32, f32) {
    let (x, y) = (rect.origin.x as f32, rect.origin.y as f32);
    let (width, height) = (rect.size.width as f32, rect.size.height as f32);
    (x, 1. - (y + height), width, height)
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
    let path = path
        .to_str()
        .ok_or_else(|| "The image path is not valid Unicode".to_string())?;
    cidre::objc::ar_pool(|| {
        let url = ns::Url::with_fs_path_str(path, false);
        let handler = vn::ImageRequestHandler::with_url(&url, None);
        let text = text_request(language);
        let codes = vn::DetectBarcodesRequest::new();
        let text_request: &vn::Request = &text;
        let codes_request: &vn::Request = &codes;
        handler
            .perform(&ns::Array::from_slice(&[text_request, codes_request]))
            .map_err(|error| format!("Text recognition failed: {error}"))?;

        let mut found = Recognized::default();
        if let Some(results) = text.results() {
            for observation in results.iter() {
                let candidates = observation.top_candidates(1);
                let Ok(best) = candidates.get(0) else {
                    continue;
                };
                let (x, y, width, height) = top_left(observation.bounding_box());
                found
                    .lines
                    .push(TextLine::new(best.string().to_string(), x, y, width, height));
            }
        }
        if let Some(results) = codes.results() {
            for observation in results.iter() {
                let Some(payload) = barcode_payload(&observation) else {
                    continue;
                };
                let (x, y, width, height) = top_left(observation.bounding_box());
                found.codes.push(Code::new(payload, x, y, width, height));
            }
        }
        Ok(found)
    })
}

/// `payloadStringValue`, which the Vision bindings do not wrap.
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

/// The languages accurate recognition reads on this Mac, as Vision's codes
/// (`en-US`, `zh-Hans`, ...). Empty before macOS 12, where only automatic
/// recognition is offered.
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

/// A language code's name in Cap's interface language.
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
