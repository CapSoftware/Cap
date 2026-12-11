use super::{SegmentCompletedEvent, SegmentMediaType, queue::UploadState};
use std::{
    sync::Mutex,
    time::{Duration, SystemTime},
};
use tokio::time::Instant;

const SAMPLE_INTERVAL: Duration = Duration::from_secs(10);
const MAX_SEGMENT_GAP: Duration = Duration::from_secs(6);
const MAX_AGE: Duration = Duration::from_secs(5 * 60);
const MIN_BACKLOG: u32 = 3;
const MIN_WIDTH: u32 = crate::store::INSTANT_RESOLUTION_TIERS[0].0;

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Suggestion {
    at: SystemTime,
    pub(crate) resolution: u32,
    server: String,
    owner: String,
}

#[derive(Clone)]
pub(crate) struct ResolutionChoice {
    prompt: Suggestion,
    use_lower: bool,
}

impl ResolutionChoice {
    fn validate(&self, auth: &crate::store::AuthSnapshot) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.prompt.matches_account(auth),
            "The account or server changed. Start the recording again."
        );
        Ok(())
    }

    pub(crate) fn resolution(
        &self,
        auth: &crate::store::AuthSnapshot,
    ) -> anyhow::Result<Option<u32>> {
        self.validate(auth)?;
        Ok(self.use_lower.then_some(self.prompt.resolution))
    }
}

static RECENT: Mutex<Option<Suggestion>> = Mutex::new(None);

impl Suggestion {
    fn fresh(&self, now: SystemTime) -> bool {
        now.duration_since(self.at).is_ok_and(|age| age < MAX_AGE)
    }

    pub(crate) fn still_recommended(&self) -> bool {
        self.fresh(SystemTime::now())
            && RECENT
                .lock()
                .is_ok_and(|recent| recent.as_ref() == Some(self))
    }

    pub(crate) fn matches_account(&self, auth: &crate::store::AuthSnapshot) -> bool {
        auth.signed_in()
            && auth.user_id.as_deref() == Some(self.owner.as_str())
            && crate::auth::normalize_server_url(&auth.server_url) == self.server
    }

    pub(crate) fn choose(self, use_lower: bool) -> ResolutionChoice {
        self.dismiss();
        ResolutionChoice {
            prompt: self,
            use_lower,
        }
    }

    fn dismiss(&self) {
        if let Ok(mut recent) = RECENT.lock()
            && recent.as_ref() == Some(self)
        {
            *recent = None;
        }
    }
}

pub(crate) fn recent_suggestion(account: &crate::auth::UploadRequestContext) -> Option<Suggestion> {
    let recent = RECENT.lock().ok()?;
    let suggestion = recent.as_ref()?;
    (suggestion.fresh(SystemTime::now())
        && account.matches_identity(&suggestion.server, &suggestion.owner))
    .then(|| suggestion.clone())
}

fn effective_width((width, height): (u32, u32)) -> u32 {
    let long = width.max(height);
    let short = width.min(height);
    long.min(short.saturating_mul(16).div_ceil(9))
}

fn lower_resolution(width: u32, ratio: f64) -> Option<u32> {
    if width <= MIN_WIDTH {
        return None;
    }
    let budget = f64::from(width).powi(2) * ratio * 0.9;
    Some(
        crate::store::INSTANT_RESOLUTION_TIERS
            .iter()
            .rev()
            .map(|&(tier, _, _)| tier)
            .find(|&tier| tier < width && f64::from(tier).powi(2) <= budget)
            .unwrap_or(MIN_WIDTH),
    )
}

#[derive(Default, Clone, Copy)]
struct Sample {
    recorded: u64,
    uploaded: u64,
    segments: u32,
    completed: u32,
    slow_transfer: bool,
}

impl Sample {
    fn growing(self) -> bool {
        self.segments >= 4
            && self.slow_transfer
            && self.completed < self.segments
            && self.uploaded < self.recorded
    }
}

#[derive(Default)]
struct Meter {
    start: Option<Instant>,
    last_video: Option<Instant>,
    current: Sample,
    previous: Sample,
    pending: u32,
    slow: Option<(SystemTime, f64)>,
}

impl Meter {
    fn produced(&mut self, bytes: u64, now: Instant) {
        if self
            .last_video
            .is_some_and(|last| now.saturating_duration_since(last) > MAX_SEGMENT_GAP)
        {
            self.reset();
        }
        self.last_video = Some(now);

        // Initial in-flight requests can look like a growing queue on a fast link
        // with a long round trip. Start comparing rates only after the first PUT.
        if self.start.is_none() && self.current.completed > 0 {
            self.start = Some(now);
            self.current = Sample::default();
        }
        if self
            .start
            .is_some_and(|start| now.saturating_duration_since(start) >= SAMPLE_INTERVAL)
            && self.current.uploaded > 0
        {
            let sample = std::mem::take(&mut self.current);
            self.start = Some(now);
            if sample.completed >= sample.segments
                && self.previous.completed >= self.previous.segments
            {
                self.slow = None;
            } else if self.pending >= MIN_BACKLOG && sample.growing() && self.previous.growing() {
                let delivered = sample.uploaded + self.previous.uploaded;
                let produced = sample.recorded + self.previous.recorded;
                let ratio = delivered as f64 / produced as f64;
                if ratio <= 0.8 {
                    self.slow = Some((SystemTime::now(), ratio));
                }
            }
            self.previous = sample;
        }
        self.current.recorded += bytes;
        self.current.segments += 1;
        self.pending += 1;
    }

    fn transferred(&mut self, bytes: u64, slow: bool) {
        self.current.completed += 1;
        self.current.uploaded += bytes;
        self.current.slow_transfer |= slow;
        self.pending = self.pending.saturating_sub(1);
        if self.pending <= 1 {
            self.slow = None;
        }
    }

    fn reset(&mut self) {
        *self = Self {
            pending: self.pending,
            ..Self::default()
        };
    }
}

pub(crate) enum Reading {
    Slow { at: SystemTime, ratio: f64 },
    CaughtUp,
}

pub(super) struct Monitor {
    server: String,
    owner: String,
    meter: Mutex<Meter>,
}

impl Monitor {
    pub(super) fn new(state: &UploadState) -> Option<Self> {
        Some(Self {
            server: state.server_url().to_owned(),
            owner: state.owner_id()?.to_owned(),
            meter: Mutex::default(),
        })
    }

    pub(super) fn produced(&self, event: &SegmentCompletedEvent) {
        if !event.is_init
            && event.media_type == SegmentMediaType::Video
            && let Ok(mut meter) = self.meter.lock()
        {
            meter.produced(event.file_size, Instant::now());
        }
    }

    pub(super) fn transferred(&self, event: &SegmentCompletedEvent, elapsed: Duration) {
        if !event.is_init
            && event.media_type == SegmentMediaType::Video
            && let Ok(mut meter) = self.meter.lock()
        {
            meter.transferred(
                event.file_size,
                elapsed.as_secs_f64() >= event.duration.max(1.0),
            );
        }
    }

    pub(super) fn interrupted(&self) {
        if let Ok(mut meter) = self.meter.lock() {
            meter.reset();
        }
    }

    pub(super) fn reading(&self) -> Option<Reading> {
        let meter = self.meter.lock().ok()?;
        if meter.pending >= MIN_BACKLOG {
            let (at, ratio) = meter.slow?;
            Some(Reading::Slow { at, ratio })
        } else if meter.previous.segments >= 4 && meter.pending <= 1 {
            Some(Reading::CaughtUp)
        } else {
            None
        }
    }

    pub(super) fn remember(&self, size: (u32, u32), reading: Reading) {
        let Ok(mut recent) = RECENT.lock() else {
            return;
        };
        let width = effective_width(size);
        match reading {
            Reading::Slow { at, ratio } => {
                if let Some(resolution) = lower_resolution(width, ratio) {
                    *recent = Some(Suggestion {
                        at,
                        resolution,
                        server: self.server.clone(),
                        owner: self.owner.clone(),
                    });
                }
            }
            Reading::CaughtUp => {
                if recent.as_ref().is_some_and(|last| {
                    self.server == last.server
                        && self.owner == last.owner
                        && width > last.resolution
                }) {
                    *recent = None;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::upload::{
        LiveSegmentTransport, upload_segments,
        verify_tests::{
            Fault, MockCap, OWNER, Route, Scratch, assert_segments_stored, instant_tracks, rule,
            virtual_time,
        },
    };
    use std::sync::Arc;

    fn tick(meter: &mut Meter, start: Instant, index: u64, delivered: bool, slow: bool) {
        meter.produced(100, start + Duration::from_secs(2 * index));
        if delivered {
            meter.transferred(100, slow);
        }
    }

    fn deficit(start: Instant) -> Meter {
        let mut meter = Meter::default();
        tick(&mut meter, start, 0, true, false);
        for index in 0..=10 {
            tick(
                &mut meter,
                start,
                index + 1,
                matches!(index % 5, 1 | 2 | 4),
                true,
            );
            if index < 10 {
                assert!(meter.slow.is_none());
            }
        }
        meter
    }

    #[test]
    fn sustained_deficit_uses_aggregate_delivery_and_clears_on_drain() {
        let mut meter = deficit(Instant::now());
        assert_eq!(meter.slow.unwrap().1, 0.6);
        assert_eq!(meter.pending, 5);
        for _ in 0..4 {
            meter.transferred(100, true);
        }
        assert!(meter.slow.is_none());
    }

    #[test]
    fn fixed_latency_and_varying_segment_sizes_are_not_a_growing_backlog() {
        let start = Instant::now();
        let mut meter = Meter::default();
        for index in 1..=26 {
            let bytes = 100_000 + index * 7;
            meter.produced(bytes, start + Duration::from_secs(2 * index));
            if index >= 4 {
                meter.transferred(bytes - 3 * 7, true);
            }
            assert!(meter.slow.is_none());
        }
        assert_eq!(meter.pending, 3);
        assert_eq!(meter.previous.completed, 5);
        assert!(meter.previous.uploaded < meter.previous.recorded);
    }

    #[test]
    fn startup_latency_and_one_late_segment_never_trigger_advice() {
        let start = Instant::now();
        for late in 0..=25 {
            let mut meter = Meter::default();
            let mut completions = std::collections::VecDeque::new();
            for index in 0..=30 {
                let now = start
                    + Duration::from_millis(index * 2000 + if index == late { 100 } else { 0 });
                while completions.front().is_some_and(|&due| due <= now) {
                    let _ = completions.pop_front();
                    meter.transferred(100, true);
                }
                meter.produced(100, now);
                completions.push_back(now + Duration::from_millis(5960));
                assert!(meter.slow.is_none(), "late segment {late}, sample {index}");
            }
        }
    }

    #[test]
    fn stable_in_flight_queue_after_recovery_clears_old_advice() {
        let start = Instant::now();
        let mut meter = deficit(start);
        meter.transferred(100, true);
        for index in 12..=21 {
            tick(&mut meter, start, index, true, true);
        }
        assert!(meter.pending >= MIN_BACKLOG);
        assert!(meter.slow.is_none());
    }

    #[test]
    fn fast_puts_total_outage_and_isolated_congestion_do_not_trigger_advice() {
        for case in 0..4 {
            let start = Instant::now();
            let mut meter = Meter::default();
            for index in 0..=20 {
                let (delivered, slow) = match case {
                    0 => (index % 2 == 1, false),
                    1 => (false, true),
                    2 => (index >= 5 || index == 3, true),
                    _ => (true, true),
                };
                tick(&mut meter, start, index, delivered, slow);
                assert!(meter.slow.is_none());
            }
        }
    }

    #[test]
    fn pauses_and_transfer_errors_discard_slow_samples() {
        let start = Instant::now();
        let mut paused = deficit(start);
        tick(&mut paused, start, 16, false, false);
        assert!(paused.slow.is_none());
        assert_eq!(paused.pending, 6);
        let monitor = Monitor {
            server: String::new(),
            owner: String::new(),
            meter: Mutex::new(deficit(start)),
        };
        monitor.interrupted();
        let meter = monitor.meter.lock().unwrap();
        assert!(meter.slow.is_none());
        assert_eq!(meter.previous.segments, 0);
        assert_eq!(meter.pending, 5);
    }

    #[test]
    fn recommendation_uses_output_dimensions_and_never_raises_quality() {
        for (size, expected) in [
            ((3840, 2160), Some(2560)),
            ((1920, 1080), Some(1280)),
            ((1080, 1920), Some(1280)),
            ((3440, 1080), Some(1280)),
            ((1024, 768), Some(854)),
            ((1280, 720), Some(854)),
            ((854, 480), None),
            ((640, 480), None),
        ] {
            assert_eq!(lower_resolution(effective_width(size), 0.6), expected);
        }
        assert_eq!(lower_resolution(1920, 0.2), Some(854));
    }

    #[test]
    fn advice_expires_and_rejects_backwards_clock_changes() {
        let at = SystemTime::now();
        let suggestion = Suggestion {
            at,
            resolution: 1280,
            server: String::new(),
            owner: String::new(),
        };
        assert!(suggestion.fresh(at));
        assert!(!suggestion.fresh(at + MAX_AGE));
        assert!(!suggestion.fresh(SystemTime::UNIX_EPOCH));
    }

    #[test]
    fn slow_parallel_puts_trigger_advice_while_recording_and_eventually_finish() {
        let scratch = Scratch::new("instant-parallel");
        let (video, audio) = instant_tracks(&scratch.0, 13);
        virtual_time(async {
            let mut delays = [
                "video/segment_006",
                "video/segment_007",
                "video/segment_011",
                "video/segment_012",
            ]
            .into_iter()
            .map(|path| rule(Route::Object(path), Fault::Delay(Duration::from_secs(30))))
            .collect::<Vec<_>>();
            delays.push(
                rule(
                    Route::Object("video/segment_"),
                    Fault::Delay(Duration::from_secs(3)),
                )
                .times(9),
            );
            let mock = MockCap::start(delays).await;
            scratch.sign_in(&mock.url);
            let monitor = Arc::new(Monitor {
                server: mock.url.clone(),
                owner: OWNER.into(),
                meter: Mutex::default(),
            });
            let transport = LiveSegmentTransport {
                monitor: Some(monitor.clone()),
                ..Default::default()
            };
            let (sender, events) = flume::unbounded();
            let produce = async {
                for (picture, sound) in video.iter().zip(&audio) {
                    if !picture.is_init {
                        tokio::time::sleep(Duration::from_secs(2)).await;
                    }
                    for event in [picture, sound] {
                        monitor.produced(event);
                        sender.send(event.clone()).unwrap();
                    }
                }
                drop(sender);
                let meter = monitor.meter.lock().unwrap();
                assert!(meter.slow.is_some(), "{}", mock.timeline());
                assert_eq!(meter.pending, 5);
            };
            let upload =
                upload_segments(&transport, "parallel01", events, mock.cancel_flag(), None);
            let (result, ()) = tokio::join!(upload, produce);
            result.unwrap();
            assert!(monitor.meter.lock().unwrap().slow.is_none());
            assert_segments_stored(&mock, "parallel01", &video, &audio);
        });
    }

    #[test]
    fn open_prompt_survives_expiry_but_rechecks_the_original_account_and_server() {
        let scratch = Scratch::new("instant-prompt-account");
        let server = "https://example.test";
        scratch.sign_in(server);
        let prompt = Suggestion {
            at: SystemTime::UNIX_EPOCH,
            resolution: 1280,
            server: server.into(),
            owner: OWNER.into(),
        };
        assert!(prompt.matches_account(&crate::store::auth_snapshot()));
        assert!(crate::store::set_store_setting(
            "auth",
            "user_id",
            "another-owner".into()
        ));
        assert!(!prompt.matches_account(&crate::store::auth_snapshot()));
        scratch.sign_in("https://different.test");
        assert!(!prompt.matches_account(&crate::store::auth_snapshot()));
        scratch.sign_in(server);
        assert!(prompt.matches_account(&crate::store::auth_snapshot()));
        assert!(crate::store::set_auth(None));
        assert!(!prompt.matches_account(&crate::store::auth_snapshot()));
    }

    #[test]
    fn countdown_and_restart_keep_the_choice_bound_to_the_original_account() {
        let scratch = Scratch::new("instant-countdown-account");
        let server = "https://countdown.test";
        scratch.sign_in(server);
        let prompt = Suggestion {
            at: SystemTime::UNIX_EPOCH,
            resolution: 1280,
            server: server.into(),
            owner: OWNER.into(),
        };
        for use_lower in [false, true] {
            scratch.sign_in(server);
            let choice = prompt.clone().choose(use_lower);
            let context = crate::auth::UploadRequestContext::for_recording().unwrap();
            assert_eq!(
                choice.resolution(&crate::store::auth_snapshot()).unwrap(),
                use_lower.then_some(1280)
            );
            let restart = choice.clone();
            assert!(crate::store::set_store_setting(
                "auth",
                "user_id",
                "another-owner".into()
            ));
            assert!(context.recording_auth().is_err());
            assert!(choice.resolution(&crate::store::auth_snapshot()).is_err());
            scratch.sign_in("https://another.test");
            assert!(context.recording_auth().is_err());
            assert!(restart.resolution(&crate::store::auth_snapshot()).is_err());
            virtual_time(context.run(async {
                assert_eq!(
                    crate::auth::upload_identity(),
                    (server.into(), Some(OWNER.into()))
                );
            }));
            assert_eq!(crate::auth::upload_identity().0, "https://another.test");
        }
    }

    #[test]
    fn only_video_media_counts_and_advice_stays_with_the_account_and_server() {
        let recent_resolution = || {
            let account = crate::auth::UploadRequestContext::for_recording()?;
            recent_suggestion(&account).map(|suggestion| suggestion.resolution)
        };
        let scratch = Scratch::new("instant-bandwidth");
        let server = "https://example.test";
        scratch.sign_in(server);
        let (video, audio) = instant_tracks(&scratch.0, 12);
        let mut monitor = Monitor {
            server: server.into(),
            owner: "other-owner".into(),
            meter: Mutex::default(),
        };
        virtual_time(async {
            monitor.produced(&video[0]);
            monitor.produced(&audio[0]);
            for index in 1..=12 {
                monitor.produced(&video[index]);
                monitor.produced(&audio[index]);
                monitor.transferred(&audio[index], Duration::from_secs(3));
                if index == 1 {
                    monitor.transferred(&video[1], Duration::from_secs(1));
                } else if matches!(index, 3 | 4 | 6 | 8 | 9 | 11) {
                    monitor.transferred(&video[index - 1], Duration::from_secs(3));
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        });
        assert_eq!(monitor.meter.lock().unwrap().pending, 5);
        monitor.remember((1920, 1080), monitor.reading().unwrap());
        assert_eq!(recent_resolution(), None);
        let original = crate::auth::UploadRequestContext::for_recording().unwrap();
        assert!(crate::store::set_store_setting(
            "auth",
            "user_id",
            "other-owner".into()
        ));
        assert_eq!(recent_resolution(), Some(1280));
        assert!(original.recording_auth().is_err());
        assert!(recent_suggestion(&original).is_none());
        scratch.sign_in(server);
        monitor.owner = OWNER.into();
        let at_stop = monitor.reading().unwrap();
        for index in [4, 6, 9, 11, 12] {
            monitor.transferred(&video[index], Duration::from_secs(3));
        }
        assert!(matches!(monitor.reading(), Some(Reading::CaughtUp)));
        monitor.remember((1920, 1080), at_stop);
        assert_eq!(recent_resolution(), Some(1280));
        monitor.owner = "other-owner".into();
        monitor.remember((1920, 1080), monitor.reading().unwrap());
        assert_eq!(recent_resolution(), Some(1280));
        scratch.sign_in("https://different.test");
        assert_eq!(recent_resolution(), None);
        scratch.sign_in(server);
        assert_eq!(recent_resolution(), Some(1280));
        let account = crate::auth::UploadRequestContext::for_recording().unwrap();
        let pending = recent_suggestion(&account).unwrap();
        assert!(pending.still_recommended());
        pending.dismiss();
        assert!(!pending.still_recommended());
        assert_eq!(recent_resolution(), None);
        monitor.owner = OWNER.into();
        monitor.remember(
            (1920, 1080),
            Reading::Slow {
                at: SystemTime::UNIX_EPOCH,
                ratio: 0.6,
            },
        );
        assert_eq!(recent_resolution(), None);
        assert!(RECENT.lock().unwrap().take().is_some());
    }
}
