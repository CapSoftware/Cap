//! Random walks over a meeting's microphone watch, with the glue in
//! `Meetings::watch_mic` and `Meetings::move_mic` (meetings/mod.rs) copied
//! as it is: once a second the watch may look, the first stalled try on the
//! meeting's own microphone reopens it without a look, a Switch moves the
//! feed, and `mic_moved` makes the watch look for the own one every 5 s.
//! The world plugs and unplugs microphones, kills and revives them and moves
//! the default. BH_SEEDS walks; failures print their seed and the last steps.

use super::*;
use std::time::{Duration, Instant};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: u64) -> u64 {
        if n == 0 { 0 } else { self.next() % n }
    }
    fn chance(&mut self, p: u64) -> bool {
        self.below(100) < p
    }
}

const DEVICES: [&str; 4] = ["MacBook Pro Microphone", "USB Mic", "AirPods Pro", "C920"];
/// The capture's STALL_AFTER (meetings/capture.rs).
const STALL_AFTER: u64 = 3;

struct World {
    listed: [bool; 4],
    working: [bool; 4],
    default: Option<usize>,
}

impl World {
    fn names(&self) -> Vec<String> {
        (0..4)
            .filter(|&i| self.listed[i])
            .map(|i| DEVICES[i].to_string())
            .collect()
    }
    fn default_name(&self) -> Option<String> {
        self.default
            .filter(|&i| self.listed[i])
            .map(|i| DEVICES[i].to_string())
    }
    fn delivers(&self, name: Option<&str>) -> bool {
        name.and_then(|n| DEVICES.iter().position(|d| *d == n))
            .is_some_and(|i| self.listed[i] && self.working[i])
    }
}

struct Meeting {
    current: Option<String>,
    own: Option<String>,
    moved: Option<String>,
    watch: MicWatch,
    back: OwnReturn,
    last_data: u64,
    started: u64,
    moves: Vec<(u64, String)>,
}

fn walk(seed: u64) -> Result<(), (u64, String, Vec<String>)> {
    let mut rng = Rng(seed ^ 0x51ed_270b_27a4_5d63);
    let mut world = World {
        listed: [true, rng.chance(60), rng.chance(40), rng.chance(40)],
        working: [true; 4],
        default: Some(0),
    };
    if rng.chance(40) {
        let i = rng.below(4) as usize;
        if world.listed[i] {
            world.default = Some(i);
        }
    }
    // Start: Auto takes the feed's device or the default; Named its name.
    let own = if rng.chance(50) {
        world.default_name()
    } else {
        let i = rng.below(4) as usize;
        world.listed[i].then(|| DEVICES[i].to_string()).or(world.default_name())
    };
    let mut m = Meeting {
        current: own.clone(),
        own,
        moved: None,
        watch: MicWatch::default(),
        back: OwnReturn::default(),
        last_data: 0,
        started: 0,
        moves: Vec::new(),
    };
    let t0 = Instant::now();
    let mut log: Vec<String> = Vec::new();
    let mut static_since = 0u64;
    let seconds = 600 + rng.below(1800);
    for t in 1..=seconds {
        // The world changes now and then.
        if rng.chance(4) {
            let i = rng.below(4) as usize;
            let what = rng.below(5);
            match what {
                0 => world.listed[i] = !world.listed[i],
                1 => world.working[i] = !world.working[i],
                2 => world.default = Some(i).filter(|&i| world.listed[i]).or(world.default),
                3 if i != 0 => {
                    world.listed[i] = true;
                    world.working[i] = true;
                    world.default = Some(i);
                }
                _ => world.working[i] = true,
            }
            if !world.default.is_some_and(|d| world.listed[d]) {
                world.default = (0..4).find(|&d| world.listed[d]);
            }
            static_since = t;
            log.push(format!(
                "t={t} world listed={:?} working={:?} default={:?}",
                world.names(),
                world.working,
                world.default_name()
            ));
        }
        // The capture: callbacks while the feed's device delivers.
        if world.delivers(m.current.as_deref()) {
            m.last_data = t;
        }
        let stalled = t.saturating_sub(m.last_data.max(m.started)) > STALL_AFTER;
        // watch_mic
        if m.moved.is_some() && m.moved != m.current {
            m.moved = None;
        }
        let away = m.moved.is_some();
        let now = t0 + Duration::from_secs(t);
        if let Some(tries) = m.watch.due(now, stalled, away) {
            let (listed, default) = if tries == 1
                && m.own.is_some()
                && m.current == m.own
            {
                (vec![m.own.clone().unwrap()], None)
            } else {
                let mut listed = world.names();
                // is_connected adds the own and current ones when present
                for name in [m.own.clone(), m.current.clone()].into_iter().flatten() {
                    if !listed.contains(&name) && world.delivers(Some(&name)) {
                        listed.push(name);
                    }
                }
                (listed, world.default_name())
            };
            // move_mic
            let step = decide(
                &mut m.back,
                m.own.as_deref(),
                m.current.as_deref(),
                &listed,
                default.as_deref(),
                (tries > 0).then_some(tries),
            );
            match &step {
                Some(MicMove::Reopen(name)) => {
                    log.push(format!("t={t} reopen {name} (tries {tries})"));
                }
                Some(MicMove::Switch(name)) => {
                    if !world.names().contains(name) {
                        return Err((
                            t,
                            format!("switched to {name}, which is not plugged in"),
                            log,
                        ));
                    }
                    log.push(format!("t={t} switch {:?} -> {name} (tries {tries})", m.current));
                    if m.own.is_none() {
                        m.own = Some(name.clone());
                    }
                    m.moves.push((t, name.clone()));
                    m.current = Some(name.clone());
                    m.moved = (m.own.as_deref() != Some(name.as_str())).then(|| name.clone());
                }
                None => {}
            }
            m.watch.done();
        }
        // Invariants over a world that has stood still for a minute.
        let calm = t - static_since;
        if calm == 60 {
            let any_working = (0..4).any(|i| world.listed[i] && world.working[i]);
            let k1 = std::env::var("BH_SKIP_K1").is_ok()
                && m.current.is_some()
                && m.current == world.default_name()
                && !world.delivers(m.current.as_deref());
            if any_working && !world.delivers(m.current.as_deref()) && !k1 {
                let usable_default = world.default.is_some_and(|d| world.working[d]);
                return Err((
                    t,
                    format!(
                        "a minute with a working microphone plugged in, but the meeting is on {:?}, which sends nothing (own {:?}, default {:?} {})",
                        m.current,
                        m.own,
                        world.default_name(),
                        if usable_default { "works" } else { "dead" },
                    ),
                    log,
                ));
            }
            let own_ok = world.delivers(m.own.as_deref());
            if own_ok && m.current != m.own && !m.back.failed {
                return Err((
                    t,
                    format!(
                        "own microphone {:?} is plugged in and works, but the meeting stays on {:?}",
                        m.own, m.current
                    ),
                    log,
                ));
            }
        }
        if calm >= 60 {
            let recent = m.moves.iter().filter(|(at, _)| *at > t.saturating_sub(60)).count();
            if recent > 1 && m.moves.iter().rev().take(2).all(|(at, _)| *at > static_since + 30) {
                return Err((t, format!("{recent} moves in a minute of a world standing still"), log));
            }
        }
    }
    Ok(())
}

#[test]
fn bughunt_mic_watch_random_walks() {
    let seeds: u64 = std::env::var("BH_SEEDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(300);
    let start: u64 = std::env::var("BH_SEED_START")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let mut failed: Vec<(u64, String)> = Vec::new();
    for seed in start..start + seeds {
        if let Err((t, error, log)) = walk(seed) {
            if failed.len() < 5 {
                eprintln!("SEED {seed} t={t}: {error}");
                for line in log.iter().rev().take(12).rev() {
                    eprintln!("    {line}");
                }
            }
            failed.push((seed, error));
        }
    }
    let mut kinds: Vec<String> = failed
        .iter()
        .map(|(_, e)| e.split([',', '(']).next().unwrap_or("").to_string())
        .collect();
    kinds.sort();
    kinds.dedup();
    eprintln!(
        "{} of {seeds} walks failed; kinds: {kinds:?}; seeds: {:?}",
        failed.len(),
        failed.iter().take(30).map(|(s, _)| *s).collect::<Vec<_>>()
    );
    assert!(failed.is_empty());
}
