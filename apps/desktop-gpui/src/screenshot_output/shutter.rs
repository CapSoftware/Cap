//! Capture sounds. Classic is Cap's own cue file; Pop, Subtle and 8-Bit are
//! synthesized here, so they ship as code rather than audio assets.

use std::f32::consts::TAU;

use super::settings::ShutterSound;

pub const SAMPLE_RATE: u32 = 44_100;

fn seconds(duration: f32) -> usize {
    (duration * SAMPLE_RATE as f32) as usize
}

fn pop() -> Vec<f32> {
    let len = seconds(0.09);
    let mut phase = 0f32;
    (0..len)
        .map(|i| {
            let t = i as f32 / len as f32;
            let freq = 220. + 660. * (1. - t).powi(3);
            phase += TAU * freq / SAMPLE_RATE as f32;
            let attack = (i as f32 / seconds(0.004) as f32).min(1.);
            let decay = (-t * 5.).exp();
            0.55 * attack * decay * phase.sin()
        })
        .collect()
}

fn subtle() -> Vec<f32> {
    let len = seconds(0.05);
    let mut seed = 0x1234_5678u32;
    (0..len)
        .map(|i| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let noise = (seed as f32 / u32::MAX as f32) * 2. - 1.;
            let t = i as f32 / SAMPLE_RATE as f32;
            let decay = (-t * 90.).exp();
            let tone = (TAU * 2400. * t).sin();
            0.22 * decay * (0.7 * tone + 0.3 * noise)
        })
        .collect()
}

fn eight_bit() -> Vec<f32> {
    let note = |freq: f32, duration: f32| {
        let len = seconds(duration);
        (0..len).map(move |i| {
            let t = i as f32 / SAMPLE_RATE as f32;
            let square = if (t * freq).fract() < 0.5 { 1. } else { -1. };
            let release = 1. - (i as f32 / len as f32).powi(2);
            0.18 * square * release
        })
    };
    note(1046.5, 0.045).chain(note(1568.0, 0.07)).collect()
}

pub fn samples(sound: ShutterSound) -> Option<Vec<f32>> {
    match sound {
        ShutterSound::Pop => Some(pop()),
        ShutterSound::Subtle => Some(subtle()),
        ShutterSound::EightBit => Some(eight_bit()),
        ShutterSound::SystemDefault | ShutterSound::Classic => None,
    }
}

/// Every sound a screenshot surface plays. All of them follow Play sounds and
/// nothing else, so turning notifications off never silences them and
/// turning Play sounds off silences every one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreenshotSound {
    /// A capture was taken; plays the Shutter sound choice.
    Shutter,
    /// Text recognition put text on the clipboard.
    TextRecognized,
    /// Copy or Save on the capture card.
    Action,
}

pub fn play_screenshot_sound(sound: ScreenshotSound) {
    let settings = super::OutputSettings::load();
    if !settings.play_sounds {
        tracing::info!(?sound, "screenshot sound muted by Play sounds");
        return;
    }
    tracing::info!(?sound, shutter = ?settings.shutter_sound, "screenshot sound");
    match sound {
        ScreenshotSound::Shutter => play(settings.shutter_sound),
        ScreenshotSound::Action => crate::app_sounds::AppSound::Notification.play(),
        ScreenshotSound::TextRecognized => play_cue(1.5, 0.7),
    }
}

/// Cap's cue at another speed and volume, on its own thread.
fn play_cue(speed: f32, volume: f32) {
    let spawned = std::thread::Builder::new()
        .name("screenshot-sound".into())
        .spawn(move || {
            let played = (|| -> anyhow::Result<()> {
                use rodio::Source as _;
                let (_stream, handle) = crate::app_sounds::open_output()?;
                let sink = rodio::Sink::try_new(&handle)?;
                let source = rodio::Decoder::new(std::io::Cursor::new(CUE))?.speed(speed);
                sink.set_volume(volume);
                sink.append(source);
                sink.sleep_until_end();
                Ok(())
            })();
            if let Err(error) = played {
                tracing::warn!(%error, "screenshot sound unavailable");
            }
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "could not start the screenshot sound");
    }
}

const CUE: &[u8] = include_bytes!("../../assets/sounds/action.ogg");

pub fn play(sound: ShutterSound) {
    match sound {
        ShutterSound::Classic => crate::app_sounds::AppSound::Notification.play(),
        ShutterSound::SystemDefault => {
            #[cfg(target_os = "macos")]
            if system_sound::play() {
                return;
            }
            crate::app_sounds::AppSound::Notification.play();
        }
        synthesized => {
            let Some(samples) = samples(synthesized) else {
                return;
            };
            let spawned = std::thread::Builder::new()
                .name("shutter-sound".into())
                .spawn(move || {
                    let played = (|| -> anyhow::Result<()> {
                        let (_stream, handle) = crate::app_sounds::open_output()?;
                        let sink = rodio::Sink::try_new(&handle)?;
                        sink.append(rodio::buffer::SamplesBuffer::new(1, SAMPLE_RATE, samples));
                        sink.sleep_until_end();
                        Ok(())
                    })();
                    if let Err(error) = played {
                        tracing::warn!(?synthesized, %error, "shutter sound unavailable");
                    }
                });
            if let Err(error) = spawned {
                tracing::warn!(%error, "could not start the shutter sound");
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod system_sound {
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, Bool};
    use objc2::{class, msg_send};
    use objc2_foundation::NSString;

    const PATH: &str = "/System/Library/Components/CoreAudio.component/Contents/SharedSupport/SystemSounds/system/Screen Capture.aif";

    pub fn play() -> bool {
        if !std::path::Path::new(PATH).is_file() {
            return false;
        }
        std::thread::Builder::new()
            .name("shutter-sound".into())
            .spawn(|| unsafe {
                let path = NSString::from_str(PATH);
                let sound: *mut AnyObject = msg_send![class!(NSSound), alloc];
                let sound: *mut AnyObject =
                    msg_send![sound, initWithContentsOfFile: &*path, byReference: Bool::YES];
                let Some(sound) = Retained::<AnyObject>::from_raw(sound) else {
                    return;
                };
                let duration: f64 = msg_send![&*sound, duration];
                let _: Bool = msg_send![&*sound, play];
                std::thread::sleep(std::time::Duration::from_secs_f64(
                    duration.clamp(0.1, 5.0) + 0.2,
                ));
                drop(sound);
            })
            .is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthesized_sounds_are_short_audible_and_unclipped() {
        for sound in [ShutterSound::Pop, ShutterSound::Subtle, ShutterSound::EightBit] {
            let samples = samples(sound).unwrap();
            let duration = samples.len() as f32 / SAMPLE_RATE as f32;
            assert!((0.03..0.25).contains(&duration), "{sound:?}: {duration}");
            let peak = samples.iter().fold(0f32, |peak, s| peak.max(s.abs()));
            assert!(peak > 0.05, "{sound:?} is silent");
            assert!(peak <= 1.0, "{sound:?} clips");
            assert!(samples.iter().all(|s| s.is_finite()));
        }
    }

    #[test]
    fn sounds_differ_from_each_other() {
        let pop = samples(ShutterSound::Pop).unwrap();
        let subtle = samples(ShutterSound::Subtle).unwrap();
        let eight = samples(ShutterSound::EightBit).unwrap();
        assert_ne!(pop.len(), subtle.len());
        assert_ne!(pop.len(), eight.len());
        let rms = |s: &[f32]| (s.iter().map(|x| x * x).sum::<f32>() / s.len() as f32).sqrt();
        assert!(rms(&subtle) < rms(&pop), "Subtle should be quieter than Pop");
    }

    #[test]
    fn the_text_recognition_cue_decodes() {
        use rodio::Source as _;
        let source = rodio::Decoder::new(std::io::Cursor::new(CUE)).unwrap();
        let original = source.total_duration();
        let sped = rodio::Decoder::new(std::io::Cursor::new(CUE)).unwrap().speed(1.5);
        assert!(sped.collect::<Vec<_>>().iter().any(|sample| *sample != 0));
        assert!(original.is_none_or(|duration| duration.as_millis() > 0));
    }

    #[test]
    fn file_backed_sounds_have_no_samples() {
        assert!(samples(ShutterSound::Classic).is_none());
        assert!(samples(ShutterSound::SystemDefault).is_none());
    }
}
