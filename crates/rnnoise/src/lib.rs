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

#[derive(Clone, Copy)]
struct Model(NonNull<c_void>);

// The parsed model is immutable after construction and shared by all states.
unsafe impl Send for Model {}
unsafe impl Sync for Model {}

static MODEL_HANDLE: OnceLock<Model> = OnceLock::new();

fn model() -> NonNull<c_void> {
    MODEL_HANDLE
        .get_or_init(|| {
            Model(
                NonNull::new(unsafe {
                    rnnoise_model_from_buffer(MODEL.0.as_ptr().cast(), MODEL.0.len() as i32)
                })
                .expect("the bundled RNNoise model must load"),
            )
        })
        .0
}

pub struct DenoiseState {
    state: NonNull<c_void>,
}

// Each state owns its C allocations; the only shared storage is the immutable, aligned model.
unsafe impl Send for DenoiseState {}

impl Default for DenoiseState {
    fn default() -> Self {
        Self::new()
    }
}

impl DenoiseState {
    pub fn new() -> Self {
        let state = NonNull::new(unsafe { rnnoise_create(model().as_ptr()) })
            .expect("the bundled RNNoise model must initialize");
        Self { state }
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
    fn digital_silence_after_audio_settles_to_zero() {
        let mut state = DenoiseState::new();
        let mut output = [0.0; FRAME_SIZE];
        let mut impulse = [0.0; FRAME_SIZE];
        impulse[FRAME_SIZE - 1] = 16_384.0;
        state.process_frame(&mut output, &impulse);
        for _ in 0..64 {
            state.process_frame(&mut output, &[0.0; FRAME_SIZE]);
        }
        assert!(output.iter().all(|sample| *sample == 0.0));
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

    #[test]
    fn silence_fast_path_preserves_state_and_resume() {
        unsafe extern "C" {
            fn rnnoise_get_size() -> i32;
        }
        let state_bytes = |state: &DenoiseState| -> Vec<u8> {
            let len = unsafe { rnnoise_get_size() } as usize;
            unsafe { std::slice::from_raw_parts(state.state.as_ptr().cast::<u8>(), len).to_vec() }
        };
        let tone_frame = |frame: usize| -> [f32; FRAME_SIZE] {
            std::array::from_fn(|sample| {
                let phase =
                    (frame * FRAME_SIZE + sample) as f32 * std::f32::consts::TAU * 220.0 / 48_000.0;
                phase.sin() * 10_000.0
            })
        };
        let zeros = [0.0_f32; FRAME_SIZE];
        let mut out = [0.0_f32; FRAME_SIZE];

        let mut fresh_short = DenoiseState::new();
        let mut fresh_long = DenoiseState::new();
        for _ in 0..6 {
            assert_eq!(fresh_short.process_frame(&mut out, &zeros).to_bits(), 0);
            assert!(out.iter().all(|s| s.to_bits() == 0));
            assert_eq!(fresh_long.process_frame(&mut out, &zeros).to_bits(), 0);
            assert!(out.iter().all(|s| s.to_bits() == 0));
        }
        let snapshot = state_bytes(&fresh_long);
        for _ in 0..200 {
            let vad = fresh_long.process_frame(&mut out, &zeros);
            assert_eq!(vad.to_bits(), 0);
            assert!(out.iter().all(|s| s.to_bits() == 0));
        }
        assert_eq!(state_bytes(&fresh_long), snapshot);

        let mut out_short = [0.0_f32; FRAME_SIZE];
        let mut out_long = [0.0_f32; FRAME_SIZE];
        for frame in 0..20 {
            let input = tone_frame(frame);
            let vs = fresh_short.process_frame(&mut out_short, &input);
            let vl = fresh_long.process_frame(&mut out_long, &input);
            assert_eq!(vs.to_bits(), vl.to_bits());
            assert_eq!(
                out_short.map(f32::to_bits),
                out_long.map(f32::to_bits),
                "fresh resume mismatch at frame {frame}"
            );
        }

        let mut after_short = DenoiseState::new();
        let mut after_long = DenoiseState::new();
        for frame in 0..20 {
            let input = tone_frame(frame);
            after_short.process_frame(&mut out, &input);
            after_long.process_frame(&mut out, &input);
        }
        for _ in 0..80 {
            after_short.process_frame(&mut out, &zeros);
            after_long.process_frame(&mut out, &zeros);
        }
        assert!(out.iter().all(|s| s.to_bits() == 0));
        let settled = state_bytes(&after_long);
        for _ in 0..300 {
            let vad = after_long.process_frame(&mut out, &zeros);
            assert_eq!(vad.to_bits(), 0);
            assert!(out.iter().all(|s| s.to_bits() == 0));
        }
        assert_eq!(state_bytes(&after_long), settled);
        for frame in 20..40 {
            let input = tone_frame(frame);
            let vs = after_short.process_frame(&mut out_short, &input);
            let vl = after_long.process_frame(&mut out_long, &input);
            assert_eq!(vs.to_bits(), vl.to_bits());
            assert_eq!(
                out_short.map(f32::to_bits),
                out_long.map(f32::to_bits),
                "post-audio resume mismatch at frame {frame}"
            );
        }

        for special in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut state = DenoiseState::new();
            for _ in 0..10 {
                state.process_frame(&mut out, &zeros);
            }
            let settled_special = state_bytes(&state);
            let mut bad = [0.0_f32; FRAME_SIZE];
            bad[0] = special;
            state.process_frame(&mut out, &bad);
            assert_ne!(state_bytes(&state), settled_special);
        }
    }
}
