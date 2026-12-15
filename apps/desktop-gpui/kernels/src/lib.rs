pub mod codec;
pub mod frame;
pub mod image_meta;
pub mod jpeg;
pub mod mask_cache;
pub mod png;
pub mod screenshot;
pub mod scroll;
pub mod texture;
pub mod thumbnail;
pub mod waveform;
pub mod webp;

const PARALLEL_WORK_THRESHOLD: usize = 2_000_000;
const MAX_PARALLEL_THREADS: usize = 4;

pub(crate) fn parallel_threads(work: usize) -> usize {
    if work < PARALLEL_WORK_THRESHOLD {
        return 1;
    }
    std::thread::available_parallelism()
        .map(|threads| threads.get())
        .unwrap_or(1)
        .min(MAX_PARALLEL_THREADS)
}
