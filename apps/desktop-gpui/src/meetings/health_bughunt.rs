//! Random walks over the live meeting's warning line (`Hysteresis`) and the
//! computer-audio watchdog. BH_SEEDS walks.

use super::*;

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

fn pool() -> Vec<Concern> {
    vec![
        Concern::MicPermission,
        Concern::NoMicrophone,
        Concern::MicNotWorking,
        Concern::NotHearingApp(Some("Zoom".into())),
        Concern::NotHearingApp(None),
        Concern::SystemFailed("a".into()),
        Concern::CloudCatchingUp,
        Concern::CloudLocal,
        Concern::WordsMissing,
        Concern::MicSilent,
    ]
}

fn seeds() -> u64 {
    std::env::var("BH_SEEDS").ok().and_then(|s| s.parse().ok()).unwrap_or(300)
}

#[test]
fn bughunt_hysteresis_random_walks() {
    let pool = pool();
    let mut failures = Vec::new();
    for seed in 0..seeds() {
        let mut rng = Rng(seed ^ 0xabcdef);
        let t0 = Instant::now();
        let mut h = Hysteresis::default();
        let mut on: Vec<bool> = vec![false; pool.len()];
        // when each concern last became present / absent (ms)
        let mut since: Vec<u64> = vec![0; pool.len()];
        let mut gone_at: Vec<Option<u64>> = vec![None; pool.len()];
        let mut was_shown: Vec<bool> = vec![false; pool.len()];
        let mut t = 0u64;
        for _ in 0..2000 {
            t += 100 + rng.below(1500);
            for i in 0..pool.len() {
                if rng.chance(4) {
                    on[i] = !on[i];
                    if on[i] {
                        since[i] = t;
                    } else {
                        gone_at[i] = Some(t);
                    }
                }
            }
            let now_set: Vec<Concern> =
                (0..pool.len()).filter(|&i| on[i]).map(|i| pool[i].clone()).collect();
            let mut sorted = now_set.clone();
            sorted.sort_by_key(Concern::kind);
            let shown = h.update(t0 + Duration::from_millis(t), &sorted);
            for w in shown.windows(2) {
                if w[0].kind() > w[1].kind() {
                    failures.push((seed, format!("not most urgent first: {shown:?}")));
                }
            }
            for i in 0..pool.len() {
                let c = &pool[i];
                let is_shown = shown.contains(c);
                // A concern of the same kind that started earlier shares the clock.
                let kind_since = (0..pool.len())
                    .filter(|&j| on[j] && pool[j].kind() == c.kind())
                    .map(|j| since[j])
                    .min()
                    .unwrap_or(since[i]);
                if on[i] && t - kind_since >= c.delay().as_millis() as u64 && !is_shown {
                    failures.push((seed, format!("{c:?} present for {} ms, not shown", t - kind_since)));
                }
                if !on[i] && is_shown {
                    let lingered = gone_at[i].map_or(u64::MAX, |g| t - g);
                    if !c.lingers() || lingered >= LINGER.as_millis() as u64 + 1600 || !was_shown[i] {
                        failures.push((
                            seed,
                            format!("{c:?} shown {lingered} ms after it cleared (was shown {})", was_shown[i]),
                        ));
                    }
                }
                was_shown[i] = is_shown;
            }
            if failures.len() > 50 {
                break;
            }
        }
    }
    let mut kinds: Vec<String> = failures.iter().map(|(_, e)| e.split(" ").take(3).collect::<Vec<_>>().join(" ")).collect();
    kinds.sort();
    kinds.dedup();
    for (s, e) in failures.iter().take(8) {
        eprintln!("SEED {s}: {e}");
    }
    eprintln!("hysteresis: {} failures; kinds {kinds:?}", failures.len());
    assert!(failures.is_empty());
}

#[test]
fn bughunt_watchdog_random_walks() {
    let mut failures = Vec::new();
    for seed in 0..seeds() {
        let mut rng = Rng(seed ^ 0x5eed);
        let t0 = Instant::now();
        let mut w = Watchdog::default();
        let mut t = 0u64;
        let mut real_at = 0u64;
        let mut sound_at = 0u64;
        let mut dead = false;
        let mut call = true;
        let mut dead_since: Option<u64> = None;
        let mut last_restart: Option<u64> = None;
        for _ in 0..3000 {
            t += 1000;
            if rng.chance(2) {
                dead = !dead;
            }
            if rng.chance(1) {
                call = !call;
            }
            if !dead {
                real_at = t;
                if rng.chance(70) {
                    sound_at = t;
                }
                dead_since = None;
            } else if dead_since.is_none() {
                dead_since = Some(t);
            }
            let view = TapView {
                call,
                since_real: Some(Duration::from_millis(t - real_at)),
                since_sound: Some(Duration::from_millis(t - sound_at)),
                remote_speaking: rng.chance(20),
                gave_up: false,
                playing_elsewhere: false,
            };
            let v = w.check(t0 + Duration::from_millis(t), view);
            if v.restart {
                last_restart = Some(t);
                // a restart brings a dead tap back half the time
                if rng.chance(50) {
                    dead = false;
                }
            }
            if call && t - real_at >= 10_000 && !v.not_hearing {
                failures.push((seed, format!("call on, no audio for {} ms, no warning", t - real_at)));
            }
            if w.restarts > RESTARTS_MAX || w.quiet_restarts > RESTARTS_MAX {
                failures.push((seed, format!("restarts over the cap: {} / {}", w.restarts, w.quiet_restarts)));
            }
            // A dead capture during a call is restarted within its gap while
            // restarts remain.
            if call
                && dead
                && w.restarts < RESTARTS_MAX
                && t - real_at >= 5_000
                && last_restart.is_none_or(|r| t - r > 130_000)
            {
                failures.push((seed, format!("dead during a call for {} ms, no restart for over 130 s", t - real_at)));
            }
            if failures.len() > 50 {
                break;
            }
        }
    }
    for (s, e) in failures.iter().take(8) {
        eprintln!("SEED {s}: {e}");
    }
    eprintln!("watchdog: {} failures", failures.len());
    assert!(failures.is_empty());
}
