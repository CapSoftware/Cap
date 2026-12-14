use std::{ffi::c_void, sync::OnceLock};

pub const FRAME_SIZE: usize = 480;
pub const DELAY_SAMPLES: usize = FRAME_SIZE * 2;

#[repr(align(64))]
struct AlignedModel([u8; include_bytes!("../vendor/weights.bin").len()]);

static MODEL: AlignedModel = AlignedModel(*include_bytes!("../vendor/weights.bin"));

unsafe extern "C" {
    fn rnnoise_get_size() -> i32;
    fn rnnoise_model_from_buffer(data: *const c_void, length: i32) -> *mut c_void;
    fn rnnoise_model_free(model: *mut c_void);
    fn rnnoise_create(model: *mut c_void) -> *mut c_void;
    fn rnnoise_destroy(state: *mut c_void);
    fn rnnoise_process_frame(state: *mut c_void, output: *mut f32, input: *const f32) -> f32;
}

static STATE_TEMPLATE: OnceLock<Box<[u128]>> = OnceLock::new();

fn state_template() -> &'static [u128] {
    STATE_TEMPLATE.get_or_init(|| {
        let size = usize::try_from(unsafe { rnnoise_get_size() })
            .expect("rnnoise state size must be non-negative");
        let model =
            unsafe { rnnoise_model_from_buffer(MODEL.0.as_ptr().cast(), MODEL.0.len() as i32) };
        assert!(!model.is_null(), "the bundled RNNoise model must load");
        let state = unsafe { rnnoise_create(model) };
        unsafe { rnnoise_model_free(model) };
        assert!(
            !state.is_null(),
            "the bundled RNNoise model must initialize"
        );
        let mut template =
            vec![0u128; size.div_ceil(std::mem::size_of::<u128>())].into_boxed_slice();
        // SAFETY: `state` points to `size` initialized bytes from `rnnoise_create` whose
        // model pointers reference the `'static` `MODEL` buffer, and `template` is at least `size` bytes.
        unsafe {
            std::ptr::copy_nonoverlapping(
                state.cast::<u8>(),
                template.as_mut_ptr().cast::<u8>(),
                size,
            );
            rnnoise_destroy(state);
        }
        template
    })
}

pub struct DenoiseState {
    state: Box<[u128]>,
}

// Each state owns its buffer; the only shared storage is the immutable, `'static` `MODEL` buffer.
unsafe impl Send for DenoiseState {}

impl Default for DenoiseState {
    fn default() -> Self {
        Self::new()
    }
}

impl DenoiseState {
    pub fn new() -> Self {
        Self {
            state: state_template().to_vec().into_boxed_slice(),
        }
    }

    pub fn process_frame(
        &mut self,
        output: &mut [f32; FRAME_SIZE],
        input: &[f32; FRAME_SIZE],
    ) -> f32 {
        unsafe {
            rnnoise_process_frame(
                self.state.as_mut_ptr().cast(),
                output.as_mut_ptr(),
                input.as_ptr(),
            )
        }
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
    fn cloned_template_matches_fresh_rnnoise_create_bit_for_bit() {
        let model =
            unsafe { rnnoise_model_from_buffer(MODEL.0.as_ptr().cast(), MODEL.0.len() as i32) };
        assert!(!model.is_null());
        let raw_state = unsafe { rnnoise_create(model) };
        unsafe { rnnoise_model_free(model) };
        assert!(!raw_state.is_null());

        let mut cached = DenoiseState::new();
        let mut out_cached = [0.0f32; FRAME_SIZE];
        let mut out_raw = [0.0f32; FRAME_SIZE];
        for frame in 0..20 {
            let input = std::array::from_fn(|sample| {
                let phase =
                    (frame * FRAME_SIZE + sample) as f32 * std::f32::consts::TAU * 180.0 / 48_000.0;
                phase.sin() * 8_000.0
            });
            let p_cached = cached.process_frame(&mut out_cached, &input);
            let p_raw =
                unsafe { rnnoise_process_frame(raw_state, out_raw.as_mut_ptr(), input.as_ptr()) };
            assert_eq!(p_cached.to_bits(), p_raw.to_bits());
            for (a, b) in out_cached.iter().zip(&out_raw) {
                assert_eq!(a.to_bits(), b.to_bits());
            }
        }
        unsafe { rnnoise_destroy(raw_state) };
    }
}
