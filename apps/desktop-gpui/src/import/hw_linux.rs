//! Hardware H264 for video import on Linux: NVENC on NVIDIA, VA-API on AMD
//! and Intel, in the order recording and export use (`h264.rs`
//! `linux_encoder_priority`). Each candidate first passes the encoder crate's
//! round-trip self-test. A candidate that is missing, fails the self-test,
//! fails to open, or fails part way through an import leaves the import to
//! libx264, as before.

use cap_enc_ffmpeg::{hardware_crash::HardwareEncoderSession, vaapi::VaapiFrames};
use ffmpeg::format as avformat;

/// Starts the error of an import whose hardware encoder failed after it
/// opened. The import is then run again on libx264.
pub(super) const HARDWARE_ENCODE_FAILED: &str = "Hardware video encode failed";

#[cfg(test)]
thread_local! {
    /// Tests run libx264 as a GPU encoder that fails after this many frames.
    pub(super) static FAKE_GPU_FAILS_AFTER: std::cell::Cell<Option<u64>> =
        const { std::cell::Cell::new(None) };
}

#[cfg(test)]
fn fake_gpu() -> Option<u64> {
    FAKE_GPU_FAILS_AFTER.with(std::cell::Cell::get)
}

pub(super) fn encoder_ladder(software_only: bool) -> &'static [&'static str] {
    if software_only {
        return &["libx264"];
    }
    #[cfg(test)]
    if fake_gpu().is_some() {
        return &["libx264"];
    }
    ladder(
        std::path::Path::new("/dev/nvidiactl").exists(),
        !cap_enc_ffmpeg::vaapi::render_nodes().is_empty(),
    )
}

fn ladder(nvidia: bool, vaapi: bool) -> &'static [&'static str] {
    match (nvidia, vaapi) {
        (true, true) => &["h264_nvenc", "h264_vaapi", "libx264"],
        (true, false) => &["h264_nvenc", "libx264"],
        (false, true) => &["h264_vaapi", "libx264"],
        (false, false) => &["libx264"],
    }
}

pub(super) fn is_hardware(name: &str) -> bool {
    #[cfg(test)]
    if name == "libx264" && fake_gpu().is_some() {
        return true;
    }
    matches!(name, "h264_nvenc" | "h264_vaapi")
}

/// Options for an offline import. `bf=0` keeps the stream free of B-frames,
/// as the libx264 and VideoToolbox imports are.
pub(super) fn set_options(name: &str, options: &mut ffmpeg::Dictionary, keyframe_interval: &str) {
    match name {
        "h264_nvenc" => {
            options.set("preset", "p4");
            options.set("tune", "hq");
            options.set("rc", "vbr");
            options.set("spatial-aq", "1");
            options.set("temporal-aq", "1");
            options.set("bf", "0");
            options.set("g", keyframe_interval);
        }
        "h264_vaapi" => {
            options.set("profile", "high");
            options.set("bf", "0");
            options.set("g", keyframe_interval);
        }
        _ => {}
    }
}

/// The encoder crate's pre-flight for one hardware encoder at the import's
/// size and pixel format: it skips an encoder the crash guard turned off,
/// follows `CAP_EXPORT_FORCE_SOFTWARE_ENCODER`, and encodes a short gray clip
/// and decodes it back, so a driver that opens but writes empty frames is not
/// used. The verdict is cached for the process.
pub(super) fn self_test(
    name: &str,
    pixel_format: avformat::Pixel,
    width: u32,
    height: u32,
    fps: u32,
) -> Result<(), String> {
    let only: &'static [&'static str] = match name {
        "h264_nvenc" => &["h264_nvenc"],
        "h264_vaapi" => &["h264_vaapi"],
        #[cfg(test)]
        "libx264" => &["libx264"],
        _ => return Err(format!("{name} is not a hardware encoder")),
    };
    let info = cap_media_info::VideoInfo::from_raw_ffmpeg(pixel_format, width, height, fps);
    let probe = cap_enc_ffmpeg::h264::H264Encoder::builder(info)
        .with_export_settings()
        .with_encoder_priority_override(only)
        .build_standalone()
        .map_err(|error| error.to_string())?;
    if probe.codec_name() != name {
        return Err(format!("{name} was not picked ({})", probe.codec_name()));
    }
    Ok(())
}

/// A live hardware encoder: its VA-API surface pool (VA-API only) and the
/// crash guard's record that its driver code is running in Cap.
pub(super) struct Hardware {
    name: &'static str,
    vaapi: Option<VaapiFrames>,
    _session: HardwareEncoderSession,
    #[cfg(test)]
    frames: u64,
}

impl Hardware {
    fn new(name: &'static str, vaapi: Option<VaapiFrames>, session: HardwareEncoderSession) -> Self {
        Self {
            name,
            vaapi,
            _session: session,
            #[cfg(test)]
            frames: 0,
        }
    }

    pub(super) fn name(&self) -> &'static str {
        self.name
    }

    /// The frame the encoder takes: a VA surface for VA-API, the frame itself
    /// for NVENC.
    pub(super) fn frame<'a>(
        &'a mut self,
        frame: &'a ffmpeg::frame::Video,
    ) -> Result<&'a ffmpeg::frame::Video, ffmpeg::Error> {
        #[cfg(test)]
        {
            self.frames += 1;
            if fake_gpu().is_some_and(|after| self.frames > after) {
                return Err(ffmpeg::Error::Bug);
            }
        }
        match &mut self.vaapi {
            Some(vaapi) => vaapi.upload(frame),
            None => Ok(frame),
        }
    }
}

/// Opens `name` through `open`, which builds and opens the encoder and calls
/// its argument on the unopened context. VA-API tries each render node until
/// one both makes NV12 surfaces and opens the encoder.
pub(super) fn open<T>(
    name: &'static str,
    width: u32,
    height: u32,
    mut open: impl FnMut(&dyn Fn(&mut ffmpeg::codec::encoder::video::Video)) -> Result<T, String>,
) -> Result<(T, Hardware), String> {
    let session = HardwareEncoderSession::begin(name);
    if name != "h264_vaapi" {
        let encoder = open(&|_| {})?;
        return Ok((encoder, Hardware::new(name, None, session)));
    }

    let mut errors = Vec::new();
    for node in cap_enc_ffmpeg::vaapi::render_nodes() {
        let frames = match VaapiFrames::open(&node, width, height) {
            Ok(frames) => frames,
            Err(error) => {
                errors.push(format!("{}: {error}", node.display()));
                continue;
            }
        };
        let attach = |encoder: &mut ffmpeg::codec::encoder::video::Video| {
            encoder.set_format(avformat::Pixel::VAAPI);
            // The context is not open yet.
            unsafe { frames.attach(encoder.as_mut_ptr()) };
        };
        match open(&attach) {
            Ok(encoder) => {
                tracing::info!(node = %node.display(), "import encodes through VA-API");
                return Ok((encoder, Hardware::new(name, Some(frames), session)));
            }
            Err(error) => errors.push(format!("{}: {error}", node.display())),
        }
    }
    Err(if errors.is_empty() {
        "no render node with a VA-API driver".to_string()
    } else {
        errors.join("; ")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_tries_the_gpu_encoders_recording_uses_then_libx264() {
        assert_eq!(
            ladder(true, true),
            ["h264_nvenc", "h264_vaapi", "libx264"]
        );
        assert_eq!(ladder(true, false), ["h264_nvenc", "libx264"]);
        assert_eq!(ladder(false, true), ["h264_vaapi", "libx264"]);
        assert_eq!(ladder(false, false), ["libx264"]);
        assert_eq!(encoder_ladder(true), ["libx264"]);
        assert_eq!(encoder_ladder(false).last(), Some(&"libx264"));
    }

    #[test]
    fn hardware_import_streams_have_no_b_frames() {
        for name in ["h264_nvenc", "h264_vaapi"] {
            assert!(is_hardware(name));
            let mut options = ffmpeg::Dictionary::new();
            set_options(name, &mut options, "60");
            assert_eq!(options.get("bf"), Some("0"), "{name}");
            assert_eq!(options.get("g"), Some("60"), "{name}");
        }
        assert!(!is_hardware("libx264"));
    }
}
