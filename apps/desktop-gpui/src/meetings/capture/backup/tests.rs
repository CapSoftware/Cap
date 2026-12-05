use super::*;

const SECOND: u64 = RATE as u64;

fn shared(
    segments: flume::Sender<SegmentJob>,
    events: flume::Sender<CaptureEvent>,
    missed: flume::Sender<super::super::super::engine::Missed>,
) -> Shared {
    Shared {
        origin: Timestamps::now(),
        audio_dir: None,
        suffix: String::new(),
        offset: 0,
        live_partials: false,
        segments,
        partials: flume::bounded(1).0,
        missed,
        engine_busy: Arc::new(AtomicBool::new(false)),
        events,
        mic_zeros: Arc::default(),
        mic_signal: Arc::default(),
    }
}

struct Rig {
    pair: Pair,
    segments: flume::Receiver<SegmentJob>,
    events: flume::Receiver<CaptureEvent>,
    missed: flume::Receiver<super::super::super::engine::Missed>,
    spans: BackupSpans,
}

fn rig() -> Rig {
    let (segments_tx, segments) = flume::unbounded();
    let (events_tx, events) = flume::unbounded();
    let (missed_tx, missed) = flume::unbounded();
    let spans = BackupSpans::default();
    let mut pair = Pair::new(
        shared(segments_tx, events_tx, missed_tx),
        Arc::new(SourceCounters::default()),
        None,
        Arc::default(),
        spans.clone(),
    );
    pair.find_again = true;
    Rig {
        pair,
        segments,
        events,
        missed,
        spans,
    }
}

/// Noise at `amplitude`, `seconds` long: loud noise is speech to the
/// segmenter, quiet noise its floor.
fn noise(seed: u32, amplitude: f32, seconds: f64) -> Vec<f32> {
    let mut state = seed | 1;
    (0..(seconds * f64::from(RATE)) as usize)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            (state as f32 / u32::MAX as f32 * 2.0 - 1.0) * amplitude
        })
        .collect()
}

/// A second of floor, two of speech, a second of floor.
fn utterance(seed: u32) -> Vec<f32> {
    let mut out = noise(seed, 0.001, 1.0);
    out.extend(noise(seed.wrapping_add(1), 0.3, 2.0));
    out.extend(noise(seed.wrapping_add(2), 0.001, 1.0));
    out
}

/// Hands `samples` to a lane in 10 ms batches from `at`, as if they had
/// just arrived.
fn feed(rig: &mut Rig, pick: Pick, at: u64, samples: &[f32]) {
    let mut position = at;
    for chunk in samples.chunks(160) {
        let now = Instant::now();
        let sound = chunk.iter().any(|x| x.abs() > SOUND_PEAK);
        let lane = match pick {
            Pick::Primary => &mut rig.pair.primary,
            Pick::Backup => &mut rig.pair.backup,
        };
        lane.last_data = Some(now);
        if chunk.iter().any(|x| *x != 0.0) {
            lane.last_nonzero = now;
        }
        if sound {
            lane.last_sound = now;
            lane.sound_end = position + chunk.len() as u64;
        }
        let peak = chunk.iter().fold(0f32, |peak, x| peak.max(x.abs()));
        let rms = (chunk.iter().map(|x| x * x).sum::<f32>() / chunk.len() as f32).sqrt();
        if SignalFrame::new(rms, peak).loud() {
            lane.loud_end = position + chunk.len() as u64;
        }
        match pick {
            Pick::Primary => rig.pair.on_primary_placed(position, chunk),
            Pick::Backup => rig.pair.on_backup(position, chunk),
        }
        position += chunk.len() as u64;
    }
}

/// `by` before `now` (an `Instant` is never subtracted directly).
fn before(now: Instant, by: Duration) -> Instant {
    now.checked_sub(by)
        .expect("the test clock reaches back that far")
}

fn jobs(rig: &Rig) -> Vec<SegmentJob> {
    rig.segments.try_iter().collect()
}

#[test]
fn the_backup_is_picked_only_while_the_own_microphone_fails_and_it_is_well() {
    let now = Instant::now();
    let error = SourceHealth::Error(HealthIssue::NoCallbacks);
    let mut since = None;
    for (primary, backup, picked) in [
        (SourceHealth::Ok, SourceHealth::Ok, Pick::Primary),
        (SourceHealth::Starting, SourceHealth::Ok, Pick::Primary),
        (error.clone(), SourceHealth::Ok, Pick::Backup),
        (SourceHealth::Silent, SourceHealth::Ok, Pick::Backup),
        (error.clone(), SourceHealth::Starting, Pick::Primary),
        (error.clone(), SourceHealth::Silent, Pick::Primary),
        (error.clone(), error.clone(), Pick::Primary),
    ] {
        assert_eq!(
            choose(Pick::Primary, &primary, true, &backup, &mut since, now),
            picked,
            "{primary:?} with a backup {backup:?}"
        );
    }
}

#[test]
fn the_own_microphone_comes_back_after_three_seconds_well() {
    let now = Instant::now();
    let mut since = None;
    let ok = SourceHealth::Ok;
    assert_eq!(
        choose(Pick::Backup, &ok, true, &ok, &mut since, now),
        Pick::Backup
    );
    assert_eq!(
        choose(
            Pick::Backup,
            &ok,
            true,
            &ok,
            &mut since,
            now + Duration::from_millis(2_900)
        ),
        Pick::Backup
    );
    // Failing again starts the wait over.
    assert_eq!(
        choose(
            Pick::Backup,
            &SourceHealth::Silent,
            true,
            &ok,
            &mut since,
            now + Duration::from_secs(3)
        ),
        Pick::Backup
    );
    assert_eq!(
        choose(
            Pick::Backup,
            &ok,
            true,
            &ok,
            &mut since,
            now + Duration::from_secs(4)
        ),
        Pick::Backup
    );
    assert_eq!(
        choose(
            Pick::Backup,
            &ok,
            true,
            &ok,
            &mut since,
            now + Duration::from_secs(7)
        ),
        Pick::Primary
    );
    // Well by its rules but with no sound since it failed (moved onto an
    // input that sends only zeros): not taken back.
    let mut since = None;
    for later in [0, 4, 8] {
        assert_eq!(
            choose(
                Pick::Backup,
                &ok,
                false,
                &ok,
                &mut since,
                now + Duration::from_secs(later)
            ),
            Pick::Backup
        );
    }
    // A backup that fails hands the track back at once.
    let mut since = None;
    let error = SourceHealth::Error(HealthIssue::NoCallbacks);
    assert_eq!(
        choose(Pick::Backup, &error, true, &error, &mut since, now),
        Pick::Primary
    );
}

#[test]
fn both_well_the_words_are_the_own_microphones_only() {
    let mut rig = rig();
    let own = utterance(7);
    let other = utterance(99);
    feed(&mut rig, Pick::Primary, 0, &own);
    feed(&mut rig, Pick::Backup, 0, &other);
    rig.pair.tick(Instant::now());
    let segments = jobs(&rig);
    assert_eq!(rig.pair.pick, Pick::Primary);
    assert_eq!(segments.len(), 1);
    let start = segments[0].start_sample as usize;
    assert_eq!(
        segments[0].samples,
        own[start..start + segments[0].samples.len()].to_vec()
    );
    assert!(rig.spans.lock().unwrap().via.is_empty());
    assert_eq!(rig.pair.out.aligner.written(), own.len() as u64);
}

#[test]
fn a_stalled_own_microphone_is_filled_from_the_backup_with_no_gap() {
    let mut rig = rig();
    let own = noise(3, 0.01, 2.0);
    feed(&mut rig, Pick::Primary, 0, &own);
    // The backup keeps going for four more seconds, with words in them.
    let mut other = noise(5, 0.01, 2.0);
    other.extend(utterance(11));
    feed(&mut rig, Pick::Backup, 0, &other);
    let stalled = Instant::now() + STALL_AFTER + Duration::from_millis(100);
    rig.pair.primary.last_data = Some(Instant::now());
    rig.pair.backup.last_data = Some(stalled);
    rig.pair.backup.last_sound = stalled;
    rig.pair.tick(stalled);
    assert_eq!(rig.pair.pick, Pick::Backup);
    let written = rig.pair.out.aligner.written();
    assert_eq!(
        written,
        other.len() as u64,
        "the track runs on to the backup's end"
    );
    assert_eq!(
        rig.pair.out.aligner.stats().padded_samples,
        0,
        "no silence at the join"
    );
    // The fill is the backup's own words, from where the own one stopped.
    let segments = jobs(&rig);
    assert_eq!(segments.len(), 1);
    assert!(segments[0].start_sample >= own.len() as u64 - RATE as u64 / 2);
    assert_eq!(
        rig.spans.lock().unwrap().via.as_slice(),
        [(own.len() as u64, u64::MAX)]
    );
}

#[test]
fn a_silent_own_microphone_gets_the_backups_words_after_its_last_sound_once() {
    let mut rig = rig();
    // The own microphone says something, then goes to exact zeros.
    let said = utterance(21);
    feed(&mut rig, Pick::Primary, 0, &said);
    let zeros = vec![0.0f32; 6 * SECOND as usize];
    feed(&mut rig, Pick::Primary, said.len() as u64, &zeros);
    let own_words = jobs(&rig);
    assert_eq!(own_words.len(), 1);
    let own_end = own_words[0].start_sample + own_words[0].samples.len() as u64;
    // The backup heard the same words, then more while the own one was cut.
    let mut heard = said.clone();
    heard.extend(utterance(33));
    heard.extend(noise(34, 0.001, 2.0));
    feed(&mut rig, Pick::Backup, 0, &heard);
    // The cut-off rule says so.
    let now = Instant::now();
    rig.pair.primary.zeros_from.set(true);
    rig.pair.primary.health(now);
    rig.pair.primary.last_nonzero = before(now, ZEROS_AFTER);
    rig.pair.tick(now);
    assert_eq!(rig.pair.pick, Pick::Backup);
    let filled = jobs(&rig);
    assert_eq!(
        filled.len(),
        1,
        "the words said while cut off, and nothing twice"
    );
    assert!(
        filled[0].start_sample >= own_end,
        "found again from {} but the own words end at {own_end}",
        filled[0].start_sample
    );
    let span = rig.spans.lock().unwrap().via[0];
    assert!(span.0 >= own_end && span.0 <= said.len() as u64 + AFTER_LAST_SOUND);
}

#[test]
fn the_own_microphone_takes_the_track_back_and_the_span_closes() {
    let mut rig = rig();
    feed(&mut rig, Pick::Primary, 0, &noise(1, 0.01, 1.0));
    feed(&mut rig, Pick::Backup, 0, &noise(2, 0.01, 5.0));
    let later = Instant::now() + STALL_AFTER + Duration::from_millis(100);
    rig.pair.backup.last_data = Some(later);
    rig.pair.backup.last_sound = later;
    rig.pair.tick(later);
    assert_eq!(rig.pair.pick, Pick::Backup);
    let back_at = rig.pair.out.aligner.written();
    // The own one delivers again and stays well three seconds.
    feed(&mut rig, Pick::Primary, back_at, &noise(4, 0.01, 0.5));
    let now = Instant::now();
    rig.pair.backup.last_data = Some(now);
    rig.pair.tick(now);
    assert_eq!(rig.pair.pick, Pick::Backup);
    rig.pair.primary.last_data = Some(now + RETURN_AFTER);
    rig.pair.backup.last_data = Some(now + RETURN_AFTER);
    rig.pair.tick(now + RETURN_AFTER);
    assert_eq!(rig.pair.pick, Pick::Primary);
    let spans = rig.spans.lock().unwrap().via.clone();
    assert_eq!(spans.len(), 1);
    // The span closes where the track came back; the microphone's own audio
    // since then follows from its ring, with no silence put in.
    assert!(spans[0].1 < rig.pair.out.aligner.written());
    assert_eq!(rig.pair.out.aligner.stats().padded_samples, 0);
    let told: Vec<bool> = rig
        .events
        .try_iter()
        .filter_map(|e| match e {
            CaptureEvent::Backup { in_use, .. } => Some(in_use),
            _ => None,
        })
        .collect();
    assert_eq!(told.iter().filter(|u| **u).count(), 1);
    assert_eq!(told.last(), Some(&false));
}

#[test]
fn a_switch_fades_the_incoming_microphone_in_over_ten_ms() {
    let mut rig = rig();
    feed(&mut rig, Pick::Primary, 0, &[0.5; 1600]);
    rig.pair.pick = Pick::Backup;
    rig.pair.ramp = RAMP_SAMPLES;
    rig.pair.emit(1600, &[0.5; 320]);
    let out = &rig.pair.out.out;
    assert_eq!(out.len(), 320);
    assert_eq!(out[0], 0.0);
    assert!(out[RAMP_SAMPLES / 2] > 0.2 && out[RAMP_SAMPLES / 2] < 0.3);
    assert_eq!(out[RAMP_SAMPLES], 0.5);
    assert_eq!(rig.pair.out.aligner.written(), 1920);
}

#[test]
fn audio_the_track_already_holds_is_not_written_twice() {
    let mut rig = rig();
    feed(&mut rig, Pick::Primary, 0, &noise(1, 0.01, 1.0));
    rig.pair.emit(SECOND - 80, &[0.1; 160]);
    assert_eq!(rig.pair.out.aligner.written(), SECOND + 80);
    assert_eq!(rig.pair.out.aligner.stats().skipped_samples, 0);
}

#[test]
fn the_ring_keeps_the_last_stretch_by_position() {
    let mut ring = Ring::default();
    ring.push(100, &[0.5; 10]);
    ring.push(120, &[0.25; 10]);
    assert_eq!(ring.start, 100);
    assert_eq!(ring.end(), 130);
    let (at, samples) = ring.read(105, 125);
    assert_eq!(at, 105);
    assert_eq!(samples.len(), 20);
    assert!((samples[0] - 0.5).abs() < 1e-3);
    assert_eq!(samples[6], 0.0);
    assert!((samples[19] - 0.25).abs() < 1e-3);
    ring.push(130, &vec![0.0; RING_SAMPLES]);
    assert_eq!(ring.samples.len(), RING_SAMPLES);
    assert_eq!(ring.end(), 130 + RING_SAMPLES as u64);
    assert_eq!(ring.start, 130);
    // A jump longer than the timeline pads starts the ring over.
    ring.push(ring.end() + MAX_PAD_SAMPLES + 1, &[0.5; 4]);
    assert_eq!(ring.samples.len(), 4);
}

#[test]
fn faults_read_lane_kind_and_window() {
    assert_eq!(
        parse_faults("primary:stall@20000-40000; backup:zeros@5000;bad;primary:x@1"),
        vec![
            Fault {
                backup: false,
                zeros: false,
                from: Duration::from_secs(20),
                to: Some(Duration::from_secs(40)),
            },
            Fault {
                backup: true,
                zeros: true,
                from: Duration::from_secs(5),
                to: None,
            },
        ]
    );
}

#[test]
fn a_microphone_muted_from_the_start_gets_every_word_from_second_zero() {
    let mut rig = rig();
    // A muted microphone's floor, under the silence rule's -80 dBFS.
    feed(&mut rig, Pick::Primary, 0, &noise(41, 0.000_05, 6.0));
    let mut heard = utterance(43);
    heard.extend(noise(44, 0.001, 2.0));
    feed(&mut rig, Pick::Backup, 0, &heard);
    assert!(jobs(&rig).is_empty(), "nothing under the person's name yet");
    let now = Instant::now();
    rig.pair.primary.last_sound = before(now, SILENT_AFTER + Duration::from_millis(100));
    rig.pair.tick(now);
    assert_eq!(rig.pair.pick, Pick::Backup);
    let filled = jobs(&rig);
    assert_eq!(filled.len(), 1);
    // The utterance's speech starts a second in, after its floor.
    assert!(
        filled[0].start_sample < SECOND,
        "{}",
        filled[0].start_sample
    );
    assert_eq!(rig.spans.lock().unwrap().via[0].0, 0);
}

#[test]
fn the_ring_holds_more_than_the_silence_rule_waits_with_room_to_spare() {
    assert!(
        RING_SAMPLES as u64
            >= timeline::ms_to_samples(SILENT_AFTER.as_millis() as u64) + 60 * SECOND
    );
}

#[test]
fn a_second_takeover_never_finds_the_first_ones_words_again() {
    let mut rig = rig();
    let said = utterance(61);
    feed(&mut rig, Pick::Primary, 0, &said);
    feed(
        &mut rig,
        Pick::Primary,
        said.len() as u64,
        &vec![0.0; 2 * SECOND as usize],
    );
    // The backup heard the same, then more.
    let mut heard = said.clone();
    heard.extend(utterance(62));
    feed(
        &mut rig,
        Pick::Backup,
        0,
        &heard[..said.len() + 2 * SECOND as usize],
    );
    let now = Instant::now();
    rig.pair.primary.last_sound = before(now, SILENT_AFTER + Duration::from_millis(100));
    rig.pair.tick(now);
    assert_eq!(rig.pair.pick, Pick::Backup);
    let tail = &heard[said.len() + 2 * SECOND as usize..];
    feed(
        &mut rig,
        Pick::Backup,
        (said.len() + 2 * SECOND as usize) as u64,
        tail,
    );
    let first: Vec<u64> = jobs(&rig).iter().map(|j| j.start_sample).collect();
    // The backup fails: the track goes back, then the backup is well again.
    rig.pair.backup.last_data = Some(before(now, STALL_AFTER + Duration::from_millis(100)));
    rig.pair.tick(now);
    assert_eq!(rig.pair.pick, Pick::Primary);
    let back_at = rig.pair.returned_at;
    rig.pair.backup.last_data = Some(now);
    rig.pair.tick(now);
    assert_eq!(rig.pair.pick, Pick::Backup);
    let again = jobs(&rig);
    assert!(
        again.iter().all(|j| j.start_sample >= back_at),
        "{first:?} then {:?}",
        again.iter().map(|j| j.start_sample).collect::<Vec<_>>()
    );
}

#[test]
fn a_backup_sending_only_zeros_never_takes_over() {
    let mut rig = rig();
    feed(&mut rig, Pick::Primary, 0, &noise(71, 0.01, 2.0));
    feed(&mut rig, Pick::Backup, 0, &vec![0.0; 6 * SECOND as usize]);
    let stalled = Instant::now() + STALL_AFTER + Duration::from_millis(100);
    rig.pair.backup.last_data = Some(stalled);
    rig.pair.backup.last_sound = before(Instant::now(), ZEROS_AFTER + Duration::from_millis(100));
    rig.pair.tick(stalled);
    assert_eq!(rig.pair.pick, Pick::Primary, "nothing to fill with");
    // It sounds again: it covers.
    rig.pair.backup.last_sound = stalled;
    rig.pair.tick(stalled);
    assert_eq!(rig.pair.pick, Pick::Backup);
}

#[test]
fn a_gated_backup_quiet_at_the_two_minutes_still_gives_its_earlier_words() {
    let mut rig = rig();
    // The note's own microphone, muted from the start: under -80 dBFS.
    feed(&mut rig, Pick::Primary, 0, &noise(81, 0.000_05, 8.0));
    // The backup heard words, then its gate closed: exact zeros since.
    let mut heard = utterance(82);
    heard.extend(vec![0.0; 4 * SECOND as usize]);
    feed(&mut rig, Pick::Backup, 0, &heard);
    let now = Instant::now();
    rig.pair.primary.last_sound = before(now, SILENT_AFTER + Duration::from_millis(100));
    rig.pair.backup.last_sound = before(now, ZEROS_AFTER + Duration::from_millis(100));
    rig.pair.tick(now);
    assert_eq!(
        rig.pair.pick,
        Pick::Backup,
        "its earlier words are worth taking"
    );
    assert_eq!(jobs(&rig).len(), 1);
    assert_eq!(rig.spans.lock().unwrap().fill.len(), 1);
}

#[test]
fn a_backup_that_goes_hands_the_track_back_at_once_with_no_hole() {
    let mut rig = rig();
    feed(&mut rig, Pick::Primary, 0, &noise(91, 0.01, 2.0));
    feed(&mut rig, Pick::Backup, 0, &noise(92, 0.01, 5.0));
    let stalled = Instant::now() + STALL_AFTER + Duration::from_millis(100);
    rig.pair.backup.last_data = Some(stalled);
    rig.pair.backup.last_sound = stalled;
    rig.pair.tick(stalled);
    assert_eq!(rig.pair.pick, Pick::Backup);
    let at = rig.pair.out.aligner.written();
    // The microphone delivers again while the backup still covers, then the
    // backup's feed closes (it stepped aside).
    feed(&mut rig, Pick::Primary, at, &noise(93, 0.01, 2.0));
    rig.pair.backup.failed = Some(HealthIssue::NoCallbacks);
    rig.pair.tick(Instant::now());
    assert_eq!(rig.pair.pick, Pick::Primary);
    assert_eq!(
        rig.pair.out.aligner.written(),
        at + 2 * SECOND,
        "its own audio fills it"
    );
    assert_eq!(rig.pair.out.aligner.stats().padded_samples, 0);
}

#[test]
fn words_older_than_the_ring_go_to_the_ledger_for_the_backups_file() {
    let mut rig = rig();
    rig.pair.ring = Ring::new(5 * SECOND as usize);
    feed(&mut rig, Pick::Primary, 0, &noise(94, 0.000_05, 10.0));
    let mut heard = utterance(95);
    heard.extend(utterance(96));
    heard.extend(noise(97, 0.001, 2.0));
    feed(&mut rig, Pick::Backup, 0, &heard);
    let now = Instant::now();
    rig.pair.primary.last_sound = before(now, SILENT_AFTER + Duration::from_millis(100));
    rig.pair.tick(now);
    assert_eq!(rig.pair.pick, Pick::Backup);
    let held = rig.pair.ring.start;
    let missed: Vec<_> = rig.missed.try_iter().collect();
    assert_eq!(
        missed.iter().map(|m| m.len).sum::<u64>(),
        held,
        "{missed:?}"
    );
    assert!(missed.iter().all(|m| m.source == Source::Mic));
    // One stretch, its speech found again at the repair: never sent whole.
    assert_eq!(missed.len(), 1);
    assert!(missed[0].find_speech);
    let spans = rig.spans.lock().unwrap();
    assert_eq!(spans.fill[0].0, 0);
    assert!(spans.fill[0].1 >= held);
}

fn level(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// A 100 ms frame at 48 kHz at `rms_db`, holding one sample at `peak_db`.
fn frame_at(rms_db: f32, peak_db: f32) -> Vec<f32> {
    let mut samples = vec![level(rms_db); 4_800];
    samples[2_400] = level(peak_db);
    samples
}

/// An input with nothing behind it.
fn floor(count: usize) -> Vec<Vec<f32>> {
    (0..count)
        .map(|i| frame_at(if i % 2 == 0 { -80.0 } else { -78.5 }, -68.0))
        .collect()
}

/// Hands the note's own microphone 100 ms batches at 48 kHz from
/// `from_secs`, the way a real batch arrives.
fn primary_batches(rig: &mut Rig, from_secs: f64, frames: &[Vec<f32>]) {
    for (i, frame) in frames.iter().enumerate() {
        let bytes: Vec<u8> = frame.iter().flat_map(|x| x.to_ne_bytes()).collect();
        rig.pair.on_primary(
            &bytes,
            cpal::SampleFormat::F32,
            1,
            48_000,
            from_secs + i as f64 * 0.1,
        );
    }
}

fn signals(rig: &Rig) -> Vec<(u64, bool)> {
    rig.events
        .try_iter()
        .filter_map(|event| match event {
            CaptureEvent::MicSignal { input, alive } => Some((input, alive)),
            _ => None,
        })
        .collect()
}

#[test]
fn the_own_microphone_is_judged_while_the_track_is_taken_from_the_backup() {
    let mut rig = rig();
    let signal = rig.pair.out.shared.mic_signal.clone();
    let input = signal.next_input(rig.pair.out.shared.origin.instant());
    rig.pair.pick = Pick::Backup;
    feed(&mut rig, Pick::Backup, 0, &noise(7, 0.3, 4.0));
    primary_batches(&mut rig, 0.0, &floor(SIGNAL_FRAMES));
    assert_eq!(
        signals(&rig),
        vec![(input, false)],
        "a speaking backup counts for nothing"
    );
    let judged = signal.judged(input).unwrap();
    assert_eq!(
        (judged.frames, judged.loud_frames),
        (SIGNAL_FRAMES as u32, 0)
    );

    primary_batches(&mut rig, 3.0, &[frame_at(-30.0, -15.0)]);
    assert_eq!(signals(&rig), vec![(input, true)]);
}

#[test]
fn the_own_microphone_s_exact_zeros_and_the_ramp_after_them_are_not_judged() {
    let mut rig = rig();
    let signal = rig.pair.out.shared.mic_signal.clone();
    let input = signal.next_input(rig.pair.out.shared.origin.instant());
    rig.pair.pick = Pick::Backup;
    feed(&mut rig, Pick::Backup, 0, &noise(9, 0.3, 6.0));
    primary_batches(&mut rig, 0.0, &vec![vec![0.0; 4_800]; SIGNAL_FRAMES * 2]);
    assert_eq!(signals(&rig), vec![], "never judged");
    assert_eq!(signal.judged(input), None);

    let mut back = vec![frame_at(-98.0, -76.0)];
    back.extend(floor(SIGNAL_FRAMES));
    primary_batches(&mut rig, 6.0, &back);
    assert_eq!(signals(&rig), vec![(input, false)]);
    assert_eq!(signal.judged(input).unwrap().frames, SIGNAL_FRAMES as u32);
}

#[test]
fn only_the_own_microphone_s_sound_clears_the_lid_line() {
    let mut rig = rig();
    rig.pair.pick = Pick::Backup;
    feed(&mut rig, Pick::Backup, 0, &noise(11, 0.3, 2.0));
    primary_batches(&mut rig, 0.0, &vec![vec![0.0; 4_800]; 20]);
    let sound_at = |rig: &Rig| rig.pair.out.counters.sound_at_ms.load(Ordering::Relaxed);
    assert_eq!(sound_at(&rig), 0, "the backup's sound");
    primary_batches(&mut rig, 2.0, &[frame_at(-30.0, -15.0)]);
    assert!(sound_at(&rig) > 0);
}

/// The quietest live room heard from a real microphone: frames about 15 dB
/// apart, peaks about -55 dBFS.
fn quiet_room(count: usize) -> Vec<Vec<f32>> {
    (0..count)
        .map(|i| frame_at(if i % 2 == 0 { -83.3 } else { -67.7 }, -55.1))
        .collect()
}

#[test]
fn a_working_own_microphone_is_never_called_dead_while_the_backup_covers_it() {
    for (what, frames) in [
        ("a quiet room", quiet_room(SIGNAL_FRAMES * 2)),
        ("speech", vec![frame_at(-30.0, -15.0); SIGNAL_FRAMES * 2]),
    ] {
        let mut rig = rig();
        let signal = rig.pair.out.shared.mic_signal.clone();
        let input = signal.next_input(rig.pair.out.shared.origin.instant());
        rig.pair.pick = Pick::Backup;
        feed(&mut rig, Pick::Backup, 0, &noise(13, 0.3, 6.0));
        let mut opening = vec![vec![0.0; 4_800]];
        opening.extend(frames);
        primary_batches(&mut rig, 0.0, &opening);
        assert_eq!(signals(&rig), vec![(input, true)], "{what}");
        assert!(signal.judged(input).unwrap().alive, "{what}");
    }
}

#[test]
fn the_own_microphone_on_a_noise_floor_never_takes_the_track_back() {
    let mut rig = rig();
    // `feed` places audio without moving the lane's own position, so the
    // takeover is at 0 here: nothing before it may be loud.
    feed(&mut rig, Pick::Primary, 0, &noise(1, level(-72.0), 1.0));
    feed(&mut rig, Pick::Backup, 0, &noise(2, 0.01, 5.0));
    let later = Instant::now() + STALL_AFTER + Duration::from_millis(100);
    rig.pair.backup.last_data = Some(later);
    rig.pair.backup.last_sound = later;
    rig.pair.tick(later);
    assert_eq!(rig.pair.pick, Pick::Backup);
    // Moved onto a cable that sends a dither floor: about -92 dBFS, with
    // samples over the sound line now and then.
    let mut at = rig.pair.out.aligner.written();
    let mut floor = noise(5, level(-87.0), 10.0);
    for sample in floor.iter_mut().step_by(400) {
        *sample = level(-78.0);
    }
    feed(&mut rig, Pick::Primary, at, &floor);
    at += floor.len() as u64;
    let now = Instant::now();
    for wait in [Duration::ZERO, RETURN_AFTER, RETURN_AFTER * 3] {
        rig.pair.primary.last_data = Some(now + wait);
        rig.pair.backup.last_data = Some(now + wait);
        rig.pair.tick(now + wait);
        assert_eq!(rig.pair.pick, Pick::Backup, "on the floor after {wait:?}");
    }
    // Speech on it brings it back once it has been well three seconds.
    feed(&mut rig, Pick::Primary, at, &utterance(6));
    let now = Instant::now();
    rig.pair.primary.last_data = Some(now);
    rig.pair.backup.last_data = Some(now);
    rig.pair.tick(now);
    rig.pair.primary.last_data = Some(now + RETURN_AFTER);
    rig.pair.backup.last_data = Some(now + RETURN_AFTER);
    rig.pair.tick(now + RETURN_AFTER);
    assert_eq!(rig.pair.pick, Pick::Primary);
}

#[test]
fn without_finding_again_the_backup_covers_from_the_switch_on() {
    let mut rig = rig();
    rig.pair.find_again = false;
    let said = utterance(21);
    feed(&mut rig, Pick::Primary, 0, &said);
    let zeros = vec![0.0f32; 6 * SECOND as usize];
    feed(&mut rig, Pick::Primary, said.len() as u64, &zeros);
    assert_eq!(jobs(&rig).len(), 1, "the own words");
    let mut heard = said.clone();
    heard.extend(utterance(33));
    heard.extend(noise(34, 0.001, 2.0));
    feed(&mut rig, Pick::Backup, 0, &heard);
    let switch_at = rig.pair.out.aligner.written();
    let now = Instant::now();
    rig.pair.primary.zeros_from.set(true);
    rig.pair.primary.health(now);
    rig.pair.primary.last_nonzero = before(now, ZEROS_AFTER);
    rig.pair.tick(now);
    assert_eq!(rig.pair.pick, Pick::Backup);
    assert!(
        jobs(&rig).is_empty(),
        "nothing found again before the switch"
    );
    assert!(
        rig.missed.try_iter().next().is_none(),
        "no stretch for a repair"
    );
    let spans = rig.spans.lock().unwrap();
    assert!(spans.fill.is_empty());
    assert_eq!(spans.via, vec![(switch_at, u64::MAX)]);
}

#[test]
fn without_finding_again_a_stall_still_joins_with_no_hole() {
    let mut rig = rig();
    rig.pair.find_again = false;
    feed(&mut rig, Pick::Primary, 0, &noise(1, 0.01, 1.0));
    let stalled_at = rig.pair.out.aligner.written();
    feed(&mut rig, Pick::Backup, 0, &noise(2, 0.01, 5.0));
    let later = Instant::now() + STALL_AFTER + Duration::from_millis(100);
    rig.pair.backup.last_data = Some(later);
    rig.pair.backup.last_sound = later;
    rig.pair.tick(later);
    assert_eq!(rig.pair.pick, Pick::Backup);
    assert!(rig.pair.out.aligner.written() > stalled_at);
    assert_eq!(rig.pair.out.aligner.stats().padded_samples, 0);
    assert!(rig.spans.lock().unwrap().fill.is_empty());
}
