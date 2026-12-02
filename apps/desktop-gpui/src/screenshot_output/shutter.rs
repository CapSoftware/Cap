//! Capture sounds. Classic is Cap's own cue file; Pop, Subtle and 8-Bit are
//! synthesized here, so they ship as code rather than audio assets.

use std::f32::consts::TAU;

use super::settings::ShutterSound;

pub const SAMPLE_RATE: u32 = 44_100;

fn seconds(duration: f32) -> usize {
    (duration * SAMPLE_RATE as f32) as usize
}

/// A round, quick pop: a sine falling from 880 Hz to 220 Hz, gone in 90 ms.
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

/// A soft, short tick: a damped 2.4 kHz tone over a breath of noise, quiet.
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

/// Two square-wave notes a fifth apart (C6, then G6), like an old console.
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

/// Samples for a synthesized sound; `None` for the sounds that play a file.
pub fn samples(sound: ShutterSound) -> Option<Vec<f32>> {
    match sound {
        ShutterSound::Pop => Some(pop()),
        ShutterSound::Subtle => Some(subtle()),
        ShutterSound::EightBit => Some(eight_bit()),
        ShutterSound::SystemDefault | ShutterSound::Classic => None,
    }
}

/// Plays one sound on its own thread, the way Cap's other cues play.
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

    /// The sound macOS itself plays for a screenshot.
    const PATH: &str = "/System/Library/Components/CoreAudio.component/Contents/SharedSupport/SystemSounds/system/Screen Capture.aif";

    /// False when the file is missing, so the caller can play Classic.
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
    fn file_backed_sounds_have_no_samples() {
        assert!(samples(ShutterSound::Classic).is_none());
        assert!(samples(ShutterSound::SystemDefault).is_none());
    }
}
