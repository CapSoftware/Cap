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

#[derive(Debug, Default, Clone, PartialEq)]
#[cfg_attr(
    all(target_os = "macos", target_arch = "aarch64"),
    derive(serde::Deserialize),
    serde(rename_all = "camelCase")
)]
pub struct StreamMetrics {
    pub mode: String,
    pub audio_samples: usize,
    pub window_samples: usize,
    pub trim_samples: usize,
    pub total_frames: usize,
    pub encoded_frames: usize,
    pub reused_frames: usize,
    pub decoded_tokens: usize,
    pub reused_tokens: usize,
    pub wall_ms: f64,
    pub encoder_gpu_ms: f64,
    pub decoder_gpu_ms: f64,
    pub align_ms: f64,
}

#[derive(Debug, Default, PartialEq)]
#[cfg_attr(
    all(target_os = "macos", target_arch = "aarch64"),
    derive(serde::Deserialize),
    serde(rename_all = "camelCase")
)]
pub struct StreamingTranscript {
    pub words: Vec<Word>,
    pub weak_alignment: bool,
    #[cfg_attr(all(target_os = "macos", target_arch = "aarch64"), serde(default))]
    pub metrics: StreamMetrics,
}

#[derive(Debug, PartialEq)]
pub enum StreamOutcome {
    Transcript(StreamingTranscript),
    Fallback,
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

        pub fn transcribe_streaming(
            &mut self,
            _key: u64,
            _samples: &[f32],
            _language: Option<&str>,
        ) -> Result<super::StreamOutcome, String> {
            match *self {}
        }

        pub fn reset_stream(&mut self) {}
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

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[test]
    fn parses_streaming_response_metrics() {
        let json = r#"{"words":[{"text":"hello","start":0.1,"end":0.3}],"weakAlignment":false,"metrics":{"mode":"warm","audioSamples":32000,"windowSamples":32000,"trimSamples":0,"totalFrames":25,"encodedFrames":20,"reusedFrames":5,"decodedTokens":4,"reusedTokens":2,"wallMs":12.5,"encoderGpuMs":8.0,"decoderGpuMs":2.0,"alignMs":0.1}}"#;
        let response: StreamingTranscript = serde_json::from_str(json).unwrap();
        assert_eq!(
            response.words,
            vec![Word {
                text: "hello".into(),
                start: 0.1,
                end: 0.3
            }]
        );
        assert_eq!(response.metrics.mode, "warm");
        assert_eq!(response.metrics.encoded_frames, 20);
        assert_eq!(response.metrics.reused_frames, 5);
        assert_eq!(response.metrics.decoded_tokens, 4);
        assert!(!response.weak_alignment);
    }
}
