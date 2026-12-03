//! Capture sounds. Classic is Cap's own cue file; Pop, Subtle and 8-Bit are
//! synthesized here, so they ship as code rather than audio assets. System
//! Default reads the shutter macOS ships, and is Classic elsewhere.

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

/// A shutter decoded and ready for an open output.
struct Clip {
    channels: u16,
    rate: u32,
    samples: Vec<f32>,
}

fn clip(sound: ShutterSound) -> anyhow::Result<Clip> {
    untrimmed(sound).map(without_lead_in)
}

/// Cap's cue opens on ~143 ms of near-silence before its click, and a shutter
/// has to land on the click. Playback starts 2 ms before the first sample
/// within 40 dB of the peak.
fn without_lead_in(mut clip: Clip) -> Clip {
    const KEPT_MS: usize = 2;
    let channels = usize::from(clip.channels.max(1));
    let peak = clip
        .samples
        .iter()
        .fold(0f32, |peak, sample| peak.max(sample.abs()));
    let Some(first) = clip
        .samples
        .iter()
        .position(|sample| sample.abs() > peak * 0.01)
    else {
        return clip;
    };
    let kept = clip.rate as usize * KEPT_MS / 1000 * channels;
    let start = (first / channels * channels).saturating_sub(kept);
    clip.samples.drain(..start);
    clip
}

fn untrimmed(sound: ShutterSound) -> anyhow::Result<Clip> {
    match sound {
        ShutterSound::Classic => decoded(CUE),
        ShutterSound::SystemDefault => {
            #[cfg(target_os = "macos")]
            if let Some(clip) = std::fs::read(SYSTEM_SHUTTER)
                .ok()
                .and_then(|bytes| read_aiff(&bytes))
            {
                return Ok(clip);
            }
            decoded(CUE)
        }
        synthesized => Ok(Clip {
            channels: 1,
            rate: SAMPLE_RATE,
            samples: samples(synthesized).unwrap_or_default(),
        }),
    }
}

fn decoded(bytes: &'static [u8]) -> anyhow::Result<Clip> {
    use rodio::Source as _;
    let decoder = rodio::Decoder::new(std::io::Cursor::new(bytes))?;
    let (channels, rate) = (decoder.channels(), decoder.sample_rate());
    Ok(Clip {
        channels,
        rate,
        samples: decoder.convert_samples::<f32>().collect(),
    })
}

/// The shutter macOS plays for its own screenshots, read from the system
/// rather than shipped.
#[cfg(target_os = "macos")]
const SYSTEM_SHUTTER: &str = "/System/Library/Components/CoreAudio.component/Contents/SharedSupport/SystemSounds/system/Screen Capture.aif";

/// Uncompressed AIFF: the COMM chunk's format and the SSND chunk's
/// big-endian PCM.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn read_aiff(bytes: &[u8]) -> Option<Clip> {
    if bytes.get(0..4)? != b"FORM" || bytes.get(8..12)? != b"AIFF" {
        return None;
    }
    let be16 = |b: &[u8]| u16::from_be_bytes([b[0], b[1]]);
    let be32 = |b: &[u8]| u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
    let (mut format, mut data) = (None, None);
    let mut at = 12;
    while at + 8 <= bytes.len() {
        let size = be32(&bytes[at + 4..at + 8]) as usize;
        let body = bytes.get(at + 8..(at + 8).checked_add(size)?)?;
        match &bytes[at..at + 4] {
            b"COMM" => format = Some(body),
            b"SSND" => data = Some(body),
            _ => {}
        }
        at += 8 + size + (size & 1);
    }
    let format = format.filter(|format| format.len() >= 18)?;
    let channels = be16(&format[0..2]);
    let bits = be16(&format[6..8]);
    let exponent = i32::from(be16(&format[8..10]) & 0x7fff);
    let mantissa = u64::from_be_bytes(format[10..18].try_into().ok()?);
    let rate = (mantissa as f64 * 2f64.powi(exponent - 16_446)).round() as u32;
    let width = usize::from(bits.div_ceil(8));
    if channels == 0 || rate == 0 || !(1..=4).contains(&width) {
        return None;
    }
    let data = data.filter(|data| data.len() >= 8)?;
    let pcm = data.get(8 + be32(&data[0..4]) as usize..)?;
    let samples = pcm
        .chunks_exact(width)
        .map(|sample| {
            let value = sample
                .iter()
                .fold(0u32, |value, byte| (value << 8) | u32::from(*byte));
            (value << (32 - 8 * width)) as i32 as f32 / 2_147_483_648.0
        })
        .collect();
    Some(Clip {
        channels,
        rate,
        samples,
    })
}

fn play_through(handle: &rodio::OutputStreamHandle, sound: ShutterSound) -> anyhow::Result<()> {
    play_clip(&rodio::Sink::try_new(handle)?, clip(sound)?);
    Ok(())
}

fn play_clip(sink: &rodio::Sink, clip: Clip) {
    sink.append(rodio::buffer::SamplesBuffer::new(
        clip.channels,
        clip.rate,
        clip.samples,
    ));
    sink.sleep_until_end();
}

/// An output opened while a screenshot picker is up, waiting for the shutter.
struct Primed {
    play: std::sync::mpsc::Sender<ShutterSound>,
    until: std::time::Instant,
}

static PRIMED: std::sync::Mutex<Option<Primed>> = std::sync::Mutex::new(None);

/// A picker left open longer than this closes its output; the shutter then
/// opens one as it plays.
const PRIMED_FOR: std::time::Duration = std::time::Duration::from_secs(60);

/// Opens an output as a screenshot picker appears, so the shutter starts as
/// the overlays leave instead of once a device has opened.
pub fn prime_shutter() {
    let settings = super::OutputSettings::load();
    if !settings.play_sounds {
        return;
    }
    let expected = settings.shutter_sound;
    let Ok(mut primed) = PRIMED.lock() else {
        return;
    };
    let now = std::time::Instant::now();
    if primed
        .as_ref()
        .is_some_and(|primed| primed.until > now + std::time::Duration::from_secs(5))
    {
        return;
    }
    let (play, waiting) = std::sync::mpsc::channel();
    let until = now + PRIMED_FOR;
    let spawned = std::thread::Builder::new()
        .name("shutter-output".into())
        .spawn(move || primed_output(expected, waiting, until));
    match spawned {
        Ok(_) => *primed = Some(Primed { play, until }),
        Err(error) => tracing::warn!(%error, "could not open the shutter's output"),
    }
}

/// The shutter is asked for as the overlays close, and they leave the screen a
/// couple of frames later. It follows them out by about a frame (OUT-014).
const AFTER_OVERLAYS_CLOSE: std::time::Duration = std::time::Duration::from_millis(20);

/// Waits for the shutter on an output that is already running, with the
/// expected sound decoded, so playing is only starting samples.
fn primed_output(
    expected: ShutterSound,
    waiting: std::sync::mpsc::Receiver<ShutterSound>,
    until: std::time::Instant,
) {
    let ready = crate::app_sounds::open_output()
        .map_err(anyhow::Error::from)
        .and_then(|(stream, handle)| {
            let sink = rodio::Sink::try_new(&handle)?;
            Ok((stream, sink, clip(expected)?))
        });
    let (_stream, sink, prepared) = match ready {
        Ok(ready) => ready,
        Err(error) => {
            tracing::warn!(%error, "could not open the shutter's output");
            return;
        }
    };
    tracing::info!(shutter = ?expected, "shutter output primed");
    // Released or expired pickers drop the sender and end the wait.
    let Ok(sound) =
        waiting.recv_timeout(until.saturating_duration_since(std::time::Instant::now()))
    else {
        return;
    };
    let clip = if sound == expected {
        Ok(prepared)
    } else {
        clip(sound)
    };
    match clip {
        Ok(clip) => {
            std::thread::sleep(AFTER_OVERLAYS_CLOSE);
            tracing::info!(?sound, "shutter plays through the primed output");
            play_clip(&sink, clip);
        }
        Err(error) => tracing::warn!(?sound, %error, "shutter sound unavailable"),
    }
}

/// The picker closed without a capture: its output closes now.
pub fn release_shutter() {
    if let Ok(mut primed) = PRIMED.lock() {
        primed.take();
    }
}

fn take_primed() -> Option<std::sync::mpsc::Sender<ShutterSound>> {
    let primed = PRIMED.lock().ok()?.take()?;
    (primed.until > std::time::Instant::now()).then_some(primed.play)
}

pub fn play(sound: ShutterSound) {
    if let Some(primed) = take_primed()
        && primed.send(sound).is_ok()
    {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("shutter-sound".into())
        .spawn(move || {
            let played = crate::app_sounds::open_output()
                .map_err(anyhow::Error::from)
                .and_then(|(_stream, handle)| play_through(&handle, sound));
            if let Err(error) = played {
                tracing::warn!(?sound, %error, "shutter sound unavailable");
            }
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "could not start the shutter sound");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthesized_sounds_are_short_audible_and_unclipped() {
        for sound in [
            ShutterSound::Pop,
            ShutterSound::Subtle,
            ShutterSound::EightBit,
        ] {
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
        assert!(
            rms(&subtle) < rms(&pop),
            "Subtle should be quieter than Pop"
        );
    }

    #[test]
    fn the_text_recognition_cue_decodes() {
        use rodio::Source as _;
        let source = rodio::Decoder::new(std::io::Cursor::new(CUE)).unwrap();
        let original = source.total_duration();
        let sped = rodio::Decoder::new(std::io::Cursor::new(CUE))
            .unwrap()
            .speed(1.5);
        assert!(sped.collect::<Vec<_>>().iter().any(|sample| *sample != 0));
        assert!(original.is_none_or(|duration| duration.as_millis() > 0));
    }

    #[test]
    fn the_classic_shutter_decodes() {
        let clip = clip(ShutterSound::Classic).unwrap();
        assert!(clip.channels > 0 && clip.rate > 0);
        assert!(clip.samples.iter().any(|sample| sample.abs() > 0.01));
    }

    #[test]
    fn the_classic_shutter_starts_on_its_click() {
        let whole = untrimmed(ShutterSound::Classic).unwrap();
        let trimmed = clip(ShutterSound::Classic).unwrap();
        let channels = usize::from(trimmed.channels);
        let ms = |samples: usize| samples / channels * 1000 / trimmed.rate as usize;
        let peak = trimmed.samples.iter().fold(0f32, |p, s| p.max(s.abs()));
        let loud = |samples: &[f32]| samples.iter().position(|s| s.abs() > peak * 0.5).unwrap();
        assert!(
            ms(loud(&whole.samples)) > 100,
            "the cue no longer has a lead-in"
        );
        // 2 ms kept before the click, then its own ~4 ms rise to half its peak.
        assert!(
            ms(loud(&trimmed.samples)) <= 10,
            "the click starts {} ms in",
            ms(loud(&trimmed.samples))
        );
        assert_eq!(
            whole.samples.len() - trimmed.samples.len(),
            loud(&whole.samples) - loud(&trimmed.samples)
        );
    }

    #[test]
    fn lead_in_trimming_keeps_two_ms_and_whole_frames() {
        let mut pcm = vec![0.001f32; 2 * 1000];
        pcm.extend([0.5, -0.5, 0.25, -0.25]);
        let trimmed = without_lead_in(Clip {
            channels: 2,
            rate: 1000,
            samples: pcm,
        });
        assert_eq!(trimmed.samples.len(), 4 + 2 * 2);
        assert_eq!(&trimmed.samples[4..], &[0.5, -0.5, 0.25, -0.25]);
        let silent = without_lead_in(Clip {
            channels: 1,
            rate: 1000,
            samples: vec![0.; 10],
        });
        assert_eq!(silent.samples.len(), 10);
        let synthesized = clip(ShutterSound::Pop).unwrap();
        assert_eq!(
            synthesized.samples.len(),
            samples(ShutterSound::Pop).unwrap().len()
        );
    }

    fn aiff(channels: u16, bits: u16, rate: [u8; 10], pcm: &[u8]) -> Vec<u8> {
        let mut comm = Vec::new();
        comm.extend(channels.to_be_bytes());
        comm.extend(
            ((pcm.len() / channels as usize / bits.div_ceil(8) as usize) as u32).to_be_bytes(),
        );
        comm.extend(bits.to_be_bytes());
        comm.extend(rate);
        let mut ssnd = vec![0u8; 8];
        ssnd.extend(pcm);
        let mut body = b"AIFF".to_vec();
        for (id, chunk) in [(b"COMM", comm), (b"SSND", ssnd)] {
            body.extend(id);
            body.extend((chunk.len() as u32).to_be_bytes());
            body.extend(&chunk);
            if chunk.len() % 2 == 1 {
                body.push(0);
            }
        }
        let mut file = b"FORM".to_vec();
        file.extend((body.len() as u32).to_be_bytes());
        file.extend(body);
        file
    }

    #[test]
    fn aiff_24_bit_stereo_reads_its_rate_and_samples() {
        // 48000 Hz as an 80-bit extended float.
        let rate = [0x40, 0x0e, 0xbb, 0x80, 0, 0, 0, 0, 0, 0];
        let pcm = [
            0x40, 0x00, 0x00, 0xc0, 0x00, 0x00, 0x7f, 0xff, 0xff, 0x80, 0x00, 0x00,
        ];
        let clip = read_aiff(&aiff(2, 24, rate, &pcm)).unwrap();
        assert_eq!((clip.channels, clip.rate), (2, 48_000));
        assert_eq!(clip.samples.len(), 4);
        assert!((clip.samples[0] - 0.5).abs() < 1e-6);
        assert!((clip.samples[1] + 0.5).abs() < 1e-6);
        assert!((clip.samples[2] - 1.0).abs() < 1e-6);
        assert!((clip.samples[3] + 1.0).abs() < 1e-6);
    }

    #[test]
    fn aiff_16_bit_mono_and_junk() {
        let rate = [0x40, 0x0e, 0xac, 0x44, 0, 0, 0, 0, 0, 0];
        let clip = read_aiff(&aiff(1, 16, rate, &[0x40, 0x00, 0xc0, 0x00])).unwrap();
        assert_eq!((clip.channels, clip.rate), (1, 44_100));
        assert_eq!(clip.samples, vec![0.5, -0.5]);
        assert!(read_aiff(b"RIFF....WAVE").is_none());
        assert!(read_aiff(&[]).is_none());
        let mut cut = aiff(1, 16, rate, &[0x40, 0x00]);
        cut.truncate(30);
        assert!(read_aiff(&cut).is_none());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_system_shutter_reads_when_present() {
        if let Ok(bytes) = std::fs::read(SYSTEM_SHUTTER) {
            let clip = read_aiff(&bytes).unwrap();
            assert!(clip.rate >= 22_050 && clip.channels > 0);
            assert!(clip.samples.iter().any(|sample| sample.abs() > 0.01));
        }
    }

    #[test]
    fn file_backed_sounds_have_no_samples() {
        assert!(samples(ShutterSound::Classic).is_none());
        assert!(samples(ShutterSound::SystemDefault).is_none());
    }
}
