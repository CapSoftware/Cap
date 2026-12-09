//! Capture sounds. Classic is Cap's own cue file; Pop, Subtle and 8-Bit are
//! synthesized here, so they ship as code rather than audio assets. System
//! Default reads the shutter macOS ships, or the desktop's sound theme on
//! Linux, and is Classic where neither has one.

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
    send(match sound {
        ScreenshotSound::Shutter => Cue::Shutter(settings.shutter_sound),
        ScreenshotSound::Action => Cue::Action,
        ScreenshotSound::TextRecognized => Cue::TextRecognized,
    });
}

/// The capture's shutter. `desktop_sounds`: the desktop plays its own
/// shutter for this capture (GNOME's screenshot portal does), which is what
/// System default asks for, so Cap adds none of its own.
pub fn play_shutter(desktop_sounds: bool) {
    let sound = super::OutputSettings::load().shutter_sound;
    if left_to_desktop(desktop_sounds, sound) {
        tracing::info!("screenshot sound left to the desktop's own shutter");
        return;
    }
    play_screenshot_sound(ScreenshotSound::Shutter);
}

fn left_to_desktop(desktop_sounds: bool, sound: ShutterSound) -> bool {
    desktop_sounds && sound == ShutterSound::SystemDefault
}

/// One sound on the shared output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cue {
    Shutter(ShutterSound),
    /// Cap's cue, as the card's Copy and Save have always played it.
    Action,
    /// Cap's cue, faster and quieter.
    TextRecognized,
}

impl Cue {
    fn clip(self) -> anyhow::Result<Clip> {
        match self {
            Self::Shutter(sound) => clip(sound),
            Self::Action | Self::TextRecognized => cue(),
        }
    }

    fn speed(self) -> f32 {
        if self == Self::TextRecognized {
            1.5
        } else {
            1.
        }
    }

    fn volume(self) -> f32 {
        if self == Self::TextRecognized {
            0.7
        } else {
            1.
        }
    }

    /// The shutter is asked for as the overlays close, and they leave the
    /// screen a couple of frames later. It follows them out by about a frame
    /// (OUT-014).
    fn delay(self) -> std::time::Duration {
        match self {
            Self::Shutter(_) => std::time::Duration::from_millis(20),
            Self::Action | Self::TextRecognized => std::time::Duration::ZERO,
        }
    }
}

const CUE: &[u8] = include_bytes!("../../assets/sounds/action.ogg");

/// A sound decoded and ready for an open output.
#[derive(Clone)]
struct Clip {
    channels: u16,
    rate: u32,
    samples: Vec<f32>,
}

fn clip(sound: ShutterSound) -> anyhow::Result<Clip> {
    match sound {
        ShutterSound::Classic => cue(),
        ShutterSound::SystemDefault => {
            #[cfg(target_os = "macos")]
            if let Some(clip) = system_shutter() {
                return Ok(clip);
            }
            #[cfg(target_os = "linux")]
            if let Some(clip) = sound_theme::system_shutter() {
                return Ok(clip);
            }
            cue()
        }
        synthesized => Ok(without_lead_in(Clip {
            channels: 1,
            rate: SAMPLE_RATE,
            samples: samples(synthesized).unwrap_or_default(),
        })),
    }
}

/// Cap's cue without its lead-in, decoded once.
fn cue() -> anyhow::Result<Clip> {
    static CUE_CLIP: std::sync::OnceLock<Result<Clip, String>> = std::sync::OnceLock::new();
    CUE_CLIP
        .get_or_init(|| {
            decoded(CUE)
                .map(without_lead_in)
                .map_err(|error| error.to_string())
        })
        .clone()
        .map_err(anyhow::Error::msg)
}

#[cfg(target_os = "macos")]
fn system_shutter() -> Option<Clip> {
    static SYSTEM: std::sync::OnceLock<Option<Clip>> = std::sync::OnceLock::new();
    SYSTEM
        .get_or_init(|| {
            std::fs::read(SYSTEM_SHUTTER)
                .ok()
                .and_then(|bytes| read_aiff(&bytes))
                .map(without_lead_in)
        })
        .clone()
}

/// Cap's cue opens on ~143 ms of near-silence before its click, and every
/// screenshot sound has to land on its click. Playback starts 2 ms before the
/// first sample within 40 dB of the peak.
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

fn decoded(bytes: impl AsRef<[u8]> + Send + Sync + 'static) -> anyhow::Result<Clip> {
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

/// The desktop's own screenshot sound, read from its freedesktop sound theme
/// rather than shipped: the theme the desktop names, then the themes it
/// inherits, then `freedesktop`, under the XDG data directories.
#[cfg(target_os = "linux")]
mod sound_theme {
    use std::path::{Path, PathBuf};

    use super::{Clip, decoded, without_lead_in};

    /// The naming spec's screenshot sound, then the shutter it usually links to.
    const NAMES: [&str; 2] = ["screen-capture", "camera-shutter"];
    /// Ogg Vorbis, what sound themes ship and what Cap decodes.
    const EXTENSIONS: [&str; 2] = ["oga", "ogg"];
    /// Every theme falls back to this one last.
    const FALLBACK: &str = "freedesktop";
    /// Plasma's sound theme when kdeglobals names none.
    const KDE_DEFAULT: &str = "ocean";
    /// A theme chain longer than this is broken.
    const MAX_THEMES: usize = 16;

    /// The sound last found, with the theme it was looked up for.
    static SYSTEM: std::sync::Mutex<Option<(Option<String>, Option<Clip>)>> =
        std::sync::Mutex::new(None);

    /// The sound the last lookup found, looking it up if none has run.
    pub fn system_shutter() -> Option<Clip> {
        let looked_up = SYSTEM
            .lock()
            .ok()
            .and_then(|cached| cached.as_ref().map(|(_, clip)| clip.clone()));
        match looked_up {
            Some(clip) => clip,
            None => refresh(),
        }
    }

    /// Looks the sound up again when the desktop's theme changed since the
    /// last lookup, or when that found none (a theme installed meanwhile).
    /// A picker opening calls it on the sound thread, so a screenshot plays
    /// the theme the person has now without reading it on the shutter.
    pub fn refresh() -> Option<Clip> {
        refresh_in(&data_dirs(), desktop_theme())
    }

    pub(super) fn refresh_in(dirs: &[PathBuf], theme: Option<String>) -> Option<Clip> {
        let mut cached = SYSTEM
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((seen, Some(clip))) = cached.as_ref()
            && *seen == theme
        {
            return Some(clip.clone());
        }
        let clip = load(dirs, theme.as_deref());
        *cached = Some((theme, clip.clone()));
        clip
    }

    pub(super) fn load(dirs: &[PathBuf], theme: Option<&str>) -> Option<Clip> {
        candidates(dirs, theme).into_iter().find_map(|path| {
            let clip = std::fs::read(&path)
                .ok()
                .and_then(|bytes| decoded(bytes).ok())
                .filter(|clip| !clip.samples.is_empty())
                .map(without_lead_in);
            match &clip {
                Some(_) => tracing::info!(path = %path.display(), ?theme, "system shutter sound"),
                None => {
                    tracing::warn!(path = %path.display(), "system shutter sound does not decode")
                }
            }
            clip
        })
    }

    /// Sound files to try, best first: the screenshot sound anywhere in the
    /// theme chain before the shutter.
    pub(super) fn candidates(dirs: &[PathBuf], theme: Option<&str>) -> Vec<PathBuf> {
        let themes = chain(dirs, theme);
        let mut found = Vec::new();
        for name in NAMES {
            for theme in &themes {
                for dir in dirs {
                    let root = dir.join("sounds").join(theme);
                    for folder in [root.join("stereo"), root.clone()] {
                        for extension in EXTENSIONS {
                            let path = folder.join(format!("{name}.{extension}"));
                            if path.is_file() {
                                found.push(path);
                            }
                        }
                    }
                }
            }
        }
        found
    }

    pub(super) fn chain(dirs: &[PathBuf], theme: Option<&str>) -> Vec<String> {
        let mut chain: Vec<String> = Vec::new();
        let mut pending: std::collections::VecDeque<String> = theme
            .filter(|name| valid(name))
            .map(str::to_owned)
            .into_iter()
            .collect();
        while let Some(name) = pending.pop_front() {
            if chain.contains(&name) || chain.len() >= MAX_THEMES {
                continue;
            }
            pending.extend(inherits(dirs, &name));
            chain.push(name);
        }
        if !chain.iter().any(|name| name == FALLBACK) {
            chain.push(FALLBACK.to_owned());
        }
        chain
    }

    fn valid(name: &str) -> bool {
        !name.is_empty() && name != "." && name != ".." && !name.contains('/')
    }

    fn inherits(dirs: &[PathBuf], theme: &str) -> Vec<String> {
        dirs.iter()
            .find_map(|dir| {
                std::fs::read_to_string(dir.join("sounds").join(theme).join("index.theme")).ok()
            })
            .and_then(|index| ini_value(&index, "Sound Theme", "Inherits"))
            .map(|parents| {
                parents
                    .split(',')
                    .map(str::trim)
                    .filter(|name| valid(name))
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(super) fn ini_value(text: &str, section: &str, key: &str) -> Option<String> {
        let mut inside = false;
        for line in text.lines().map(str::trim) {
            if let Some(name) = line
                .strip_prefix('[')
                .and_then(|line| line.strip_suffix(']'))
            {
                inside = name == section;
            } else if inside
                && let Some((name, value)) = line.split_once('=')
                && name.trim() == key
            {
                let value = value.trim();
                return (!value.is_empty()).then(|| value.to_owned());
            }
        }
        None
    }

    /// `$XDG_DATA_HOME`, then `$XDG_DATA_DIRS`, with the spec's defaults.
    fn data_dirs() -> Vec<PathBuf> {
        let home = std::env::var_os("XDG_DATA_HOME")
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| Path::new(&home).join(".local/share")));
        let system = std::env::var("XDG_DATA_DIRS")
            .ok()
            .filter(|dirs| !dirs.is_empty())
            .unwrap_or_else(|| "/usr/local/share:/usr/share".to_owned());
        home.into_iter()
            .chain(
                system
                    .split(':')
                    .filter(|dir| !dir.is_empty())
                    .map(PathBuf::from),
            )
            .collect()
    }

    /// The sound theme the person chose: Plasma's kdeglobals on KDE, the
    /// GNOME setting elsewhere (GNOME, Budgie, Cinnamon and others read it).
    fn desktop_theme() -> Option<String> {
        let kde = std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|desktop| {
            desktop
                .split(':')
                .any(|name| name.eq_ignore_ascii_case("KDE"))
        });
        if kde { kde_theme() } else { gnome_theme() }
    }

    fn kde_theme() -> Option<String> {
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| Path::new(&home).join(".config")))?;
        let chosen = std::fs::read_to_string(config.join("kdeglobals"))
            .ok()
            .and_then(|text| ini_value(&text, "Sounds", "Theme"));
        Some(chosen.unwrap_or_else(|| KDE_DEFAULT.to_owned()))
    }

    fn gnome_theme() -> Option<String> {
        let output = std::process::Command::new("gsettings")
            .args(["get", "org.gnome.desktop.sound", "theme-name"])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()?;
        output
            .status
            .success()
            .then(|| gsettings_string(&String::from_utf8_lossy(&output.stdout)))
            .flatten()
    }

    /// gsettings prints a string as `'name'`.
    pub(super) fn gsettings_string(printed: &str) -> Option<String> {
        let name = printed.trim().strip_prefix('\'')?.strip_suffix('\'')?;
        (!name.is_empty()).then(|| name.to_owned())
    }
}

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

/// The output every screenshot sound plays through. The picker opens it, so
/// the shutter does not wait on a device, and a sound right after reuses it.
/// A running output keeps the audio device busy, so it closes a few seconds
/// after its last sound.
static OUTPUT: std::sync::Mutex<OutputSlot> = std::sync::Mutex::new(None);
type OutputSlot = Option<(u64, std::sync::mpsc::Sender<Cue>)>;
static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// How long a picker's output waits for the shutter.
const PICKER_WAIT: std::time::Duration = std::time::Duration::from_secs(60);
/// How long the output stays open after its last sound has played.
const TAIL: std::time::Duration = std::time::Duration::from_secs(3);

/// Opens the output as a screenshot picker appears.
pub fn prime_shutter() {
    if !super::OutputSettings::load().play_sounds {
        return;
    }
    if let Ok(mut slot) = OUTPUT.lock()
        && opened(&mut slot).is_none()
    {
        tracing::warn!("could not start the screenshot sound output");
    }
}

/// The picker closed without a capture: the output closes once anything still
/// playing has finished.
pub fn release_shutter() {
    if let Ok(mut slot) = OUTPUT.lock() {
        slot.take();
    }
}

/// The Shutter sound setting's preview.
pub fn play(sound: ShutterSound) {
    send(Cue::Shutter(sound));
}

/// Sends while holding the output's lock. A worker retires under the same
/// lock, so a sound never reaches one that has stopped reading.
fn send(cue: Cue) {
    let Ok(mut slot) = OUTPUT.lock() else {
        tracing::warn!(?cue, "screenshot sound unavailable: output lock poisoned");
        return;
    };
    for _ in 0..2 {
        let Some(sender) = opened(&mut slot) else {
            break;
        };
        if sender.send(cue).is_ok() {
            return;
        }
        // Its worker could not open a device and stopped: start another.
        slot.take();
    }
    tracing::warn!(?cue, "screenshot sound unavailable: no output");
}

/// The running output's sender, starting one if none is running.
fn opened(slot: &mut OutputSlot) -> Option<&std::sync::mpsc::Sender<Cue>> {
    if slot.is_none() {
        let generation = GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (sender, cues) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("screenshot-sounds".into())
            .spawn(move || run_output(generation, cues))
            .map_err(|error| tracing::warn!(%error, "could not start the screenshot sound output"))
            .ok()?;
        *slot = Some((generation, sender));
    }
    slot.as_ref().map(|(_, sender)| sender)
}

fn run_output(generation: u64, cues: std::sync::mpsc::Receiver<Cue>) {
    let (_stream, handle) = match crate::app_sounds::open_output() {
        Ok(output) => output,
        Err(error) => {
            tracing::warn!(%error, "could not open the screenshot sound output");
            retire(generation);
            return;
        }
    };
    // Decoded here, before anything asks, so playing is only handing over
    // samples.
    let _ = cue();
    #[cfg(target_os = "macos")]
    let _ = system_shutter();
    #[cfg(target_os = "linux")]
    let _ = sound_theme::refresh();
    tracing::info!("screenshot sound output open");
    let opened_at = std::time::Instant::now();
    let mut playing_until = opened_at;
    let mut played = false;
    loop {
        let close_at = if played {
            playing_until + TAIL
        } else {
            opened_at + PICKER_WAIT
        };
        match cues.recv_timeout(close_at.saturating_duration_since(std::time::Instant::now())) {
            Ok(cue) => match start(&handle, cue) {
                Ok(length) => {
                    tracing::info!(?cue, "screenshot sound plays");
                    playing_until = playing_until.max(std::time::Instant::now() + length);
                    played = true;
                }
                Err(error) => tracing::warn!(?cue, %error, "screenshot sound unavailable"),
            },
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                // Retire under the lock every send holds, then play whatever
                // arrived before it: nothing can be sent after this.
                let Ok(mut slot) = OUTPUT.lock() else {
                    break;
                };
                if slot
                    .as_ref()
                    .is_some_and(|(current, _)| *current == generation)
                {
                    slot.take();
                }
                while let Ok(cue) = cues.try_recv() {
                    if let Ok(length) = start(&handle, cue) {
                        playing_until = playing_until.max(std::time::Instant::now() + length);
                    }
                }
                drop(slot);
                break;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    std::thread::sleep(playing_until.saturating_duration_since(std::time::Instant::now()));
}

/// Closes the output this worker opened, unless a newer one replaced it.
fn retire(generation: u64) {
    if let Ok(mut slot) = OUTPUT.lock()
        && slot
            .as_ref()
            .is_some_and(|(current, _)| *current == generation)
    {
        slot.take();
    }
}

/// Starts `cue` on its own sink, so sounds close together overlap, and
/// returns how long it plays.
fn start(handle: &rodio::OutputStreamHandle, cue: Cue) -> anyhow::Result<std::time::Duration> {
    use rodio::Source as _;
    let clip = cue.clip()?;
    let frames = clip.samples.len() / usize::from(clip.channels.max(1));
    let length = cue.delay()
        + std::time::Duration::from_secs_f64(
            frames as f64 / f64::from(clip.rate.max(1)) / f64::from(cue.speed()),
        );
    let sink = rodio::Sink::try_new(handle)?;
    sink.set_volume(cue.volume());
    sink.append(
        rodio::buffer::SamplesBuffer::new(clip.channels, clip.rate, clip.samples)
            .speed(cue.speed())
            .delay(cue.delay()),
    );
    sink.detach();
    Ok(length + std::time::Duration::from_millis(200))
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
    fn card_and_text_sounds_play_the_trimmed_cue() {
        let shutter = clip(ShutterSound::Classic).unwrap();
        for cue in [Cue::Action, Cue::TextRecognized] {
            let played = cue.clip().unwrap();
            assert_eq!(played.samples, shutter.samples, "{cue:?}");
        }
        assert_eq!(Cue::TextRecognized.speed(), 1.5);
        assert_eq!(Cue::TextRecognized.volume(), 0.7);
        assert_eq!(Cue::Action.delay(), std::time::Duration::ZERO);
        assert!(Cue::Shutter(ShutterSound::Classic).delay() > std::time::Duration::ZERO);
    }

    #[test]
    fn the_classic_shutter_decodes() {
        let clip = clip(ShutterSound::Classic).unwrap();
        assert!(clip.channels > 0 && clip.rate > 0);
        assert!(clip.samples.iter().any(|sample| sample.abs() > 0.01));
    }

    #[test]
    fn the_classic_shutter_starts_on_its_click() {
        let whole = decoded(CUE).unwrap();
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

    #[cfg(target_os = "linux")]
    fn theme_file(dir: &std::path::Path, path: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path = dir.join("sounds").join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_system_default_follows_the_theme_chain() {
        let home = tempfile::tempdir().unwrap();
        let system = tempfile::tempdir().unwrap();
        let dirs = [home.path().to_owned(), system.path().to_owned()];
        theme_file(
            home.path(),
            "mine/index.theme",
            b"[Sound Theme]\nName=Mine\nInherits=parent\n",
        );
        let parent_shutter = theme_file(system.path(), "parent/stereo/camera-shutter.oga", b"x");
        let parent = theme_file(system.path(), "parent/stereo/screen-capture.oga", b"x");
        let fallback = theme_file(system.path(), "freedesktop/stereo/screen-capture.oga", b"x");
        let fallback_shutter = theme_file(system.path(), "freedesktop/camera-shutter.ogg", b"x");
        assert_eq!(
            sound_theme::chain(&dirs, Some("mine")),
            ["mine", "parent", "freedesktop"]
        );
        assert_eq!(
            sound_theme::candidates(&dirs, Some("mine")),
            [
                parent,
                fallback.clone(),
                parent_shutter,
                fallback_shutter.clone()
            ]
        );
        // No theme, a missing one, or a name that is not one folder: the
        // freedesktop theme alone.
        for theme in [None, Some("missing"), Some("../parent"), Some("")] {
            assert_eq!(
                sound_theme::candidates(&dirs, theme),
                [fallback.clone(), fallback_shutter.clone()],
                "{theme:?}"
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_theme_chain_survives_a_loop() {
        let dir = tempfile::tempdir().unwrap();
        let dirs = [dir.path().to_owned()];
        theme_file(
            dir.path(),
            "a/index.theme",
            b"[Sound Theme]\nInherits=b, freedesktop\n",
        );
        theme_file(dir.path(), "b/index.theme", b"[Sound Theme]\nInherits=a\n");
        assert_eq!(
            sound_theme::chain(&dirs, Some("a")),
            ["a", "b", "freedesktop"]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_system_default_plays_the_theme_sound_not_the_cue() {
        let dir = tempfile::tempdir().unwrap();
        let dirs = [dir.path().to_owned()];
        assert!(sound_theme::load(&dirs, None).is_none());
        // A file that does not decode is passed over for the next one.
        theme_file(
            dir.path(),
            "freedesktop/stereo/screen-capture.oga",
            b"not audio",
        );
        theme_file(
            dir.path(),
            "freedesktop/stereo/camera-shutter.oga",
            include_bytes!("../../assets/sounds/start-recording.ogg"),
        );
        let clip = sound_theme::load(&dirs, None).unwrap();
        assert!(clip.channels > 0 && clip.rate > 0);
        assert!(clip.samples.iter().any(|sample| sample.abs() > 0.01));
        assert_ne!(clip.samples, cue().unwrap().samples);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_system_default_follows_theme_changes_while_cap_runs() {
        let dir = tempfile::tempdir().unwrap();
        let dirs = [dir.path().to_owned()];
        let start = include_bytes!("../../assets/sounds/start-recording.ogg");
        let stop = include_bytes!("../../assets/sounds/stop-recording.ogg");
        // Nothing found yet: looked up again on the next refresh.
        assert!(sound_theme::refresh_in(&dirs, Some("mine".into())).is_none());
        theme_file(dir.path(), "mine/stereo/screen-capture.oga", start);
        let first = sound_theme::refresh_in(&dirs, Some("mine".into())).unwrap();
        assert_eq!(
            sound_theme::system_shutter().unwrap().samples,
            first.samples
        );
        // Another theme chosen: its sound replaces the cached one.
        theme_file(dir.path(), "other/stereo/screen-capture.oga", stop);
        let second = sound_theme::refresh_in(&dirs, Some("other".into())).unwrap();
        assert_ne!(first.samples, second.samples);
        assert_eq!(
            sound_theme::system_shutter().unwrap().samples,
            second.samples
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_desktop_settings_parse() {
        assert_eq!(
            sound_theme::gsettings_string("'Yaru'\n").as_deref(),
            Some("Yaru")
        );
        assert_eq!(sound_theme::gsettings_string("''\n"), None);
        assert_eq!(sound_theme::gsettings_string(""), None);
        let kdeglobals = "[General]\nTheme=wrong\n[Sounds]\nEnable=true\nTheme = ocean\n";
        assert_eq!(
            sound_theme::ini_value(kdeglobals, "Sounds", "Theme").as_deref(),
            Some("ocean")
        );
        assert_eq!(
            sound_theme::ini_value(kdeglobals, "Sounds", "Missing"),
            None
        );
    }

    #[test]
    fn only_system_default_leaves_the_shutter_to_the_desktop() {
        assert!(left_to_desktop(true, ShutterSound::SystemDefault));
        for sound in [
            ShutterSound::Classic,
            ShutterSound::Pop,
            ShutterSound::Subtle,
            ShutterSound::EightBit,
        ] {
            assert!(!left_to_desktop(true, sound), "{sound:?}");
        }
        assert!(!left_to_desktop(false, ShutterSound::SystemDefault));
    }

    #[test]
    fn file_backed_sounds_have_no_samples() {
        assert!(samples(ShutterSound::Classic).is_none());
        assert!(samples(ShutterSound::SystemDefault).is_none());
    }
}
