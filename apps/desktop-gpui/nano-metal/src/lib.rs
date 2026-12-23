pub const UNSUPPORTED_TIMING_LANGUAGE: &str = "Unsupported timing language";

#[derive(Debug, PartialEq)]
#[cfg_attr(
    all(target_os = "macos", target_arch = "aarch64"),
    derive(serde::Deserialize)
)]
pub struct Word {
    pub text: String,
    pub start: f32,
    pub end: f32,
}

#[derive(Debug, Default, PartialEq)]
#[cfg_attr(
    all(target_os = "macos", target_arch = "aarch64"),
    derive(serde::Deserialize),
    serde(rename_all = "camelCase")
)]
pub struct Transcript {
    pub words: Vec<Word>,
    pub weak_alignment: bool,
}

fn prompt(language: &str) -> Option<&'static str> {
    let primary = language.trim().split(['-', '_']).next()?;
    [
        "auto", "ar", "de", "el", "en", "es", "fr", "it", "ko", "nl", "pl", "pt", "vi",
    ]
    .into_iter()
    .find(|code| primary.eq_ignore_ascii_case(code))
}

pub fn supports_language(language: &str) -> bool {
    prompt(language).is_some()
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod native;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub use native::{Model, is_supported};

#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
mod unsupported {
    use super::Transcript;
    use std::path::Path;

    pub enum Model {}

    pub fn is_supported() -> bool {
        false
    }

    impl Model {
        pub fn load(_directory: &Path) -> Result<Self, String> {
            Err("Cohere Nano requires Apple silicon and macOS 26 or later".into())
        }

        pub fn transcribe(
            &mut self,
            _samples: &[f32],
            _language: Option<&str>,
        ) -> Result<Transcript, String> {
            match *self {}
        }
    }
}
#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
pub use unsupported::{Model, is_supported};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_only_languages_with_word_timestamps() {
        assert_eq!(prompt("auto"), Some("auto"));
        assert_eq!(prompt("en-US"), Some("en"));
        assert_eq!(prompt("KO_kr"), Some("ko"));
        for unsupported in ["zh-Hant", "ja", "fi", "english", ""] {
            assert!(!supports_language(unsupported));
        }
    }

    #[test]
    fn unavailable_model_returns_an_error() {
        assert!(Model::load(&std::env::temp_dir().join("cap-nano-nonexistent-model")).is_err());
    }
}
