use super::*;
use cap_project::{CursorClickEvent, CursorMoveEvent};
use device_query::Keycode;
use std::time::{Duration, Instant};

const POLL_MS: u64 = 16;

fn press_event(key: &str, key_code: &str, time_ms: f64, down: bool) -> KeyPressEvent {
    KeyPressEvent {
        key: key.to_string(),
        key_code: key_code.to_string(),
        time_ms,
        down,
    }
}

#[test]
fn key_tracker_dedupes_repeats_and_orders_held_keys() {
    let mut driver = InputDriver::for_test(None, vec![Keycode::A, Keycode::LShift]);
    let epoch = Instant::now();
    let mut presses = Vec::new();
    let at = |ms: u64| epoch.checked_add(Duration::from_millis(ms)).unwrap();
    for (key, down, ms) in [
        (Keycode::A, true, 10),
        (Keycode::Space, true, 20),
        (Keycode::Space, true, 25),
        (Keycode::LShift, false, 30),
        (Keycode::A, false, 40),
        (Keycode::Space, false, 50),
    ] {
        driver.apply_notice(
            Notice::Key {
                key,
                down,
                at: at(ms),
            },
            Some(epoch),
            at(ms),
            &mut presses,
        );
    }
    assert_eq!(
        presses,
        vec![
            press_event("Space", "Space", 20.0, true),
            press_event("LShift", "LShift", 30.0, false),
            press_event("a", "A", 40.0, false),
            press_event("Space", "Space", 50.0, false),
        ]
    );
}

#[test]
fn events_before_epoch_only_update_held_state() {
    let mut driver = InputDriver::for_test(None, vec![]);
    let epoch = Instant::now();
    let mut presses = Vec::new();
    let before = epoch.checked_sub(Duration::from_millis(5)).unwrap();
    let during = epoch.checked_add(Duration::from_millis(7)).unwrap();
    driver.apply_notice(
        Notice::Key {
            key: Keycode::A,
            down: true,
            at: before,
        },
        Some(epoch),
        during,
        &mut presses,
    );
    driver.apply_notice(
        Notice::Key {
            key: Keycode::A,
            down: false,
            at: during,
        },
        Some(epoch),
        during,
        &mut presses,
    );
    assert_eq!(presses, vec![press_event("a", "A", 7.0, false)]);
}

#[test]
fn tap_disable_mid_hold_reconciles_released_keys_once() {
    let (tx, rx) = flume::unbounded();
    let mut driver = InputDriver::for_test(Some(rx.clone()), vec![Keycode::A]);
    let epoch = Instant::now();
    let mut presses = Vec::new();
    let at = |ms: u64| epoch.checked_add(Duration::from_millis(ms)).unwrap();
    tx.send(Notice::Key {
        key: Keycode::B,
        down: true,
        at: at(10),
    })
    .unwrap();
    driver.process_notices(
        Some(rx.try_recv().unwrap()),
        Some(epoch),
        at(10),
        &mut presses,
    );
    tx.send(Notice::Resync).unwrap();
    driver.process_notices(
        Some(rx.try_recv().unwrap()),
        Some(epoch),
        at(30),
        &mut presses,
    );
    assert!(driver.tick_due(at(30)));
    assert!(driver.take_resync_pending());
    driver.begin_tick();
    driver.reconcile_snapshot(vec![], 30.0, &mut presses);
    driver.reconcile_snapshot(vec![], 30.0, &mut presses);
    driver.finish_tick(at(30), false, false);
    assert_eq!(
        presses,
        vec![
            press_event("b", "B", 10.0, true),
            press_event("a", "A", 30.0, false),
            press_event("b", "B", 30.0, false),
        ]
    );
}

#[test]
fn stop_drains_releases_before_the_cut_and_drops_later_events() {
    let (tx, rx) = flume::unbounded();
    let mut driver = InputDriver::for_test(Some(rx), vec![]);
    let epoch = Instant::now();
    let mut presses = Vec::new();
    let at = |ms: u64| epoch.checked_add(Duration::from_millis(ms)).unwrap();
    tx.send(Notice::Key {
        key: Keycode::A,
        down: true,
        at: at(10),
    })
    .unwrap();
    tx.send(Notice::Key {
        key: Keycode::A,
        down: false,
        at: at(20),
    })
    .unwrap();
    tx.send(Notice::Key {
        key: Keycode::B,
        down: true,
        at: at(40),
    })
    .unwrap();
    driver.drain_until(at(25), epoch, &mut presses);
    assert_eq!(
        presses,
        vec![
            press_event("a", "A", 10.0, true),
            press_event("a", "A", 20.0, false),
        ]
    );
}

#[test]
fn stop_after_tap_disable_reconciles_releases_before_the_cut() {
    let (tx, rx) = flume::unbounded();
    let mut driver = InputDriver::for_test(Some(rx), vec![Keycode::A]);
    let epoch = Instant::now();
    let mut presses = Vec::new();
    let at = |ms: u64| epoch.checked_add(Duration::from_millis(ms)).unwrap();
    tx.send(Notice::Key {
        key: Keycode::B,
        down: true,
        at: at(10),
    })
    .unwrap();
    tx.send(Notice::Resync).unwrap();
    driver.drain_until(at(20), epoch, &mut presses);
    assert!(driver.take_resync_pending());
    driver.reconcile_snapshot(vec![], 20.0, &mut presses);
    assert_eq!(
        presses,
        vec![
            press_event("b", "B", 10.0, true),
            press_event("a", "A", 20.0, false),
            press_event("b", "B", 20.0, false),
        ]
    );
}

#[test]
fn unavailable_source_falls_back_to_polling() {
    let (tx, rx) = flume::unbounded();
    let mut driver = InputDriver::for_test(Some(rx.clone()), vec![Keycode::A]);
    let epoch = Instant::now();
    let mut presses = Vec::new();
    let at = epoch.checked_add(Duration::from_millis(10)).unwrap();
    tx.send(Notice::Key {
        key: Keycode::B,
        down: true,
        at,
    })
    .unwrap();
    tx.send(Notice::Unavailable).unwrap();
    driver.process_notices(Some(rx.try_recv().unwrap()), Some(epoch), at, &mut presses);
    assert!(!driver.uses_event_source());
    assert!(driver.tick_due(at));
    driver.begin_tick();
    driver.poll_fallback(Some(vec![Keycode::B]), 10.0, &mut presses);
    assert_eq!(
        presses,
        vec![
            press_event("b", "B", 10.0, true),
            press_event("a", "A", 10.0, false),
        ]
    );
}

#[test]
fn disconnected_source_falls_back_to_polling() {
    let (tx, rx) = flume::unbounded::<Notice>();
    drop(tx);
    let mut driver = InputDriver::for_test(Some(rx), vec![Keycode::A]);
    let epoch = Instant::now();
    let mut presses = Vec::new();
    driver.process_notices(None, Some(epoch), epoch, &mut presses);
    assert!(!driver.uses_event_source());
    assert_eq!(driver.stats().fallbacks, 1);
    driver.begin_tick();
    driver.poll_fallback(Some(vec![]), 0.0, &mut presses);
    assert_eq!(presses, vec![press_event("a", "A", 0.0, false)]);
}

#[cfg(any(target_os = "macos", windows))]
#[test]
fn mouse_notices_coalesce_while_active_and_rearm_when_idle() {
    let coalesce = MouseCoalesce::default();
    let (tx, rx) = flume::unbounded();
    coalesce.notice(&tx);
    coalesce.notice(&tx);
    coalesce.notice(&tx);
    assert_eq!(rx.len(), 1);
    assert!(coalesce.take_dirty());
    assert!(!coalesce.take_dirty());
    assert!(!coalesce.on_idle());
    coalesce.notice(&tx);
    assert_eq!(rx.len(), 2);
    assert!(coalesce.on_idle());
}

#[test]
fn privacy_release_matches_legacy_polling() {
    let mut driver = InputDriver::for_test(None, vec![]);
    let mut legacy_held: Vec<Keycode> = vec![];
    let mut legacy_presses = vec![];
    let mut driver_presses = vec![];
    for (tick, snapshot) in [
        (0u64, Some(vec![Keycode::A, Keycode::LControl])),
        (16, Some(vec![Keycode::A])),
        (32, None),
        (48, Some(vec![Keycode::A, Keycode::B])),
        (64, Some(vec![])),
    ] {
        let t = f64::from(tick as u32);
        if let Some(keys) = snapshot.clone() {
            super::super::push_key_changes(&legacy_held, &keys, t, &mut legacy_presses);
            legacy_held = keys;
        } else {
            for key in legacy_held.drain(..) {
                let (_, code) = super::super::keycode_to_string(&key);
                super::super::release_recorded_key(&code, t, &mut legacy_presses);
            }
        }
        driver.poll_fallback(snapshot, t, &mut driver_presses);
    }
    assert_eq!(driver_presses, legacy_presses);
}

#[derive(Clone, Copy, Debug)]
enum TestKey {
    A,
    B,
    C,
    D,
    LShift,
    Space,
}

const TEST_KEYS: [TestKey; 6] = [
    TestKey::A,
    TestKey::B,
    TestKey::C,
    TestKey::D,
    TestKey::LShift,
    TestKey::Space,
];

impl TestKey {
    fn index(self) -> usize {
        match self {
            Self::A => 0,
            Self::B => 1,
            Self::C => 2,
            Self::D => 3,
            Self::LShift => 4,
            Self::Space => 5,
        }
    }

    fn keycode(self) -> Keycode {
        match self {
            Self::A => Keycode::A,
            Self::B => Keycode::B,
            Self::C => Keycode::C,
            Self::D => Keycode::D,
            Self::LShift => Keycode::LShift,
            Self::Space => Keycode::Space,
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum WorldEvent {
    Key(TestKey, bool),
    MouseMove(f64, f64),
    Button(usize, bool),
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }

    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }

    fn chance(&mut self, numerator: u64, denominator: u64) -> bool {
        self.below(denominator) < numerator
    }
}

#[allow(clippy::too_many_arguments)]
fn cursor_tick(
    last_position: &mut Option<(f64, f64)>,
    last_buttons: &mut [bool; 3],
    position: (f64, f64),
    buttons: [bool; 3],
    time_ms: f64,
    moves: &mut Vec<CursorMoveEvent>,
    clicks: &mut Vec<CursorClickEvent>,
) -> (bool, bool) {
    let position_changed = *last_position != Some(position);
    *last_position = Some(position);
    if position_changed {
        moves.push(CursorMoveEvent {
            active_modifiers: vec![],
            cursor_id: "0".to_string(),
            time_ms,
            x: position.0,
            y: position.1,
        });
    }
    let mut buttons_changed = false;
    for (num, pressed) in buttons.iter().enumerate() {
        if *pressed != last_buttons[num] {
            clicks.push(CursorClickEvent {
                down: *pressed,
                active_modifiers: vec![],
                cursor_num: num as u8,
                cursor_id: "0".to_string(),
                time_ms,
            });
            last_buttons[num] = *pressed;
            buttons_changed = true;
        }
    }
    (position_changed, buttons_changed)
}

fn random_timeline(seed: u64) -> (Vec<(u64, WorldEvent)>, u64) {
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(1));
    let last_tick = 40 + rng.below(80);
    let mut timeline = Vec::new();
    let mut key_down = [false; 6];
    let mut key_next_tick = [1u64; 6];
    let mut next_key_tick = 1u64;
    let mut used_key_ticks = Vec::new();
    let key_transitions = rng.below(18) + 4;
    for _ in 0..key_transitions {
        let key = TEST_KEYS[rng.below(6) as usize];
        let tick = next_key_tick.max(key_next_tick[key.index()]);
        if tick > last_tick {
            break;
        }
        let down = !key_down[key.index()];
        timeline.push((tick, WorldEvent::Key(key, down)));
        used_key_ticks.push(tick);
        key_down[key.index()] = down;
        key_next_tick[key.index()] = tick + rng.below(4) + 1;
        next_key_tick = tick + 1;
    }
    let mut sorted_keys = timeline
        .iter()
        .filter(|(_, event)| matches!(event, WorldEvent::Key(..)))
        .copied()
        .collect::<Vec<_>>();
    sorted_keys.sort_by_key(|(tick, _)| *tick);
    let mut spans: Vec<(TestKey, u64, u64)> = Vec::new();
    let mut down_at = [None; 6];
    for (tick, event) in sorted_keys {
        if let WorldEvent::Key(key, down) = event {
            if down {
                down_at[key.index()] = Some(tick);
            } else if let Some(start) = down_at[key.index()].take() {
                spans.push((key, start, tick));
            }
        }
    }
    for (key, start, end) in spans {
        if end > start + 1 && rng.chance(2, 3) {
            let repeat_tick = start + 1 + rng.below(end - start - 1);
            if !used_key_ticks.contains(&repeat_tick) {
                timeline.push((repeat_tick, WorldEvent::Key(key, true)));
                used_key_ticks.push(repeat_tick);
            }
        }
    }
    let mouse_events = rng.below(20) + 5;
    for _ in 0..mouse_events {
        let tick = rng.below(last_tick + 1);
        if rng.chance(4, 5) {
            timeline.push((
                tick,
                WorldEvent::MouseMove(
                    f64::from(rng.below(20) as u32) / 20.0,
                    f64::from(rng.below(20) as u32) / 20.0,
                ),
            ));
        } else {
            timeline.push((
                tick,
                WorldEvent::Button(rng.below(3) as usize, rng.chance(1, 2)),
            ));
        }
    }
    timeline.sort_by_key(|(tick, _)| *tick);
    (timeline, last_tick)
}

fn apply_world_event(
    event: WorldEvent,
    keys: &mut [bool; 6],
    position: &mut (f64, f64),
    buttons: &mut [bool; 3],
) {
    match event {
        WorldEvent::Key(key, down) => keys[key.index()] = down,
        WorldEvent::MouseMove(x, y) => *position = (x, y),
        WorldEvent::Button(button, down) => buttons[button] = down,
    }
}

fn held_from_state(keys: &[bool; 6], order: &[TestKey]) -> Vec<Keycode> {
    order
        .iter()
        .filter(|key| keys[key.index()])
        .map(|key| key.keycode())
        .collect()
}

#[test]
fn event_stream_matches_polling_for_random_keyboard_and_cursor_sequences() {
    let poll_order = [
        TestKey::A,
        TestKey::B,
        TestKey::C,
        TestKey::D,
        TestKey::LShift,
        TestKey::Space,
    ];
    for seed in 1..=40u64 {
        let (timeline, last_tick) = random_timeline(seed);

        let mut reference_presses = Vec::new();
        let mut reference_moves = Vec::new();
        let mut reference_clicks = Vec::new();
        let mut ref_held = Vec::new();
        let mut ref_position = None;
        let mut ref_last_buttons = [false; 3];
        let mut ref_buttons = [false; 3];
        let mut ref_keys = [false; 6];
        let mut ref_position_state = (0.0, 0.0);
        let mut index = 0usize;
        for tick in 0..=last_tick {
            while index < timeline.len() && timeline[index].0 <= tick {
                apply_world_event(
                    timeline[index].1,
                    &mut ref_keys,
                    &mut ref_position_state,
                    &mut ref_buttons,
                );
                index += 1;
            }
            let current = held_from_state(&ref_keys, &poll_order);
            let t = f64::from((tick * POLL_MS) as u32);
            super::super::push_key_changes(&ref_held, &current, t, &mut reference_presses);
            ref_held = current;
            cursor_tick(
                &mut ref_position,
                &mut ref_last_buttons,
                ref_position_state,
                ref_buttons,
                t,
                &mut reference_moves,
                &mut reference_clicks,
            );
        }

        let (_tx, rx) = flume::unbounded::<Notice>();
        let mut driver = InputDriver::for_test(Some(rx), vec![]);
        let epoch = Instant::now();
        let at = |tick: u64| {
            epoch
                .checked_add(Duration::from_millis(tick * POLL_MS))
                .unwrap()
        };
        driver.pending_tick = Some(epoch);
        driver.drop_before = Some(epoch);
        let mut presses = Vec::new();
        let mut moves = Vec::new();
        let mut clicks = Vec::new();
        let mut last_position = None;
        let mut last_buttons = [false; 3];
        let mut ev_keys = [false; 6];
        let mut ev_position = (0.0, 0.0);
        let mut ev_buttons = [false; 3];
        let mut ev_index = 0usize;
        for tick in 0..=last_tick {
            while ev_index < timeline.len() && timeline[ev_index].0 <= tick {
                let event = timeline[ev_index].1;
                apply_world_event(event, &mut ev_keys, &mut ev_position, &mut ev_buttons);
                let now = at(tick);
                match event {
                    WorldEvent::Key(key, down) => driver.apply_notice(
                        Notice::Key {
                            key: key.keycode(),
                            down,
                            at: now,
                        },
                        Some(epoch),
                        now,
                        &mut presses,
                    ),
                    WorldEvent::MouseMove(..) | WorldEvent::Button(..) => {
                        driver.apply_notice(Notice::Mouse, Some(epoch), now, &mut presses);
                    }
                }
                ev_index += 1;
            }
            let now = at(tick);
            if tick == 0 || driver.tick_due(now) {
                let activity = driver.begin_tick();
                let (position_changed, buttons_changed) = cursor_tick(
                    &mut last_position,
                    &mut last_buttons,
                    ev_position,
                    ev_buttons,
                    f64::from((tick * POLL_MS) as u32),
                    &mut moves,
                    &mut clicks,
                );
                let active = position_changed || buttons_changed || activity;
                driver.finish_tick(now, active, false);
                let expected = active.then(|| at(tick + 1));
                assert_eq!(
                    driver.next_tick(),
                    expected,
                    "pending tick seed {seed} tick {tick}"
                );
            }
        }
        assert_eq!(
            presses, reference_presses,
            "keyboard mismatch for seed {seed}"
        );
        assert_eq!(moves, reference_moves, "moves mismatch for seed {seed}");
        assert_eq!(clicks, reference_clicks, "clicks mismatch for seed {seed}");
    }
}

fn legacy_key_calls_per_poll() -> u64 {
    if cfg!(target_os = "macos") {
        208
    } else if cfg!(windows) {
        256
    } else {
        1
    }
}

fn legacy_mouse_calls_per_poll() -> u64 {
    if cfg!(any(target_os = "macos", windows)) {
        6
    } else {
        1
    }
}

struct Workload {
    name: &'static str,
    events: Vec<(Duration, WorldEvent)>,
}

fn typing_workload(hours: u64) -> Workload {
    let mut events = Vec::new();
    for minute in 0..hours * 60 {
        let burst = Duration::from_secs(minute * 60 + 5);
        for keystroke in 0..120u64 {
            let at = burst + Duration::from_millis(keystroke * 1000 / 6);
            events.push((at, WorldEvent::Key(TestKey::A, true)));
            events.push((
                at + Duration::from_millis(90),
                WorldEvent::Key(TestKey::A, false),
            ));
        }
    }
    Workload {
        name: "typing",
        events,
    }
}

fn cursor_workload(hours: u64) -> Workload {
    let mut events = Vec::new();
    let cycles = hours * 3600 / 4;
    for cycle in 0..cycles {
        let start = Duration::from_secs(cycle * 4);
        for step in 0..125u64 {
            events.push((
                start + Duration::from_millis(step * 8),
                WorldEvent::MouseMove(
                    0.25 + (step as f64) / 125.0 * 0.25,
                    0.5 + ((step * 7) % 125) as f64 / 125.0 * 0.1,
                ),
            ));
        }
        events.push((
            start + Duration::from_millis(1200),
            WorldEvent::Button(0, true),
        ));
        events.push((
            start + Duration::from_millis(1216),
            WorldEvent::Button(0, false),
        ));
    }
    Workload {
        name: "cursor",
        events,
    }
}

fn idle_workload() -> Workload {
    Workload {
        name: "idle",
        events: Vec::new(),
    }
}

struct LegacyResult {
    presses: Vec<KeyPressEvent>,
    moves: Vec<CursorMoveEvent>,
    clicks: Vec<CursorClickEvent>,
    ticks: u64,
    wall: Duration,
}

fn run_legacy(hours: u64, workload: &Workload, start: Instant) -> LegacyResult {
    let end = start + Duration::from_secs(hours * 3600);
    let mut presses = Vec::new();
    let mut moves = Vec::new();
    let mut clicks = Vec::new();
    let mut held = Vec::new();
    let mut last_position = Some((0.5, 0.5));
    let mut last_buttons = [false; 3];
    let mut keys = [false; 6];
    let mut position = (0.5, 0.5);
    let mut buttons = [false; 3];
    let mut index = 0usize;
    let mut ticks = 0u64;
    let poll_order = [
        TestKey::A,
        TestKey::B,
        TestKey::C,
        TestKey::D,
        TestKey::LShift,
        TestKey::Space,
    ];
    let wall = Instant::now();
    let mut tick = 1u64;
    loop {
        let t = start + Duration::from_millis(tick * POLL_MS);
        if t > end {
            break;
        }
        while index < workload.events.len() && start + workload.events[index].0 <= t {
            apply_world_event(
                workload.events[index].1,
                &mut keys,
                &mut position,
                &mut buttons,
            );
            index += 1;
        }
        let current = held_from_state(&keys, &poll_order);
        let time_ms = (tick * POLL_MS) as f64;
        super::super::push_key_changes(&held, &current, time_ms, &mut presses);
        held = current;
        cursor_tick(
            &mut last_position,
            &mut last_buttons,
            position,
            buttons,
            time_ms,
            &mut moves,
            &mut clicks,
        );
        tick += 1;
        ticks += 1;
    }
    LegacyResult {
        presses,
        moves,
        clicks,
        ticks,
        wall: wall.elapsed(),
    }
}

struct EventDrivenResult {
    presses: Vec<KeyPressEvent>,
    moves: Vec<CursorMoveEvent>,
    clicks: Vec<CursorClickEvent>,
    stats: InputStats,
    wakes: u64,
    wall: Duration,
}

fn run_event_driven(hours: u64, workload: &Workload, start: Instant) -> EventDrivenResult {
    let end = start + Duration::from_secs(hours * 3600);
    let (_tx, rx) = flume::unbounded::<Notice>();
    let mut driver = InputDriver::for_test(Some(rx), vec![]);
    driver.reset_held_silently(vec![]);
    driver.pending_tick = Some(start + Duration::from_millis(POLL_MS));
    driver.drop_before = Some(start);
    let mut presses = Vec::new();
    let mut moves = Vec::new();
    let mut clicks = Vec::new();
    let mut last_position = Some((0.5, 0.5));
    let mut last_buttons = [false; 3];
    let mut keys = [false; 6];
    let mut position = (0.5, 0.5);
    let mut buttons = [false; 3];
    let mut last_shape_check = start;
    let mut last_activity = start;
    let mut have_cursor = false;
    let mut index = 0usize;
    let mut now = start;
    let mut notified = false;
    let mut dirty_since_tick = false;
    let mut wakes = 0u64;
    let wall = Instant::now();
    loop {
        let next_event_time = workload
            .events
            .get(index)
            .map(|(at, _)| start + *at)
            .unwrap_or(end)
            .min(end);
        let interval = super::super::stationary_shape_check_interval(
            now.saturating_duration_since(last_activity),
        );
        let timer_deadline = match driver.next_tick() {
            Some(tick) => tick,
            None => last_shape_check + interval,
        }
        .min(end);
        let next_wake = next_event_time.min(timer_deadline);
        if now >= end || (next_wake >= end && index >= workload.events.len()) {
            break;
        }
        if next_wake > now {
            now = next_wake;
        }
        let mut deliver_notice = false;
        while index < workload.events.len() && start + workload.events[index].0 <= now {
            let (event_time, event) = workload.events[index];
            apply_world_event(event, &mut keys, &mut position, &mut buttons);
            match event {
                WorldEvent::Key(key, down) => {
                    deliver_notice = true;
                    driver.apply_notice(
                        Notice::Key {
                            key: key.keycode(),
                            down,
                            at: start + event_time,
                        },
                        Some(start),
                        now,
                        &mut presses,
                    );
                }
                WorldEvent::MouseMove(..) | WorldEvent::Button(..) => {
                    dirty_since_tick = true;
                    if !notified {
                        notified = true;
                        deliver_notice = true;
                        driver.apply_notice(Notice::Mouse, Some(start), now, &mut presses);
                    }
                }
            }
            index += 1;
        }
        let timer_woke = timer_deadline <= now;
        if !(deliver_notice || timer_woke || driver.tick_due(now)) {
            continue;
        }
        wakes += 1;
        if driver.tick_due(now) || timer_woke {
            let activity = driver.begin_tick() || std::mem::take(&mut dirty_since_tick);
            let (moved, changed) = cursor_tick(
                &mut last_position,
                &mut last_buttons,
                position,
                buttons,
                now.saturating_duration_since(start).as_secs_f64() * 1000.0,
                &mut moves,
                &mut clicks,
            );
            let interval = super::super::stationary_shape_check_interval(
                now.saturating_duration_since(last_activity),
            );
            let shape_due =
                !have_cursor || now.saturating_duration_since(last_shape_check) >= interval;
            if moved || changed {
                last_activity = now;
            }
            if shape_due {
                last_shape_check = now;
                have_cursor = true;
            }
            let active = moved || changed || activity;
            driver.finish_tick(now, active, false);
            if !active {
                notified = false;
            }
        }
    }
    EventDrivenResult {
        presses,
        moves,
        clicks,
        stats: driver.stats(),
        wakes,
        wall: wall.elapsed(),
    }
}

#[test]
#[ignore = "synthetic 4h benchmark harness"]
fn synthetic_four_hour_benchmark() {
    let hours = 4;
    let start = Instant::now();
    let workloads = [
        idle_workload(),
        typing_workload(hours),
        cursor_workload(hours),
    ];
    for workload in workloads {
        let legacy = run_legacy(hours, &workload, start);
        let driven = run_event_driven(hours, &workload, start);
        let legacy_key_queries = legacy.ticks * legacy_key_calls_per_poll();
        let legacy_mouse_calls = legacy.ticks * legacy_mouse_calls_per_poll();
        let driven_key_queries = driven.stats.snapshot_polls * legacy_key_calls_per_poll();
        let driven_mouse_calls = driven.stats.ticks * legacy_mouse_calls_per_poll();
        let key_sequence = |presses: &[KeyPressEvent]| {
            presses
                .iter()
                .map(|press| (press.key.clone(), press.key_code.clone(), press.down))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            key_sequence(&legacy.presses),
            key_sequence(&driven.presses),
            "{} key sequence mismatch",
            workload.name
        );
        let moves_match = legacy.moves.len() == driven.moves.len()
            && legacy
                .moves
                .iter()
                .zip(&driven.moves)
                .all(|(before, after)| {
                    before.cursor_id == after.cursor_id
                        && before.x == after.x
                        && before.y == after.y
                        && (before.time_ms - after.time_ms).abs() < 1e-6
                });
        assert!(moves_match, "{} move mismatch", workload.name);
        let clicks_match = legacy.clicks.len() == driven.clicks.len()
            && legacy
                .clicks
                .iter()
                .zip(&driven.clicks)
                .all(|(before, after)| {
                    before.down == after.down
                        && before.cursor_num == after.cursor_num
                        && before.cursor_id == after.cursor_id
                        && (before.time_ms - after.time_ms).abs() < 1e-6
                });
        assert!(clicks_match, "{} click mismatch", workload.name);
        eprintln!(
            "BENCH workload={} BEFORE ticks={} key_queries={} mouse_calls={} wakes={} events(key/move/click)={}/{}/{} harness_wall_ms={:.2}",
            workload.name,
            legacy.ticks,
            legacy_key_queries,
            legacy_mouse_calls,
            legacy.ticks,
            legacy.presses.len(),
            legacy.moves.len(),
            legacy.clicks.len(),
            legacy.wall.as_secs_f64() * 1000.0,
        );
        eprintln!(
            "BENCH workload={} AFTER  ticks={} key_queries={} mouse_calls={} wakes={} key_notices={} mouse_notices={} snapshot_polls={} events(key/move/click)={}/{}/{} harness_wall_ms={:.2}",
            workload.name,
            driven.stats.ticks,
            driven_key_queries,
            driven_mouse_calls,
            driven.wakes,
            driven.stats.key_notices,
            driven.stats.mouse_notices,
            driven.stats.snapshot_polls,
            driven.presses.len(),
            driven.moves.len(),
            driven.clicks.len(),
            driven.wall.as_secs_f64() * 1000.0,
        );
    }
}
