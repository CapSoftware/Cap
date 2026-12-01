//! The backup microphone: recorded beside the note's own microphone, kept in
//! its own file, and taken for the note's microphone track (and so its
//! words) only while the note's own one is failing by the rules that judge
//! it alone: it stopped, it sends exact zeros where they mean it is cut off,
//! it has been silent for two minutes, or it never opened. One track goes to
//! the transcriber, so the two microphones hearing one voice never give the
//! same words twice.

use std::collections::VecDeque;

use super::*;

pub(super) const STEM: &str = cap_meetings::library::BACKUP_AUDIO_STEM;
/// The backup's last stretch kept in memory: more than the two minutes the
/// silence rule waits, so the words of all of it can be found again.
const RING_SAMPLES: usize = RATE as usize * 180;
/// The note's own microphone's last stretch, so a hand-back fills the time
/// the backup stopped before it.
const OWN_RING_SAMPLES: usize = RATE as usize * 10;
/// No click at a switch.
const RAMP_SAMPLES: usize = RATE as usize / 100;
/// The note's own microphone is taken back once it has been well this
/// long, as long as its health line lingers.
const RETURN_AFTER: Duration = Duration::from_secs(3);
/// The segmenter's post roll: the note's own microphone's last words end
/// at most this long after its last sound.
const AFTER_LAST_SOUND: u64 = RATE as u64 * 240 / 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pick {
    Primary,
    Backup,
}

/// Which microphone the note's track is taken from next: the backup only
/// while the note's own one is failing and the backup is well; back once
/// the own one has been well for [`RETURN_AFTER`] and has carried a real
/// signal since it failed (one moved onto an input that sends only zeros or
/// a noise floor has not come back). When both fail, the own one, as with no
/// backup.
fn choose(
    pick: Pick,
    primary: &SourceHealth,
    primary_heard: bool,
    backup: &SourceHealth,
    ok_since: &mut Option<Instant>,
    now: Instant,
) -> Pick {
    let primary_failing = matches!(primary, SourceHealth::Error(_) | SourceHealth::Silent);
    let backup_well = *backup == SourceHealth::Ok;
    match pick {
        Pick::Primary => {
            *ok_since = None;
            if primary_failing && backup_well {
                Pick::Backup
            } else {
                Pick::Primary
            }
        }
        Pick::Backup if !backup_well => {
            *ok_since = None;
            Pick::Primary
        }
        Pick::Backup => {
            if *primary != SourceHealth::Ok || !primary_heard {
                *ok_since = None;
                return Pick::Backup;
            }
            let since = *ok_since.get_or_insert(now);
            if now.duration_since(since) >= RETURN_AFTER {
                *ok_since = None;
                Pick::Primary
            } else {
                Pick::Backup
            }
        }
    }
}

/// One microphone's audio on the meeting's 16 kHz timeline, judged on its
/// own.
struct Lane {
    aligner: Aligner,
    resampler: Option<SpeechResampler>,
    decoded: Vec<f32>,
    mono: Vec<f32>,
    out: Vec<f32>,
    started: Instant,
    last_data: Option<Instant>,
    last_sound: Instant,
    /// Where (this recording's samples) its last audio with any sound ends.
    sound_end: u64,
    /// Where its last audio loud enough to be a real signal ends (a live
    /// room or speech, not an input's noise floor).
    loud_end: u64,
    loud: bool,
    zeros_from: Arc<MicZeros>,
    zeros: (u64, bool),
    last_nonzero: Instant,
    failed: Option<HealthIssue>,
}

impl Lane {
    fn new(zeros_from: Arc<MicZeros>, failed: Option<HealthIssue>) -> Self {
        let now = Instant::now();
        Self {
            aligner: Aligner::default(),
            resampler: None,
            decoded: Vec::new(),
            mono: Vec::new(),
            out: Vec::new(),
            started: now,
            last_data: None,
            last_sound: now,
            sound_end: 0,
            loud_end: 0,
            loud: false,
            zeros_from,
            zeros: (0, false),
            last_nonzero: now,
            failed,
        }
    }

    /// Places a batch on the timeline; its samples are then in `out`, from
    /// the returned position.
    fn ingest(
        &mut self,
        data: &[u8],
        format: cpal::SampleFormat,
        channels: u16,
        sample_rate: u32,
        start_secs: f64,
        zeroed: bool,
    ) -> Option<u64> {
        let sound = self.decode(data, format, channels, zeroed)?;
        self.place(sample_rate, start_secs, sound)
    }

    /// Decodes a batch into `mono` at its own rate; whether it has sound.
    fn decode(
        &mut self,
        data: &[u8],
        format: cpal::SampleFormat,
        channels: u16,
        zeroed: bool,
    ) -> Option<bool> {
        self.decoded.clear();
        if !decode_interleaved(data, format, &mut self.decoded) {
            return None;
        }
        self.mono.clear();
        downmix_interleaved(&self.decoded, usize::from(channels.max(1)), &mut self.mono);
        if zeroed {
            self.mono.fill(0.0);
        }
        if self.mono.is_empty() {
            return None;
        }
        let now = Instant::now();
        self.last_data = Some(now);
        if self.mono.iter().any(|x| *x != 0.0) {
            self.last_nonzero = now;
        }
        let sound = self.mono.iter().any(|x| x.abs() > SOUND_PEAK);
        if sound {
            self.last_sound = now;
        }
        let peak = self.mono.iter().fold(0f32, |peak, x| peak.max(x.abs()));
        let rms = (self.mono.iter().map(|x| x * x).sum::<f32>() / self.mono.len() as f32).sqrt();
        self.loud = SignalFrame::new(rms, peak).loud();
        Some(sound)
    }

    /// Places the decoded batch on the timeline.
    fn place(&mut self, sample_rate: u32, start_secs: f64, sound: bool) -> Option<u64> {
        let rate = sample_rate.max(1);
        self.out.clear();
        if self
            .resampler
            .as_ref()
            .is_none_or(|r| r.input_rate() != rate)
        {
            if let Some(mut previous) = self.resampler.take() {
                previous.flush(&mut self.out);
            }
            self.resampler = Some(SpeechResampler::new(rate));
        }
        if let Some(resampler) = self.resampler.as_mut() {
            resampler.process(&self.mono, &mut self.out);
        }
        if self.out.is_empty() {
            return None;
        }
        let base = self.aligner.written();
        let placement = self
            .aligner
            .place(timeline::seconds_to_samples(start_secs), self.out.len());
        self.out.drain(..placement.skip.min(self.out.len()));
        let at = base + placement.pad;
        if sound {
            self.sound_end = at + self.out.len() as u64;
        }
        if self.loud {
            self.loud_end = at + self.out.len() as u64;
        }
        Some(at)
    }

    fn health(&mut self, now: Instant) -> SourceHealth {
        if let Some(issue) = &self.failed {
            return SourceHealth::Error(issue.clone());
        }
        let (started, last_data, last_sound) = (self.started, self.last_data, self.last_sound);
        judge(now, started, last_data, last_sound, true, || {
            self.cut_off(now)
        })
    }

    /// As [`SourceWorker::cut_off`], with this microphone's own answer.
    fn cut_off(&mut self, now: Instant) -> bool {
        let zeros = self.zeros_from.get();
        if zeros != self.zeros {
            self.zeros = zeros;
            self.last_nonzero = now;
        }
        self.zeros.1 && now.duration_since(self.last_nonzero) >= ZEROS_AFTER
    }
}

struct Ring {
    start: u64,
    samples: VecDeque<i16>,
    cap: usize,
}

impl Default for Ring {
    fn default() -> Self {
        Self::new(RING_SAMPLES)
    }
}

impl Ring {
    fn new(cap: usize) -> Self {
        Self {
            start: 0,
            // Room for a batch past the cap before it is trimmed: it never
            // grows (and doubles) past this.
            samples: VecDeque::with_capacity(cap + RATE as usize),
            cap,
        }
    }

    fn end(&self) -> u64 {
        self.start + self.samples.len() as u64
    }

    fn push(&mut self, at: u64, samples: &[f32]) {
        let mut samples = samples;
        if self.samples.is_empty() {
            self.start = at;
        } else if at > self.end() {
            let gap = at - self.end();
            if gap > MAX_PAD_SAMPLES {
                self.samples.clear();
                self.start = at;
            } else {
                self.samples.extend(std::iter::repeat_n(0, gap as usize));
            }
        } else if at < self.end() {
            let skip = ((self.end() - at) as usize).min(samples.len());
            samples = &samples[skip..];
        }
        self.samples.extend(
            samples
                .iter()
                .map(|s| (s.clamp(-1.0, 1.0) * 32_767.0) as i16),
        );
        let over = self.samples.len().saturating_sub(self.cap);
        if over > 0 {
            self.samples.drain(..over);
            self.start += over as u64;
        }
    }

    fn read(&self, from: u64, to: u64) -> (u64, Vec<f32>) {
        let from = from.max(self.start);
        let to = to.min(self.end());
        if to <= from {
            return (from, Vec::new());
        }
        let range = (from - self.start) as usize..(to - self.start) as usize;
        (
            from,
            self.samples
                .range(range)
                .map(|s| f32::from(*s) / 32_768.0)
                .collect(),
        )
    }
}

/// The backup's own file. A failed write ends it for this recording (the
/// note's track never depends on it); a clock jump goes on in a new part.
struct BackupFile {
    path_for: Option<(PathBuf, String)>,
    offset: u64,
    writer: Option<OpusOggWriter>,
    written: u64,
    parts: u32,
    failed: bool,
}

impl BackupFile {
    fn write(&mut self, at: u64, samples: &[f32], events: &flume::Sender<CaptureEvent>) {
        if self.failed {
            return;
        }
        let Some((dir, suffix)) = self.path_for.clone() else {
            return;
        };
        if self.writer.is_some() && at > self.written + MAX_PAD_SAMPLES {
            self.close();
            self.parts += 1;
        }
        if self.writer.is_none() {
            let suffix = match self.parts {
                0 => suffix,
                n => format!("{suffix}.r{n}"),
            };
            let path = dir.join(backup_file_name(&suffix));
            match OpusOggWriter::create(&path) {
                Ok(writer) => {
                    if self.parts > 0 {
                        self.written = at;
                        let _ = events.send(CaptureEvent::BackupPart {
                            path,
                            offset_samples: self.offset + at,
                        });
                    }
                    self.writer = Some(writer);
                }
                Err(error) => {
                    tracing::warn!(%error, "could not create the backup microphone's file");
                    self.failed = true;
                    return;
                }
            }
        }
        let Some(writer) = self.writer.as_mut() else {
            return;
        };
        let mut result = Ok(());
        if at > self.written {
            let silence = vec![0.0f32; RATE as usize];
            let mut left = at - self.written;
            while left > 0 && result.is_ok() {
                let n = left.min(silence.len() as u64) as usize;
                result = writer.write(&silence[..n]);
                left -= n as u64;
            }
        }
        let skip = (self.written.saturating_sub(at) as usize).min(samples.len());
        if result.is_ok() {
            result = writer.write(&samples[skip..]);
        }
        match result {
            Ok(()) => self.written = self.written.max(at + samples.len() as u64),
            Err(error) => {
                tracing::warn!(%error, "the backup microphone's file stopped");
                self.close();
                self.failed = true;
            }
        }
    }

    /// Its file holds the audio up to `end` (this recording's samples).
    fn holds(&self, end: u64) -> bool {
        self.path_for.is_some() && self.parts == 0 && !self.failed && self.written >= end
    }

    fn close(&mut self) {
        if let Some(mut writer) = self.writer.take()
            && let Err(error) = writer.finish()
        {
            tracing::warn!(%error, "the backup microphone's file did not finish cleanly");
        }
    }
}

/// Debug builds: `CAP_GPUI_MEETING_BACKUP_FAULT=<lane>:<kind>@<from_ms>[-<to_ms>]`
/// (`;` between several; lane `primary` or `backup`, kind `stall` or
/// `zeros`) drops or zeroes that microphone's audio from that long after
/// the start, to prove the switch on test machines.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Fault {
    backup: bool,
    zeros: bool,
    from: Duration,
    to: Option<Duration>,
}

fn faults() -> Vec<Fault> {
    if !cfg!(debug_assertions) {
        return Vec::new();
    }
    std::env::var("CAP_GPUI_MEETING_BACKUP_FAULT")
        .map(|value| parse_faults(&value))
        .unwrap_or_default()
}

fn parse_faults(value: &str) -> Vec<Fault> {
    value
        .split(';')
        .filter_map(|entry| {
            let (lane, rest) = entry.trim().split_once(':')?;
            let (kind, window) = rest.split_once('@')?;
            let (from, to) = match window.split_once('-') {
                Some((from, to)) => (from, Some(to)),
                None => (window, None),
            };
            let ms = |v: &str| v.trim().parse::<u64>().ok().map(Duration::from_millis);
            Some(Fault {
                backup: match lane.trim() {
                    "primary" => false,
                    "backup" => true,
                    _ => return None,
                },
                zeros: match kind.trim() {
                    "stall" => false,
                    "zeros" => true,
                    _ => return None,
                },
                from: ms(from)?,
                to: match to {
                    Some(to) => Some(ms(to)?),
                    None => None,
                },
            })
        })
        .collect()
}

enum Msg {
    Primary(MicrophoneSamples),
    PrimaryRaw(RawBatch),
    PrimaryGone,
    Backup(MicrophoneSamples),
    BackupGone,
    Stop,
}

struct Pair {
    out: SourceWorker,
    primary: Lane,
    backup: Lane,
    file: BackupFile,
    ring: Ring,
    own: Ring,
    pick: Pick,
    ok_since: Option<Instant>,
    taken_at: u64,
    /// Where the track stood when it last came back from the backup: words
    /// before it were already taken, so a later takeover never looks there.
    returned_at: u64,
    ramp: usize,
    backup_health: SourceHealth,
    spans: BackupSpans,
    fill_pending: Arc<std::sync::atomic::AtomicUsize>,
    /// Words found again in the backup for the stretch before a switch,
    /// waiting for room in the transcriber's queue.
    fill: VecDeque<SegmentJob>,
    /// Whether a switch also finds again the words of the stretch before it
    /// (after the note's own microphone went silent or was cut off). Off in
    /// the app: the backup's words reach the transcript from the switch on,
    /// through the track like any microphone's.
    find_again: bool,
    faults: Vec<Fault>,
}

pub(super) fn spawn(
    shared: Shared,
    primary: Result<MicInput, HealthIssue>,
    backup: BackupInput,
) -> SourceThread {
    let (stop_tx, stop_rx) = flume::bounded::<()>(1);
    let counters = Arc::new(SourceCounters::default());
    let thread = std::thread::Builder::new()
        .name("cap-meeting-mic".into())
        .spawn({
            let counters = counters.clone();
            move || {
                crate::transcription::lower_thread_priority();
                let (input, failed) = match primary {
                    Ok(MicInput::Feed(rx)) => (Some(SourceInput::Mic(rx)), None),
                    Ok(MicInput::Raw(rx)) => (Some(SourceInput::Raw(rx)), None),
                    Err(issue) => (None, Some(issue)),
                };
                let mut pair = Pair::new(shared, counters, failed, backup.zeros, backup.spans);
                pair.fill_pending = backup.fill_pending;
                pair.run(input, backup.input, stop_rx);
                pair.finish()
            }
        })
        .ok();
    SourceThread {
        stop: Some(stop_tx),
        thread,
        counters,
    }
}

impl Pair {
    fn new(
        shared: Shared,
        counters: Arc<SourceCounters>,
        failed: Option<HealthIssue>,
        backup_zeros: Arc<MicZeros>,
        spans: BackupSpans,
    ) -> Self {
        let primary = Lane::new(shared.mic_zeros.clone(), failed);
        let file = BackupFile {
            path_for: shared
                .audio_dir
                .clone()
                .map(|dir| (dir, shared.suffix.clone())),
            offset: shared.offset,
            writer: None,
            written: 0,
            parts: 0,
            failed: false,
        };
        Self {
            out: SourceWorker::new(Source::Mic, shared, counters),
            primary,
            backup: Lane::new(backup_zeros, None),
            file,
            ring: Ring::default(),
            own: Ring::new(OWN_RING_SAMPLES),
            pick: Pick::Primary,
            ok_since: None,
            taken_at: 0,
            returned_at: 0,
            ramp: 0,
            backup_health: SourceHealth::Off,
            spans,
            fill_pending: Arc::default(),
            fill: VecDeque::new(),
            find_again: false,
            faults: faults(),
        }
    }

    fn run(
        &mut self,
        primary: Option<SourceInput>,
        backup: flume::Receiver<MicrophoneSamples>,
        stop: flume::Receiver<()>,
    ) {
        let mut primary = primary;
        let mut backup = Some(backup);
        self.tick(Instant::now());
        loop {
            let mut wait = flume::Selector::new().recv(&stop, |_| Msg::Stop);
            match &primary {
                Some(SourceInput::Mic(rx)) => {
                    wait = wait.recv(rx, |r| r.map_or(Msg::PrimaryGone, Msg::Primary));
                }
                Some(SourceInput::Raw(rx)) => {
                    wait = wait.recv(rx, |r| r.map_or(Msg::PrimaryGone, Msg::PrimaryRaw));
                }
                Some(SourceInput::System(_)) | None => {}
            }
            if let Some(rx) = &backup {
                wait = wait.recv(rx, |r| r.map_or(Msg::BackupGone, Msg::Backup));
            }
            match wait.wait_timeout(Duration::from_secs(1)) {
                Ok(Msg::Stop) => break,
                Ok(Msg::Primary(batch)) => {
                    let start_secs = batch
                        .timestamp
                        .signed_duration_since_secs(self.out.shared.origin);
                    self.on_primary(
                        &batch.data,
                        batch.format,
                        batch.channels,
                        batch.sample_rate,
                        start_secs,
                    );
                }
                Ok(Msg::PrimaryRaw(batch)) => {
                    let origin = self.out.shared.origin.instant();
                    let start_secs = match batch.captured.checked_duration_since(origin) {
                        Some(after) => after.as_secs_f64(),
                        None => -origin
                            .saturating_duration_since(batch.captured)
                            .as_secs_f64(),
                    };
                    self.on_primary(
                        &batch.data,
                        batch.format,
                        batch.channels,
                        batch.sample_rate,
                        start_secs,
                    );
                }
                Ok(Msg::PrimaryGone) => primary = None,
                Ok(Msg::Backup(batch)) => {
                    let start_secs = batch
                        .timestamp
                        .signed_duration_since_secs(self.out.shared.origin);
                    if self.backup.last_data.is_none() {
                        tracing::info!(
                            at_secs = start_secs,
                            "the backup microphone's first sample"
                        );
                    }
                    let zeroed = self.fault(true);
                    if zeroed != Some(false)
                        && let Some(at) = self.backup.ingest(
                            &batch.data,
                            batch.format,
                            batch.channels,
                            batch.sample_rate,
                            start_secs,
                            zeroed == Some(true),
                        )
                    {
                        let samples = std::mem::take(&mut self.backup.out);
                        self.on_backup(at, &samples);
                        self.backup.out = samples;
                    }
                }
                Ok(Msg::BackupGone) => {
                    // Its feed closed (it stepped aside, or the note ends):
                    // the track goes back now, not after the stall rule.
                    backup = None;
                    self.backup.failed = Some(HealthIssue::NoCallbacks);
                }
                Err(_) => {}
            }
            self.tick(Instant::now());
        }
    }

    /// Debug builds: whether a fault drops (`Some(false)`) or zeroes
    /// (`Some(true)`) this microphone's audio now.
    fn fault(&self, backup: bool) -> Option<bool> {
        if self.faults.is_empty() {
            return None;
        }
        let at = self.out.started.elapsed();
        let active =
            |f: &&Fault| f.backup == backup && at >= f.from && f.to.is_none_or(|to| at < to);
        match self.faults.iter().find(active) {
            Some(fault) if fault.zeros => Some(true),
            Some(_) => Some(false),
            None => None,
        }
    }

    fn on_primary(
        &mut self,
        data: &[u8],
        format: cpal::SampleFormat,
        channels: u16,
        sample_rate: u32,
        start_secs: f64,
    ) {
        self.out.counters.batches.fetch_add(1, Ordering::Relaxed);
        let zeroed = self.fault(false);
        if zeroed == Some(false) {
            return;
        }
        let Some(sound) = self
            .primary
            .decode(data, format, channels, zeroed == Some(true))
        else {
            return;
        };
        self.judge_signal(sample_rate.max(1), start_secs, sound);
        let Some(at) = self.primary.place(sample_rate, start_secs, sound) else {
            return;
        };
        let samples = std::mem::take(&mut self.primary.out);
        self.on_primary_placed(at, &samples);
        self.primary.out = samples;
    }

    /// The note's own microphone is what a lid move judges and what clears
    /// the lid line, whichever microphone the track is taken from: the
    /// primary's audio at its own rate, as the one-microphone capture does.
    fn judge_signal(&mut self, rate: u32, start_secs: f64, sound: bool) {
        if sound {
            self.out.mark(&self.out.counters.sound_at_ms);
        }
        let origin = self.out.shared.origin.instant();
        if let Some((input, alive)) = self.out.signal.push(
            &self.out.shared.mic_signal,
            origin,
            rate,
            start_secs,
            &self.primary.mono,
        ) {
            let _ = self
                .out
                .shared
                .events
                .send(CaptureEvent::MicSignal { input, alive });
        }
    }

    fn on_primary_placed(&mut self, at: u64, samples: &[f32]) {
        self.own.push(at, samples);
        self.out.mark(&self.out.counters.real_at_ms);
        if self.pick == Pick::Primary {
            self.emit(at, samples);
        }
    }

    fn on_backup(&mut self, at: u64, samples: &[f32]) {
        self.file.write(at, samples, &self.out.shared.events);
        self.ring.push(at, samples);
        if self.pick == Pick::Backup {
            self.emit(at, samples);
        }
    }

    /// Writes the picked microphone's audio into the note's track where the
    /// track stands: what it sent before that is already in the track.
    fn emit(&mut self, at: u64, samples: &[f32]) {
        let written = self.out.aligner.written();
        let skip = (written.saturating_sub(at) as usize).min(samples.len());
        let samples = &samples[skip..];
        if samples.is_empty() {
            return;
        }
        let at = at.max(written);
        let mut out = std::mem::take(&mut self.out.out);
        out.clear();
        out.extend_from_slice(samples);
        if self.ramp > 0 {
            for (n, sample) in out.iter_mut().take(self.ramp).enumerate() {
                let done = RAMP_SAMPLES - self.ramp + n;
                *sample *= done as f32 / RAMP_SAMPLES as f32;
            }
            self.ramp = self.ramp.saturating_sub(out.len());
        }
        let now = Instant::now();
        self.out.last_data = Some(now);
        if out.iter().any(|x| x.abs() > SOUND_PEAK) {
            self.out.last_sound = now;
        }
        self.out.out = out;
        self.out.place(at as i64);
        self.out.publish_stats();
        let level = self.out.level.push(&self.out.out);
        let due = self.out.last_level_sent.is_none_or(|(sent, value)| {
            now.duration_since(sent) >= LEVEL_INTERVAL && (value - level).abs() > 0.005
        });
        if due {
            self.out.last_level_sent = Some((now, level));
            let _ = self.out.shared.events.send(CaptureEvent::Level {
                source: Source::Mic,
                level,
            });
        }
    }

    fn tick(&mut self, now: Instant) {
        let primary = self.primary.health(now);
        if self.out.health != primary
            && !matches!(self.out.health, SourceHealth::Error(HealthIssue::Failed(_)))
        {
            self.out.set_health(primary.clone());
        }
        let backup = self.backup.health(now);
        // A backup sending only zeros, now and over the stretch it would
        // fill, has nothing to fill with.
        let usable = if backup == SourceHealth::Ok
            && now.duration_since(self.backup.last_sound) > ZEROS_AFTER
            && self.backup.sound_end <= self.fill_from(self.out.aligner.written())
        {
            SourceHealth::Silent
        } else {
            backup.clone()
        };
        // Back only on a real signal: an input's floor (a cable's dither
        // after a move, a dead input) peaks over the sound line now and then.
        let heard = self.primary.loud_end > self.taken_at;
        // The sound test decides only whether the backup takes over: once
        // covering it stays while its rules say it is well (a gate between
        // words is not a failure).
        let backup_now = match self.pick {
            Pick::Primary => &usable,
            Pick::Backup => &backup,
        };
        let next = choose(
            self.pick,
            &primary,
            heard,
            backup_now,
            &mut self.ok_since,
            now,
        );
        let changed = next != self.pick || backup != self.backup_health;
        self.backup_health = backup;
        match (self.pick, next) {
            (Pick::Primary, Pick::Backup) => self.to_backup(),
            (Pick::Backup, Pick::Primary) => self.to_primary(),
            _ if changed => self.tell(self.out.aligner.written()),
            _ => {}
        }
        self.send_fill();
    }

    /// The note's track goes on from the backup. A stalled own microphone
    /// left the track where it stopped, so the backup's kept audio fills it
    /// from there. One that went silent or cut off kept writing its silence:
    /// the words the backup heard after its last sound are found again and
    /// sent on their own.
    fn to_backup(&mut self) {
        let written = self.out.aligner.written();
        let from = if self.find_again {
            self.fill_from(written)
        } else {
            written
        };
        self.taken_at = self.primary.aligner.written();
        let offset = self.out.shared.offset;
        // What the ring no longer holds is only in the backup's file.
        let held_from = if self.ring.samples.is_empty() {
            written
        } else {
            self.ring.start
        };
        let fill_end = written.max(held_from);
        if let Ok(mut spans) = self.spans.lock() {
            spans.via.push((offset + from, u64::MAX));
            if from < fill_end {
                spans.fill.push((offset + from, offset + fill_end));
            }
        }
        if held_from > from {
            self.ledger(from, held_from - from, true);
        }
        if from < written {
            self.find_words(from.max(held_from), written);
        }
        tracing::info!(
            from_ms = timeline::samples_to_ms(offset + from),
            at_ms = timeline::samples_to_ms(offset + written),
            "the note's microphone track is taken from the backup microphone"
        );
        self.pick = Pick::Backup;
        self.ramp = RAMP_SAMPLES;
        let (at, kept) = self.ring.read(written, self.ring.end());
        if !kept.is_empty() {
            self.emit(at, &kept);
        }
        self.tell(from);
    }

    /// Where the words to find again in the backup start: after the note's
    /// own microphone's last sound (all of it, when it never sounded), and
    /// never before the track last came back from the backup.
    fn fill_from(&self, written: u64) -> u64 {
        match self.primary.sound_end {
            0 => 0,
            end => (end + AFTER_LAST_SOUND).min(written),
        }
        .max(self.returned_at.min(written))
    }

    fn to_primary(&mut self) {
        let written = self.out.aligner.written();
        let offset = self.out.shared.offset;
        if let Ok(mut spans) = self.spans.lock()
            && let Some(last) = spans.via.last_mut()
            && last.1 == u64::MAX
        {
            last.1 = offset + written;
        }
        tracing::info!(
            at_ms = timeline::samples_to_ms(offset + written),
            "the note's microphone track is taken from the note's own microphone again"
        );
        self.returned_at = written;
        self.pick = Pick::Primary;
        self.ramp = RAMP_SAMPLES;
        // Its audio since the backup's last is in its own ring.
        let (at, kept) = self.own.read(written, self.own.end());
        if !kept.is_empty() {
            self.emit(at, &kept);
        }
        self.tell(written);
    }

    fn tell(&self, at: u64) {
        let _ = self.out.shared.events.send(CaptureEvent::Backup {
            in_use: self.pick == Pick::Backup,
            health: self.backup_health.clone(),
            at_sample: self.out.shared.offset + at,
        });
    }

    fn find_words(&mut self, from: u64, to: u64) {
        let (at, samples) = self.ring.read(from, to);
        if samples.is_empty() {
            return;
        }
        let mut segmenter = Segmenter::new(SegmenterConfig::microphone());
        let mut found = segmenter.push(at, &samples);
        found.extend(segmenter.flush());
        for segment in found {
            self.out
                .counters
                .speech_ms
                .fetch_add(segment.speech_ms, Ordering::Relaxed);
            let _ = self.out.shared.events.send(CaptureEvent::Speech {
                source: Source::Mic,
                ms: segment.speech_ms,
            });
            self.fill.push_back(SegmentJob {
                source: Source::Mic,
                start_sample: self.out.shared.offset + segment.start_sample,
                samples: segment.samples,
                speech_ms: segment.speech_ms,
            });
        }
    }

    /// A stretch of the backup's file the transcriber gets from the ledger
    /// (a fill gap is repaired from that file): a segment, or a stretch whose
    /// speech is found again at the repair.
    fn ledger(&self, start: u64, len: u64, find_speech: bool) {
        let _ = self.out.shared.missed.send(super::super::engine::Missed {
            source: Source::Mic,
            start_sample: self.out.shared.offset + start,
            len,
            find_speech,
        });
    }

    fn send_fill(&mut self) {
        while let Some(job) = self.fill.pop_front() {
            match self.out.shared.segments.try_send(job) {
                Ok(()) => {}
                Err(flume::TrySendError::Full(job)) => {
                    self.fill.push_front(job);
                    return;
                }
                Err(flume::TrySendError::Disconnected(_)) => {
                    self.fill.clear();
                    return;
                }
            }
        }
    }

    fn finish(mut self) -> SourceSummary {
        self.file.close();
        // Stop never waits on the transcriber: what it has not taken goes
        // in the ledger, repaired from the backup's file, when that file
        // holds it; otherwise its samples wait for the transcriber off this
        // thread.
        let mut unsaved = Vec::new();
        for job in std::mem::take(&mut self.fill) {
            let start = job.start_sample - self.out.shared.offset;
            let end = start + job.samples.len() as u64;
            if self.file.holds(end) {
                self.ledger(start, job.samples.len() as u64, false);
            } else {
                unsaved.push(job);
            }
        }
        if !unsaved.is_empty() {
            // The engine's final pass waits until each has been handed over.
            let pending = self.fill_pending.clone();
            pending.fetch_add(unsaved.len(), Ordering::AcqRel);
            let segments = self.out.shared.segments.clone();
            let sent = std::thread::Builder::new()
                .name("cap-meeting-backup-fill".into())
                .spawn({
                    let pending = pending.clone();
                    move || {
                        for job in unsaved {
                            let _ = segments.send(job);
                            pending.fetch_sub(1, Ordering::AcqRel);
                        }
                    }
                });
            if sent.is_err() {
                pending.store(0, Ordering::Release);
            }
        }
        self.out.finish()
    }
}

#[cfg(test)]
mod tests;
