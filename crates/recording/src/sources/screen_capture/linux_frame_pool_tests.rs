use super::{CAPTURE_FRAME_POOL_CAPACITY, CaptureFramePool};
use std::{hint::black_box, time::Instant};

fn capture_pooled_frame(
    pool: &mut CaptureFramePool,
    width: u32,
    height: u32,
    marker: u8,
) -> ffmpeg::frame::Video {
    let mut frame = pool.acquire(ffmpeg::format::Pixel::BGRZ, width, height);
    frame.data_mut(0).fill(marker);
    pool.share(frame)
}

#[test]
fn capture_frame_pool_reuses_free_frames_and_resets_on_shape_change() {
    let format = ffmpeg::format::Pixel::BGRZ;
    let mut pool = CaptureFramePool::new();
    let mut first = pool.acquire(format, 4, 2);
    let first_ptr = first.data(0).as_ptr();
    first.data_mut(0).fill(1);
    let first = pool.share(first);
    assert_eq!(first.data(0).as_ptr(), first_ptr);
    assert!(first.data(0).iter().all(|byte| *byte == 1));

    let mut second = pool.acquire(format, 4, 2);
    assert_ne!(second.data(0).as_ptr(), first_ptr);
    second.data_mut(0).fill(2);
    assert!(first.data(0).iter().all(|byte| *byte == 1));
    let second = pool.share(second);

    drop(first);
    let reused = pool.acquire(format, 4, 2);
    assert_eq!(reused.data(0).as_ptr(), first_ptr);
    assert!(second.data(0).iter().all(|byte| *byte == 2));
    let _reused = pool.share(reused);

    let resized = pool.acquire(format, 8, 2);
    assert_eq!((resized.width(), resized.height()), (8, 2));
    assert_ne!(resized.data(0).as_ptr(), first_ptr);
    let resized_ptr = resized.data(0).as_ptr();
    let _resized = pool.share(resized);

    let reformatted = pool.acquire(ffmpeg::format::Pixel::RGBZ, 8, 2);
    assert_eq!(reformatted.format(), ffmpeg::format::Pixel::RGBZ);
    assert_ne!(reformatted.data(0).as_ptr(), resized_ptr);
}

#[test]
fn capture_frame_pool_keeps_held_frames_when_capacity_is_busy() {
    let format = ffmpeg::format::Pixel::BGRZ;
    let mut pool = CaptureFramePool::new();
    let mut held = Vec::new();
    let mut pointers = Vec::new();

    for index in 0..CAPTURE_FRAME_POOL_CAPACITY {
        let marker = (index + 1) as u8;
        let mut frame = pool.acquire(format, 4, 2);
        let pointer = frame.data(0).as_ptr();
        frame.data_mut(0).fill(marker);
        let frame = pool.share(frame);
        assert_eq!(frame.data(0).as_ptr(), pointer);
        assert!(frame.data(0).iter().all(|byte| *byte == marker));
        pointers.push(pointer);
        held.push(frame);
    }

    let mut overflow = pool.acquire(format, 4, 2);
    let overflow_ptr = overflow.data(0).as_ptr();
    assert!(!pointers.contains(&overflow_ptr));
    overflow.data_mut(0).fill(9);
    let overflow = pool.share(overflow);
    assert_eq!(overflow.data(0).as_ptr(), overflow_ptr);
    assert!(overflow.data(0).iter().all(|byte| *byte == 9));
    assert!(pool.frames.lock().is_empty());

    for (index, frame) in held.iter().enumerate() {
        let marker = (index + 1) as u8;
        assert_eq!(frame.data(0).as_ptr(), pointers[index]);
        assert!(frame.data(0).iter().all(|byte| *byte == marker));
    }

    let dropped_ptr = pointers.remove(0);
    drop(held.remove(0));
    let reused = pool.acquire(format, 4, 2);
    assert_eq!(reused.data(0).as_ptr(), dropped_ptr);
    assert!(pool.frames.lock().is_empty());
    for (frame, pointer) in held.iter().zip(&pointers) {
        assert_eq!(frame.data(0).as_ptr(), *pointer);
    }
    drop(reused);
    drop(held);
    drop(overflow);
    assert_eq!(pool.frames.lock().len(), CAPTURE_FRAME_POOL_CAPACITY);
}

#[test]
fn pooled_frames_are_writable_in_place_and_recycled() {
    let mut pool = CaptureFramePool::new();
    let mut recycled = None;
    for _ in 0..12 {
        let mut frame = capture_pooled_frame(&mut pool, 63, 35, 0x5a);
        let pixels = frame.data(0).as_ptr();
        let buffer = unsafe { (*frame.as_ptr()).buf[0] };
        assert_eq!(
            unsafe { ffmpeg::ffi::av_frame_is_writable(frame.as_mut_ptr()) },
            1
        );
        assert_eq!(unsafe { ffmpeg::ffi::av_buffer_get_ref_count(buffer) }, 1);
        assert_eq!(
            unsafe { ffmpeg::ffi::av_frame_make_writable(frame.as_mut_ptr()) },
            0
        );
        assert_eq!(frame.data(0).as_ptr(), pixels);
        assert_eq!(unsafe { (*frame.as_ptr()).buf[0] }, buffer);
        if let Some(recycled) = recycled {
            assert_eq!(pixels, recycled);
        }
        for row in frame.data(0).chunks(frame.stride(0)).take(35) {
            assert!(row[..63 * 4].iter().all(|byte| *byte == 0x5a));
        }
        frame.data_mut(0).fill(0x33);
        recycled = Some(pixels);
        drop(frame);
    }
}

#[test]
fn frame_pool_recycles_only_after_the_last_reference_on_another_thread() {
    let mut pool = CaptureFramePool::new();
    let frame = capture_pooled_frame(&mut pool, 64, 48, 0x5a);
    let pixels = frame.data(0).as_ptr();
    let mut alias = ffmpeg::frame::Video::empty();
    assert_eq!(
        unsafe { ffmpeg::ffi::av_frame_ref(alias.as_mut_ptr(), frame.as_ptr()) },
        0
    );
    let held: Vec<_> = (1..CAPTURE_FRAME_POOL_CAPACITY)
        .map(|_| capture_pooled_frame(&mut pool, 64, 48, 0x5a))
        .collect();
    drop(frame);
    assert!(pool.frames.lock().is_empty());
    assert!(held.iter().all(|frame| frame.data(0).as_ptr() != pixels));
    std::thread::spawn(move || drop(alias)).join().unwrap();
    assert_eq!(pool.frames.lock().len(), 1);
    let recycled = capture_pooled_frame(&mut pool, 64, 48, 0x5a);
    assert_eq!(recycled.data(0).as_ptr(), pixels);
}

#[test]
fn frame_pool_keeps_copy_on_write_isolation_for_explicit_aliases() {
    let mut pool = CaptureFramePool::new();
    let frame = capture_pooled_frame(&mut pool, 64, 48, 0x5a);
    let pixels = frame.data(0).as_ptr();
    let mut alias = ffmpeg::frame::Video::empty();
    assert_eq!(
        unsafe { ffmpeg::ffi::av_frame_ref(alias.as_mut_ptr(), frame.as_ptr()) },
        0
    );
    assert_eq!(
        unsafe { ffmpeg::ffi::av_frame_is_writable(alias.as_mut_ptr()) },
        0
    );
    assert_eq!(
        unsafe { ffmpeg::ffi::av_frame_make_writable(alias.as_mut_ptr()) },
        0
    );
    assert_ne!(alias.data(0).as_ptr(), pixels);
    alias.data_mut(0).fill(0xff);
    assert!(frame.data(0).iter().all(|byte| *byte == 0x5a));
    assert_eq!(pool.frames.lock().len(), CAPTURE_FRAME_POOL_CAPACITY - 1);
    drop(frame);
    assert_eq!(pool.frames.lock().len(), CAPTURE_FRAME_POOL_CAPACITY);
    let recycled = capture_pooled_frame(&mut pool, 64, 48, 0x5a);
    assert_eq!(recycled.data(0).as_ptr(), pixels);
}

#[test]
fn frame_pool_retired_generations_and_shutdown_leave_live_frames_valid() {
    let format = ffmpeg::format::Pixel::BGRZ;
    let mut pool = CaptureFramePool::new();
    let mut frame = pool.acquire(format, 64, 48);
    frame.data_mut(0).fill(0x71);
    let frame = pool.share(frame);
    let retired = std::sync::Arc::downgrade(&pool.frames);
    let resized = pool.acquire(format, 32, 24);
    let resized = pool.share(resized);
    assert!(retired.upgrade().is_none());
    assert_eq!(pool.frames.lock().len(), CAPTURE_FRAME_POOL_CAPACITY - 1);
    assert!(frame.data(0).iter().all(|byte| *byte == 0x71));
    drop(frame);
    assert_eq!(pool.frames.lock().len(), CAPTURE_FRAME_POOL_CAPACITY - 1);
    drop(resized);

    let frame = pool.acquire(format, 32, 24);
    let mut frame = pool.share(frame);
    let current = std::sync::Arc::downgrade(&pool.frames);
    let current_pixels = frame.data(0).as_ptr();
    drop(pool);
    assert!(current.upgrade().is_none());
    assert_eq!(
        unsafe { ffmpeg::ffi::av_frame_make_writable(frame.as_mut_ptr()) },
        0
    );
    assert_eq!(frame.data(0).as_ptr(), current_pixels);
    frame.data_mut(0).fill(0x27);
    std::thread::spawn(move || drop(frame)).join().unwrap();
}

#[test]
fn frame_pool_preserves_packed_format_alignment_and_writability() {
    use ffmpeg::format::Pixel;

    let mut pool = CaptureFramePool::new();
    for format in [
        Pixel::RGBZ,
        Pixel::BGRZ,
        Pixel::ZRGB,
        Pixel::ZBGR,
        Pixel::RGBA,
        Pixel::BGRA,
        Pixel::ARGB,
        Pixel::ABGR,
        Pixel::RGB24,
        Pixel::BGR24,
    ] {
        let frame = pool.acquire(format, 63, 35);
        let pixels = frame.data(0).as_ptr();
        let stride = frame.stride(0);
        let mut frame = pool.share(frame);
        assert_eq!(
            (frame.format(), frame.width(), frame.height()),
            (format, 63, 35)
        );
        assert_eq!(frame.stride(0), stride);
        assert_eq!(stride % 32, 0);
        assert_eq!(
            unsafe { ffmpeg::ffi::av_frame_is_writable(frame.as_mut_ptr()) },
            1
        );
        assert_eq!(
            unsafe { ffmpeg::ffi::av_frame_make_writable(frame.as_mut_ptr()) },
            0
        );
        assert_eq!(frame.data(0).as_ptr(), pixels);
        drop(frame);
        assert_eq!(pool.frames.lock().len(), CAPTURE_FRAME_POOL_CAPACITY);
        let recycled = pool.acquire(format, 63, 35);
        assert_eq!(recycled.data(0).as_ptr(), pixels);
    }
}

fn report(label: &str, samples: &mut [f64]) {
    samples.sort_by(f64::total_cmp);
    println!(
        "{label}: median_ms={:.6} mean_ms={:.6} p95_ms={:.6}",
        samples[samples.len() / 2],
        samples.iter().sum::<f64>() / samples.len() as f64,
        samples[samples.len() * 95 / 100],
    );
}

#[test]
#[ignore = "timing benchmark; run with --ignored --nocapture --test-threads=1"]
fn capture_frame_pool_timing_benchmark() {
    const WARMUP: usize = 30;
    const SAMPLES: usize = 200;
    for (width, height) in [(1920, 1080), (3840, 2160)] {
        for camera in [false, true] {
            let mut pool = CaptureFramePool::new();
            let mut previous = None;
            let mut capture_times = Vec::with_capacity(SAMPLES);
            let mut writable_times = Vec::with_capacity(SAMPLES);
            let mut copies = 0;
            for index in 0..WARMUP + SAMPLES {
                let started = Instant::now();
                let mut frame = capture_pooled_frame(&mut pool, width, height, 0x5a);
                let capture_ms = started.elapsed().as_secs_f64() * 1000.0;
                if camera {
                    let pixels = frame.data(0).as_ptr();
                    let started = Instant::now();
                    assert_eq!(
                        unsafe { ffmpeg::ffi::av_frame_make_writable(frame.as_mut_ptr()) },
                        0
                    );
                    let writable_ms = started.elapsed().as_secs_f64() * 1000.0;
                    if index >= WARMUP {
                        writable_times.push(writable_ms);
                        copies += usize::from(pixels != frame.data(0).as_ptr());
                    }
                }
                black_box(frame.data(0));
                if index >= WARMUP {
                    capture_times.push(capture_ms);
                }
                previous = Some(frame);
                black_box(&previous);
            }
            black_box(previous);
            report(
                &format!("{width}x{height} camera={camera} capture"),
                &mut capture_times,
            );
            if camera {
                report(
                    &format!("{width}x{height} make_writable copies={copies}/{SAMPLES}"),
                    &mut writable_times,
                );
            }
        }
    }
}
