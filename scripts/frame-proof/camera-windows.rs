impl Frame {
    pub fn synthetic_frame(pixel_format: PixelFormat) -> Self {
        let size = match pixel_format {
            PixelFormat::NV12 => 1920 * 1080 * 3 / 2,
            PixelFormat::RGB32 => 1920 * 1080 * 4,
            _ => panic!("unsupported fixture"),
        };
        let buffer = unsafe { MFCreateMemoryBuffer(size) }.unwrap();
        buffer.lock_for_write().unwrap().fill(43);
        unsafe { buffer.SetCurrentLength(size) }.unwrap();
        Self {
            pixel_format,
            width: 1920,
            height: 1080,
            is_bottom_up: false,
            timestamp: Duration::ZERO,
            perf_counter: 0,
            inner: FrameInner::MediaFoundation(buffer),
        }
    }
}
