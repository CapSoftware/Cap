use super::{
    StreamOutcome, StreamingTranscript, Transcript, UNSUPPORTED_TIMING_LANGUAGE, Word, prompt,
};
use std::{
    ffi::{CStr, CString, c_char, c_void},
    path::Path,
    ptr::{self, NonNull},
    sync::OnceLock,
};

unsafe extern "C" {
    fn cap_nano_supported() -> bool;
    fn cap_nano_load(path: *const c_char, failure: *mut *mut c_char) -> *mut c_void;
    fn cap_nano_transcribe(
        handle: *mut c_void,
        samples: *const f32,
        count: usize,
        language: *const c_char,
        failure: *mut *mut c_char,
    ) -> *mut c_char;
    fn cap_nano_stream_transcribe(
        handle: *mut c_void,
        key: u64,
        samples: *const f32,
        count: usize,
        language: *const c_char,
        failure: *mut *mut c_char,
    ) -> *mut c_char;
    fn cap_nano_stream_reset(handle: *mut c_void);
    fn cap_nano_release(handle: *mut c_void);
    fn cap_nano_free(text: *mut c_char);
}

pub fn is_supported() -> bool {
    static SUPPORTED: OnceLock<bool> = OnceLock::new();
    *SUPPORTED.get_or_init(|| unsafe { cap_nano_supported() })
}

pub struct Model(NonNull<c_void>);

// The Swift engine owns a Metal queue with no thread affinity. It reuses its
// buffers between calls, so the handle can move between threads but never be shared.
unsafe impl Send for Model {}

impl Drop for Model {
    fn drop(&mut self) {
        unsafe { cap_nano_release(self.0.as_ptr()) }
    }
}

unsafe fn take_error(error: *mut c_char) -> String {
    if error.is_null() {
        return "The Nano Metal engine could not allocate memory".into();
    }
    let message = unsafe { CStr::from_ptr(error) }
        .to_string_lossy()
        .into_owned();
    unsafe { cap_nano_free(error) };
    message
}

impl Model {
    pub fn load(directory: &Path) -> Result<Self, String> {
        if !is_supported() {
            return Err("Cohere Nano requires Metal 4 on macOS 26 or later".into());
        }
        let path = directory.to_str().ok_or("Invalid Nano model path")?;
        let path = CString::new(path).map_err(|e| e.to_string())?;
        let mut error = ptr::null_mut();
        let handle = unsafe { cap_nano_load(path.as_ptr(), &mut error) };
        NonNull::new(handle)
            .map(Self)
            .ok_or_else(|| unsafe { take_error(error) })
    }

    pub fn transcribe(
        &mut self,
        samples: &[f32],
        language: Option<&str>,
    ) -> Result<Transcript, String> {
        let language = prompt(language.unwrap_or("auto")).ok_or(UNSUPPORTED_TIMING_LANGUAGE)?;
        if samples.is_empty() {
            return Ok(Transcript::default());
        }
        if !samples.iter().all(|sample| sample.is_finite()) {
            return Err("Nano received non-finite audio samples".into());
        }
        let language = CString::new(language).map_err(|e| e.to_string())?;
        let mut error = ptr::null_mut();
        let output = unsafe {
            cap_nano_transcribe(
                self.0.as_ptr(),
                samples.as_ptr(),
                samples.len(),
                language.as_ptr(),
                &mut error,
            )
        };
        if output.is_null() {
            return Err(unsafe { take_error(error) });
        }
        let bytes = unsafe { CStr::from_ptr(output) }.to_bytes();
        let result = serde_json::from_slice::<Transcript>(bytes);
        unsafe { cap_nano_free(output) };
        let result = result.map_err(|e| e.to_string())?;
        validate(&result.words, samples.len())?;
        Ok(result)
    }

    pub fn transcribe_streaming(
        &mut self,
        key: u64,
        samples: &[f32],
        language: Option<&str>,
    ) -> Result<StreamOutcome, String> {
        const FALLBACK: &str = "__cap_nano_stream_fallback__";
        let language = prompt(language.unwrap_or("auto")).ok_or(UNSUPPORTED_TIMING_LANGUAGE)?;
        if samples.is_empty() {
            return Ok(StreamOutcome::Transcript(StreamingTranscript::default()));
        }
        if !samples.iter().all(|sample| sample.is_finite()) {
            return Err("Nano received non-finite audio samples".into());
        }
        let language = CString::new(language).map_err(|e| e.to_string())?;
        let mut error = ptr::null_mut();
        let output = unsafe {
            cap_nano_stream_transcribe(
                self.0.as_ptr(),
                key,
                samples.as_ptr(),
                samples.len(),
                language.as_ptr(),
                &mut error,
            )
        };
        if output.is_null() {
            let message = unsafe { take_error(error) };
            if message == FALLBACK {
                return Ok(StreamOutcome::Fallback);
            }
            return Err(message);
        }
        let bytes = unsafe { CStr::from_ptr(output) }.to_bytes();
        let result = serde_json::from_slice::<StreamingTranscript>(bytes);
        unsafe { cap_nano_free(output) };
        let result = result.map_err(|e| e.to_string())?;
        validate(&result.words, samples.len())?;
        Ok(StreamOutcome::Transcript(result))
    }

    pub fn reset_stream(&mut self) {
        unsafe { cap_nano_stream_reset(self.0.as_ptr()) }
    }
}

fn validate(words: &[Word], samples: usize) -> Result<(), String> {
    let duration = samples as f32 / 16_000.0;
    let mut previous_end = 0.0;
    for word in words {
        if word.text.trim().is_empty()
            || !word.start.is_finite()
            || !word.end.is_finite()
            || word.start < previous_end
            || word.end <= word.start
            || word.end > duration + 0.001
        {
            return Err("Nano returned invalid word timestamps".into());
        }
        previous_end = word.end;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_missing_backwards_and_out_of_range_times() {
        let word = |start, end| Word {
            text: "test".into(),
            start,
            end,
        };
        assert!(validate(&[word(0., 0.5), word(0.5, 1.)], 16_000).is_ok());
        assert!(validate(&[word(0., 0.)], 16_000).is_err());
        assert!(validate(&[word(0., 0.6), word(0.5, 1.)], 16_000).is_err());
        assert!(validate(&[word(0., 1.1)], 16_000).is_err());
        assert!(validate(&[word(f32::NAN, 0.5)], 16_000).is_err());
    }
}
