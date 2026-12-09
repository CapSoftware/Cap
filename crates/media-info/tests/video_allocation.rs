use cap_media_info::{Pixel, try_copy_packet, try_empty_video_frame, try_video_frame};

#[test]
fn failed_frame_allocations_return_errors_and_later_frames_recover() {
    let payload = [0xff, 0xd8, 0xff, 0xd9];
    // Keep the process-wide FFmpeg limit isolated in this integration test binary.
    unsafe { ffmpeg::ffi::av_max_alloc(1) };
    let header = try_empty_video_frame();
    let packet = try_copy_packet(&payload);
    unsafe { ffmpeg::ffi::av_max_alloc(1 << 20) };
    let camera = try_video_frame(Pixel::NV12, 1920, 1080);
    let screen = try_video_frame(Pixel::RGBA, 1920, 1080);
    unsafe { ffmpeg::ffi::av_max_alloc(i32::MAX as usize) };
    assert!(header.is_err());
    assert!(packet.is_err());
    assert!(try_copy_packet(&[]).is_err());
    assert_eq!(
        try_copy_packet(&payload).unwrap().data(),
        Some(payload.as_slice())
    );
    assert!(camera.is_err());
    assert!(screen.is_err());
    assert!(try_video_frame(Pixel::BGRA, 0, 1080).is_err());
    for (format, planes) in [(Pixel::NV12, 2), (Pixel::RGBA, 1), (Pixel::YUV420P, 3)] {
        let mut frame = try_video_frame(format, 1920, 1080).unwrap();
        assert_eq!(frame.planes(), planes);
        for plane in 0..planes {
            assert!(frame.stride(plane) > 0);
            frame.data_mut(plane)[0] = 1;
        }
    }
}
