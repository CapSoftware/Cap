impl CapturedFrame {
    pub fn synthetic_frame(format: cap_camera_windows::PixelFormat) -> Self {
        Self {
            timestamp: std::time::Duration::ZERO,
            native: NativeCapturedFrame(cap_camera_windows::Frame::synthetic_frame(format)),
        }
    }
}
