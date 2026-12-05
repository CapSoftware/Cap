#![cfg(windows)]

use std::time::Duration;

unsafe extern "system" {
    fn GetModuleHandleA(name: *const u8) -> isize;
    fn GetProcAddress(module: isize, name: *const u8) -> isize;
    fn GetProcessHeap() -> isize;
    fn HeapLock(heap: isize) -> i32;
}

fn load_avfilter() {
    ffmpeg::init().unwrap();
    let version = unsafe { ffmpeg::ffi::avfilter_version() };
    std::hint::black_box(version);
}

fn av_heap_thread(stop: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut n = 0usize;
        while !stop.as_ref().is_some_and(|s| s.load(std::sync::atomic::Ordering::Relaxed)) {
            n = n.wrapping_add(1);
            unsafe {
                let p = ffmpeg::ffi::av_malloc(64 + n % 8192);
                std::hint::black_box(p);
                ffmpeg::ffi::av_free(p);
            }
        }
    })
}

fn msvcrt_heap() -> isize {
    unsafe {
        let module = GetModuleHandleA(c"msvcrt.dll".as_ptr().cast());
        assert_ne!(module, 0);
        let get = GetProcAddress(module, c"_get_heap_handle".as_ptr().cast());
        assert_ne!(get, 0);
        let get: extern "C" fn() -> isize = std::mem::transmute(get);
        get()
    }
}

fn hold_lock_forever(heap: isize) {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        unsafe { HeapLock(heap) };
        tx.send(()).unwrap();
        loop {
            std::thread::park();
        }
    });
    rx.recv().unwrap();
}

#[test]
fn exit_plain() {
    load_avfilter();
}

#[test]
fn exit_av_heap() {
    load_avfilter();
    for _ in 0..8 {
        av_heap_thread(None);
    }
    std::thread::sleep(Duration::from_millis(30));
}

#[test]
fn exit_av_heap_joined() {
    load_avfilter();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let threads: Vec<_> = (0..8).map(|_| av_heap_thread(Some(stop.clone()))).collect();
    std::thread::sleep(Duration::from_millis(30));
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    for t in threads {
        t.join().unwrap();
    }
}

#[test]
fn exit_msvcrt_heap_locked() {
    load_avfilter();
    hold_lock_forever(msvcrt_heap());
}

#[test]
fn exit_process_heap_locked() {
    load_avfilter();
    let heap = unsafe { GetProcessHeap() };
    println!("process heap {heap:#x}, msvcrt heap {:#x}", msvcrt_heap());
    hold_lock_forever(heap);
}

#[test]
fn crash_in_test() {
    load_avfilter();
    unsafe { std::ptr::null_mut::<u8>().write_volatile(1) };
}
