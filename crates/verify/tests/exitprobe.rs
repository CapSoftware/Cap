use std::time::Duration;

fn load_avfilter() {
    ffmpeg::init().unwrap();
    let version = unsafe { ffmpeg::ffi::avfilter_version() };
    std::hint::black_box(version);
}

fn rust_heap_thread() {
    std::thread::spawn(|| {
        let mut n = 0usize;
        loop {
            n = n.wrapping_add(1);
            let v: Vec<u8> = Vec::with_capacity(64 + n % 8192);
            std::hint::black_box(v);
        }
    });
}

fn av_heap_thread() {
    std::thread::spawn(|| {
        let mut n = 0usize;
        loop {
            n = n.wrapping_add(1);
            unsafe {
                let p = ffmpeg::ffi::av_malloc(64 + n % 8192);
                std::hint::black_box(p);
                ffmpeg::ffi::av_free(p);
            }
        }
    });
}

#[test]
fn exit_plain() {
    load_avfilter();
}

#[test]
fn exit_rust_heap() {
    load_avfilter();
    for _ in 0..4 {
        rust_heap_thread();
    }
    std::thread::sleep(Duration::from_millis(50));
}

#[test]
fn exit_av_heap() {
    load_avfilter();
    for _ in 0..4 {
        av_heap_thread();
    }
    std::thread::sleep(Duration::from_millis(50));
}
