use cap_project::KeyPressEvent;
use device_query::Keycode;
#[cfg(any(target_os = "macos", windows))]
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

pub(crate) const INPUT_POLL_INTERVAL: Duration = Duration::from_millis(16);

#[derive(Debug)]
#[allow(dead_code)]
pub(crate) enum Notice {
    Key {
        key: Keycode,
        down: bool,
        at: Instant,
    },
    Mouse,
    Resync,
    Unavailable,
}

#[cfg(any(target_os = "macos", windows))]
#[derive(Default)]
struct MouseCoalesce {
    dirty: AtomicBool,
    notified: AtomicBool,
}

#[cfg(any(target_os = "macos", windows))]
impl MouseCoalesce {
    fn notice(&self, tx: &flume::Sender<Notice>) {
        self.dirty.store(true, Ordering::SeqCst);
        if !self.notified.swap(true, Ordering::SeqCst) {
            let _ = tx.send(Notice::Mouse);
        }
    }

    fn take_dirty(&self) -> bool {
        self.dirty.swap(false, Ordering::SeqCst)
    }

    fn on_idle(&self) -> bool {
        self.notified.store(false, Ordering::SeqCst);
        self.dirty.load(Ordering::SeqCst)
    }
}

#[cfg(any(target_os = "macos", windows))]
struct EventSource {
    rx: flume::Receiver<Notice>,
    coalesce: Arc<MouseCoalesce>,
    #[cfg(target_os = "macos")]
    backend: macos::MacBackend,
    #[cfg(windows)]
    backend: windows::WindowsBackend,
}

#[cfg(any(target_os = "macos", windows))]
impl EventSource {
    fn start(keyboard_capture: bool) -> Option<Self> {
        let coalesce = Arc::new(MouseCoalesce::default());
        #[cfg(target_os = "macos")]
        let (rx, backend) = macos::start(keyboard_capture, coalesce.clone())?;
        #[cfg(windows)]
        let (rx, backend) = windows::start(keyboard_capture, coalesce.clone())?;
        Some(Self {
            rx,
            coalesce,
            backend,
        })
    }

    fn rx(&self) -> Option<flume::Receiver<Notice>> {
        Some(self.rx.clone())
    }

    fn seed(&mut self, held: &[Keycode]) {
        self.backend.seed(held);
    }

    fn take_dirty(&self) -> bool {
        self.coalesce.take_dirty()
    }

    fn on_idle(&self) -> bool {
        self.coalesce.on_idle()
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
struct EventSource;

#[cfg(not(any(target_os = "macos", windows)))]
impl EventSource {
    fn start(_keyboard_capture: bool) -> Option<Self> {
        None
    }

    fn rx(&self) -> Option<flume::Receiver<Notice>> {
        None
    }

    fn seed(&mut self, _held: &[Keycode]) {}

    fn take_dirty(&self) -> bool {
        false
    }

    fn on_idle(&self) -> bool {
        false
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct InputStats {
    pub ticks: u64,
    pub wakes: u64,
    pub key_notices: u64,
    pub mouse_notices: u64,
    pub snapshot_polls: u64,
    pub resyncs: u64,
    pub fallbacks: u64,
}

pub(crate) enum InputWake {
    Stop,
    Timeout,
    Notice(Option<Notice>),
}

#[derive(Default)]
struct KeyTracker {
    held: Vec<Keycode>,
    last_time_ms: f64,
}

impl KeyTracker {
    fn set_held(&mut self, keys: Vec<Keycode>) {
        self.held = keys;
    }

    fn apply_edge(
        &mut self,
        key: Keycode,
        down: bool,
        time_ms: Option<f64>,
        presses: &mut Vec<KeyPressEvent>,
    ) {
        if down {
            if self.held.contains(&key) {
                return;
            }
            self.held.push(key);
            if let Some(time_ms) = time_ms {
                self.emit(key, true, time_ms, presses);
            }
        } else if let Some(index) = self.held.iter().position(|held| *held == key) {
            self.held.remove(index);
            if let Some(time_ms) = time_ms {
                self.emit(key, false, time_ms, presses);
            }
        }
    }

    fn emit(&mut self, key: Keycode, down: bool, time_ms: f64, presses: &mut Vec<KeyPressEvent>) {
        let time_ms = time_ms.max(self.last_time_ms);
        self.last_time_ms = time_ms;
        let (display, code) = super::keycode_to_string(&key);
        presses.push(KeyPressEvent {
            key: display,
            key_code: code,
            time_ms,
            down,
        });
    }

    fn reconcile(&mut self, current: Vec<Keycode>, time_ms: f64, presses: &mut Vec<KeyPressEvent>) {
        let time_ms = time_ms.max(self.last_time_ms);
        super::push_key_changes(&self.held, &current, time_ms, presses);
        self.held = current;
        self.last_time_ms = time_ms;
    }

    fn release_all(&mut self, time_ms: f64, presses: &mut Vec<KeyPressEvent>) {
        let time_ms = time_ms.max(self.last_time_ms);
        for key in std::mem::take(&mut self.held) {
            let (_, code) = super::keycode_to_string(&key);
            super::release_recorded_key(&code, time_ms, presses);
        }
        self.last_time_ms = time_ms;
    }
}

pub(crate) struct InputDriver {
    source: Option<EventSource>,
    rx: Option<flume::Receiver<Notice>>,
    tracker: KeyTracker,
    pending_tick: Option<Instant>,
    mouse_activity: bool,
    resync_pending: bool,
    drop_before: Option<Instant>,
    stats: InputStats,
}

impl InputDriver {
    pub(crate) fn start(keyboard_capture: bool) -> Self {
        let source = EventSource::start(keyboard_capture);
        let rx = source.as_ref().and_then(EventSource::rx);
        Self {
            source,
            rx,
            tracker: KeyTracker::default(),
            pending_tick: Some(Instant::now()),
            mouse_activity: false,
            resync_pending: false,
            drop_before: None,
            stats: InputStats::default(),
        }
    }

    pub(crate) fn seed(&mut self, held: Vec<Keycode>, snapshot_at: Instant) {
        self.tracker.set_held(held.clone());
        self.drop_before = Some(snapshot_at);
        if let Some(source) = &mut self.source {
            source.seed(&held);
        }
        self.pending_tick = Instant::now().checked_add(INPUT_POLL_INTERVAL);
    }

    pub(crate) fn uses_event_source(&self) -> bool {
        self.rx.is_some()
    }

    pub(crate) fn next_tick(&self) -> Option<Instant> {
        self.pending_tick
    }

    pub(crate) fn tick_due(&self, now: Instant) -> bool {
        self.pending_tick.is_some_and(|tick| tick <= now)
    }

    pub(crate) fn take_resync_pending(&mut self) -> bool {
        std::mem::take(&mut self.resync_pending)
    }

    pub(crate) fn stats(&self) -> InputStats {
        self.stats
    }

    pub(crate) fn begin_tick(&mut self) -> bool {
        let had_notice = std::mem::take(&mut self.mouse_activity);
        let had_event = self
            .source
            .as_ref()
            .is_some_and(|source| source.take_dirty());
        had_notice || had_event
    }

    pub(crate) fn finish_tick(&mut self, now: Instant, cursor_active: bool, keep_polling: bool) {
        self.stats.ticks += 1;
        if self.rx.is_some() {
            if cursor_active || keep_polling {
                self.pending_tick = now.checked_add(INPUT_POLL_INTERVAL);
            } else {
                let raced = self.source.as_ref().is_some_and(|source| source.on_idle());
                self.pending_tick = raced.then_some(now);
            }
        } else {
            self.pending_tick = now.checked_add(INPUT_POLL_INTERVAL);
        }
    }

    pub(crate) fn wait(&mut self, stop: &flume::Receiver<()>, timeout: Duration) -> InputWake {
        self.stats.wakes += 1;
        let Some(rx) = self.rx.clone() else {
            return match stop.recv_timeout(timeout) {
                Ok(()) | Err(flume::RecvTimeoutError::Disconnected) => InputWake::Stop,
                Err(flume::RecvTimeoutError::Timeout) => InputWake::Timeout,
            };
        };
        match flume::Selector::new()
            .recv(&rx, |result| match result {
                Ok(notice) => InputWake::Notice(Some(notice)),
                Err(_) => InputWake::Notice(None),
            })
            .recv(stop, |result| match result {
                Ok(()) | Err(_) => InputWake::Stop,
            })
            .wait_timeout(timeout)
        {
            Ok(wake) => wake,
            Err(_) => InputWake::Timeout,
        }
    }

    pub(crate) fn process_notices(
        &mut self,
        first: Option<Notice>,
        epoch: Option<Instant>,
        now: Instant,
        presses: &mut Vec<KeyPressEvent>,
    ) {
        if self.rx.is_none() {
            return;
        }
        let Some(notice) = first else {
            self.fallback(now);
            return;
        };
        self.apply_notice(notice, epoch, now, presses);
        while self.rx.is_some() {
            let Some(rx) = self.rx.clone() else {
                break;
            };
            match rx.try_recv() {
                Ok(notice) => self.apply_notice(notice, epoch, now, presses),
                Err(flume::TryRecvError::Empty) => break,
                Err(flume::TryRecvError::Disconnected) => {
                    self.fallback(now);
                    break;
                }
            }
        }
    }

    fn apply_notice(
        &mut self,
        notice: Notice,
        epoch: Option<Instant>,
        now: Instant,
        presses: &mut Vec<KeyPressEvent>,
    ) {
        match notice {
            Notice::Key { key, down, at } => {
                self.stats.key_notices += 1;
                if self.drop_before.is_some_and(|drop| at <= drop) {
                    return;
                }
                let time_ms = epoch.filter(|epoch| at > *epoch).map(|epoch| {
                    let now_ms = now.saturating_duration_since(epoch).as_secs_f64() * 1000.0;
                    let at_ms = at.saturating_duration_since(epoch).as_secs_f64() * 1000.0;
                    at_ms.min(now_ms)
                });
                self.tracker.apply_edge(key, down, time_ms, presses);
            }
            Notice::Mouse => {
                self.stats.mouse_notices += 1;
                self.mouse_activity = true;
                if self.pending_tick.is_none() {
                    self.pending_tick = Some(now);
                }
            }
            Notice::Resync => {
                self.stats.resyncs += 1;
                self.resync_pending = true;
                self.mouse_activity = true;
                self.pending_tick = Some(now);
            }
            Notice::Unavailable => self.fallback(now),
        }
    }

    fn fallback(&mut self, now: Instant) {
        if self.rx.is_none() && self.source.is_none() {
            return;
        }
        self.rx = None;
        self.source = None;
        self.stats.fallbacks += 1;
        self.resync_pending = false;
        self.mouse_activity = false;
        self.pending_tick = Some(now);
    }

    pub(crate) fn poll_fallback(
        &mut self,
        current: Option<Vec<Keycode>>,
        time_ms: f64,
        presses: &mut Vec<KeyPressEvent>,
    ) {
        self.stats.snapshot_polls += 1;
        match current {
            Some(keys) => self.tracker.reconcile(keys, time_ms, presses),
            None => self.tracker.release_all(time_ms, presses),
        }
    }

    pub(crate) fn reconcile_snapshot(
        &mut self,
        current: Vec<Keycode>,
        time_ms: f64,
        presses: &mut Vec<KeyPressEvent>,
    ) {
        self.stats.snapshot_polls += 1;
        self.tracker.reconcile(current, time_ms, presses);
    }

    pub(crate) fn reset_held_silently(&mut self, keys: Vec<Keycode>) {
        self.stats.snapshot_polls += 1;
        self.tracker.set_held(keys);
    }

    pub(crate) fn drain_until(
        &mut self,
        stop_at: Instant,
        epoch: Instant,
        presses: &mut Vec<KeyPressEvent>,
    ) {
        let Some(rx) = self.rx.clone() else {
            return;
        };
        let stop_ms = stop_at.saturating_duration_since(epoch).as_secs_f64() * 1000.0;
        loop {
            match rx.try_recv() {
                Ok(Notice::Key { key, down, at }) => {
                    self.stats.key_notices += 1;
                    if at > stop_at || self.drop_before.is_some_and(|drop| at <= drop) {
                        continue;
                    }
                    let time_ms = (at > epoch)
                        .then(|| at.saturating_duration_since(epoch).as_secs_f64() * 1000.0);
                    self.tracker
                        .apply_edge(key, down, time_ms.map(|t| t.min(stop_ms)), presses);
                }
                Ok(Notice::Mouse) => {}
                Ok(Notice::Resync | Notice::Unavailable) => self.resync_pending = true,
                Err(flume::TryRecvError::Empty | flume::TryRecvError::Disconnected) => break,
            }
        }
    }

    #[cfg(test)]
    fn for_test(rx: Option<flume::Receiver<Notice>>, held: Vec<Keycode>) -> Self {
        Self {
            source: None,
            rx,
            tracker: KeyTracker {
                held,
                last_time_ms: 0.0,
            },
            pending_tick: None,
            mouse_activity: false,
            resync_pending: false,
            drop_before: None,
            stats: InputStats::default(),
        }
    }
}

#[cfg(test)]
mod tests;
