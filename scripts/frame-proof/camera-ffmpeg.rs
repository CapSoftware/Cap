#[test]
fn camera_allocation_recovery() {
    let mut panics = 0;
    let mut errors = 0;
    for format in [PixelFormat::NV12, PixelFormat::RGB32] {
        let frame = CapturedFrame::synthetic_frame(format);
        let first = frame.as_ffmpeg().unwrap();
        assert_eq!(first.data(0)[0], 43);
        unsafe { ffmpeg::ffi::av_max_alloc(1 << 20) };
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| frame.as_ffmpeg()));
        unsafe { ffmpeg::ffi::av_max_alloc(i32::MAX as usize) };
        match result {
            Err(_) => panics += 1,
            Ok(Err(e)) => {
                errors += 1;
                println!("allocation returned {e:?}");
            }
            Ok(Ok(_)) => panic!("allocation succeeded unexpectedly"),
        }
        let recovered = frame.as_ffmpeg().unwrap();
        assert_eq!(recovered.data(0)[0], 43);
        assert_eq!(first.planes(), recovered.planes());
        println!(
            "format={format:?} recovered=true planes={}",
            recovered.planes()
        );
    }
    println!("panics={panics} errors={errors}");
    assert_eq!((panics, errors), (0, 2));
}
