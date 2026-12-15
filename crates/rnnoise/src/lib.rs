use std::{ffi::c_void, ptr::NonNull, sync::OnceLock};

pub const FRAME_SIZE: usize = 480;
pub const DELAY_SAMPLES: usize = FRAME_SIZE * 2;

#[repr(align(64))]
struct AlignedModel([u8; include_bytes!("../vendor/weights.bin").len()]);

static MODEL: AlignedModel = AlignedModel(*include_bytes!("../vendor/weights.bin"));

unsafe extern "C" {
    fn rnnoise_model_from_buffer(data: *const c_void, length: i32) -> *mut c_void;
    fn rnnoise_create(model: *mut c_void) -> *mut c_void;
    fn rnnoise_destroy(state: *mut c_void);
    fn rnnoise_process_frame(state: *mut c_void, output: *mut f32, input: *const f32) -> f32;
}

static SHARED_MODEL: OnceLock<usize> = OnceLock::new();

fn shared_model() -> NonNull<c_void> {
    let pointer = *SHARED_MODEL.get_or_init(|| {
        NonNull::new(unsafe {
            rnnoise_model_from_buffer(MODEL.0.as_ptr().cast(), MODEL.0.len() as i32)
        })
        .expect("the bundled RNNoise model must load")
        .as_ptr() as usize
    });
    NonNull::new(pointer as *mut c_void).expect("the shared RNNoise model pointer is non-null")
}

pub struct DenoiseState {
    state: NonNull<c_void>,
}

// Each state owns its C allocations; the shared model is parsed once and only read by states.
unsafe impl Send for DenoiseState {}

impl Default for DenoiseState {
    fn default() -> Self {
        Self::new()
    }
}

impl DenoiseState {
    pub fn new() -> Self {
        let model = shared_model();
        let state = NonNull::new(unsafe { rnnoise_create(model.as_ptr()) });
        match state {
            Some(state) => Self { state },
            None => panic!("the bundled RNNoise model must initialize"),
        }
    }

    pub fn process_frame(
        &mut self,
        output: &mut [f32; FRAME_SIZE],
        input: &[f32; FRAME_SIZE],
    ) -> f32 {
        unsafe { rnnoise_process_frame(self.state.as_ptr(), output.as_mut_ptr(), input.as_ptr()) }
    }
}

impl Drop for DenoiseState {
    fn drop(&mut self) {
        unsafe { rnnoise_destroy(self.state.as_ptr()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn buffered_model_cleanup_handles_nonzero_allocations() {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child.args([
            "--exact",
            "tests::bundled_model_is_aligned_and_handles_silence",
            "--nocapture",
        ]);
        #[cfg(target_os = "macos")]
        child
            .env("MallocNanoZone", "0")
            .env("MallocScribble", "1")
            .env("MallocPreScribble", "1");
        #[cfg(target_os = "linux")]
        child
            .env("MALLOC_PERTURB_", "165")
            .env("GLIBC_TUNABLES", "glibc.malloc.tcache_count=0");
        assert!(child.status().unwrap().success());
    }

    #[test]
    fn deterministic_voice_output_bits_stay_stable() {
        let period = 100usize;
        let patterns: Vec<[f32; FRAME_SIZE]> = (0..period)
            .map(|frame| {
                std::array::from_fn(|sample| {
                    let t = (frame * FRAME_SIZE + sample) as f64 / 48_000.0;
                    let pitch = 150.0 + 35.0 * (t * 2.1).sin();
                    let envelope = ((t * 2.3).sin() * 0.5 + 0.5).powi(2);
                    let voice = (t * std::f64::consts::TAU * pitch).sin() * 0.32
                        + (t * std::f64::consts::TAU * pitch * 2.0).sin() * 0.12
                        + (t * std::f64::consts::TAU * pitch * 3.0).sin() * 0.06;
                    ((voice * envelope * 0.7) as f32) * 24_000.0
                })
            })
            .collect();
        for channels in [1usize, 2] {
            let run = || {
                let mut states: Vec<DenoiseState> =
                    (0..channels).map(|_| DenoiseState::new()).collect();
                let mut out = [[0.0_f32; FRAME_SIZE]; 2];
                let mut acc = 0_u64;
                for frame in 0..500 {
                    let input = &patterns[frame % period];
                    for ch in 0..channels {
                        let probability = states[ch].process_frame(&mut out[ch], input);
                        acc = acc.wrapping_add(probability.to_bits() as u64);
                        for sample in out[ch] {
                            acc = acc.rotate_left(5).wrapping_add(sample.to_bits() as u64);
                        }
                    }
                }
                acc
            };
            let first = run();
            assert_ne!(first, 0, "channels={channels}");
            assert_eq!(first, run(), "channels={channels}");
        }
    }

    #[test]
    fn bundled_model_is_aligned_and_handles_silence() {
        assert_eq!(MODEL.0.as_ptr() as usize % 64, 0);
        let mut state = DenoiseState::new();
        let mut output = [0.0; FRAME_SIZE];
        for _ in 0..30 {
            let probability = state.process_frame(&mut output, &[0.0; FRAME_SIZE]);
            assert!(probability.is_finite());
            assert!(output.iter().all(|sample| *sample == 0.0));
        }
    }

    #[test]
    fn bundled_model_processes_non_silent_audio() {
        let mut state = DenoiseState::new();
        let mut output = [0.0; FRAME_SIZE];
        for frame in 0..30 {
            let input = std::array::from_fn(|sample| {
                let phase =
                    (frame * FRAME_SIZE + sample) as f32 * std::f32::consts::TAU * 220.0 / 48_000.0;
                phase.sin() * 10_000.0
            });
            let probability = state.process_frame(&mut output, &input);
            assert!(probability.is_finite());
            assert!(output.iter().all(|sample| sample.is_finite()));
        }
    }
}
