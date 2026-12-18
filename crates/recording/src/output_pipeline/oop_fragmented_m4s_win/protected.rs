//! Protected recording's encoder thread for the Windows separate writer.
//! Without protection `WindowsOOPFragmentedM4SMuxer` runs the encoder
//! thread recordings have always used.

use super::super::oop_muxer::{WriterGuard, WriterProgress};
use super::*;

impl WindowsOOPFragmentedM4SMuxer {
    /// The encoder thread of a protected recording: the writer is guarded
    /// and replayed (`oop_muxer::WriterGuard`), nothing captured after a stop
    /// request is kept, and a writer that cannot be restarted ends the take.
    pub(super) fn start_protected_encoder(&mut self) -> anyhow::Result<()> {
        let buffer_size = get_muxer_buffer_size();
        debug!(
            buffer_size = buffer_size,
            "Windows OOP M4S muxer encoder channel buffer size"
        );

        let bin_path = resolve_muxer_binary()
            .with_context(|| "cap-muxer binary not found for Windows OOP muxer")?;

        let (video_tx, video_rx) = sync_channel::<ScreenFrameItem>(buffer_size);
        let (ready_tx, ready_rx) = sync_channel::<anyhow::Result<()>>(1);

        let base_path = self.base_path.clone();
        let video_config = self.video_config;
        let pause_flag = self.pause.flag();
        let segment_duration = self.segment_duration;
        let preset = self.preset;
        let bpp = self.bpp;
        let output_size = self.output_size;
        let disk_space_callback = self.disk_space_callback.clone();
        let segment_tx = self.segment_tx.clone();
        let health_tx = self.health_tx.clone();
        let max_respawns = self.max_respawns;
        let stop_cut = super::super::core::StopCut::current();
        let repeat_hold = self.repeat_hold;
        let progress = WriterProgress::default();
        let thread_progress = progress.clone();

        let encoder_handle = std::thread::Builder::new()
            .name("win-oop-m4s-segment-encoder".to_string())
            .spawn(move || {
                cap_mediafoundation_utils::thread_init();

                let mut builder = H264EncoderBuilder::new(video_config)
                    .with_preset(preset)
                    .with_bpp(bpp);

                if let Some((width, height)) = output_size {
                    match builder.with_output_size(width, height) {
                        Ok(b) => builder = b,
                        Err(e) => {
                            let err = anyhow!("Invalid output size: {e:?}");
                            let _ = ready_tx.send(Err(anyhow!("{err:#}")));
                            return Err(err);
                        }
                    }
                }

                let mut encoder = match builder.build_standalone() {
                    Ok(e) => e.reporting_drain_errors(),
                    Err(e) => {
                        let err = anyhow!("Failed to open standalone H264 encoder: {e:?}");
                        let _ = ready_tx.send(Err(anyhow!("{err:#}")));
                        return Err(err);
                    }
                };

                let codec_name = encoder.codec_name().to_string();
                let extradata = encoder.extradata();

                debug!(
                    codec = %codec_name,
                    extradata_bytes = extradata.len(),
                    "Windows OOP standalone H264 encoder opened"
                );

                let video_init = VideoStreamInit {
                    codec: wire_codec_for(&codec_name),
                    width: encoder.output_width(),
                    height: encoder.output_height(),
                    frame_rate: (
                        encoder.frame_rate().numerator(),
                        encoder.frame_rate().denominator(),
                    ),
                    time_base: (
                        encoder.time_base().numerator(),
                        encoder.time_base().denominator(),
                    ),
                    extradata: extradata.clone(),
                    segment_duration_ms: segment_duration.as_millis().min(u32::MAX as u128) as u32,
                };

                let mut tracker = FragmentManifestTracker::new(
                    base_path.clone(),
                    &video_config,
                    segment_duration,
                );
                if let Some(tx) = segment_tx.clone() {
                    tracker.set_segment_callback(tx);
                }
                tracker.write_initial_manifest();

                let config = MuxerSubprocessConfig {
                    output_directory: base_path.clone(),
                    init_segment_name: FragmentManifestTracker::init_segment_name().to_string(),
                    media_segment_pattern: FragmentManifestTracker::media_segment_pattern()
                        .to_string(),
                    video_init: Some(video_init),
                    audio_init: None,
                };

                let mut subprocess = match RespawningMuxerSubprocess::with_guard(
                    bin_path,
                    config,
                    None,
                    max_respawns,
                    Some(WriterGuard {
                        startup_timeout: Duration::from_secs(2),
                    }),
                ) {
                    Ok(s) => s,
                    Err(e) => {
                        let err = anyhow!("Failed to spawn cap-muxer subprocess: {e:#}");
                        let _ = ready_tx.send(Err(anyhow!("{err:#}")));
                        return Err(err);
                    }
                };

                thread_progress.follow(&subprocess);
                let mut disk_monitor = DiskSpaceMonitor::new();
                let _ = disk_space_callback;
                disk_monitor.poll(&base_path, &health_tx);

                if ready_tx.send(Ok(())).is_err() {
                    let err = anyhow!("Windows OOP encoder ready signal receiver dropped");
                    return Err(err);
                }

                let mut pacer = FramePacer::new(video_config.fps())
                    .stopping_at(stop_cut)
                    .holding_first_repeat(repeat_hold);
                let mut last_ffmpeg_frame: Option<ffmpeg::frame::Video> = None;
                let mut last_timestamp: Option<Duration> = None;
                let mut first_timestamp: Option<Duration> = None;
                let mut total_frames = 0u64;
                let mut duplicated_frames = 0u64;
                let mut slow_convert_count = 0u32;
                let mut slow_encode_count = 0u32;
                const SLOW_THRESHOLD_MS: u128 = 5;

                let normalize_timestamp =
                    |ts: Duration, first: &mut Option<Duration>| -> Duration {
                        if let Some(first_ts) = *first {
                            ts.checked_sub(first_ts).unwrap_or(Duration::ZERO)
                        } else {
                            *first = Some(ts);
                            Duration::ZERO
                        }
                    };

                let encode_one = |encoder: &mut cap_enc_ffmpeg::h264_packet::H264PacketEncoder,
                                  subprocess: &mut RespawningMuxerSubprocess,
                                  tracker: &mut FragmentManifestTracker,
                                  ffmpeg_frame: ffmpeg::frame::Video,
                                  normalized_ts: Duration,
                                  slow_encode_count: &mut u32,
                                  total_frames: &mut u64|
                 -> anyhow::Result<()> {
                    let encode_start = std::time::Instant::now();
                    let subprocess_ref = &mut *subprocess;
                    let encode_result = encoder.encode_frame(ffmpeg_frame, normalized_ts, |pkt| {
                        subprocess_ref.dispatch_video(pkt)
                    });
                    let encode_elapsed_ms = encode_start.elapsed().as_millis();
                    if encode_elapsed_ms > SLOW_THRESHOLD_MS {
                        *slow_encode_count += 1;
                        if *slow_encode_count <= 5 || slow_encode_count.is_multiple_of(100) {
                            debug!(
                                elapsed_ms = encode_elapsed_ms,
                                count = *slow_encode_count,
                                "Windows OOP encode_frame exceeded {}ms threshold",
                                SLOW_THRESHOLD_MS
                            );
                        }
                    }

                    match encode_result {
                        Ok(()) => {
                            tracker.on_frame(normalized_ts);
                            *total_frames += 1;
                            thread_progress.advanced();
                            Ok(())
                        }
                        Err(EncodePacketError::Converter(e)) => {
                            warn!("Windows OOP encoder converter failure: {e}");
                            Ok(())
                        }
                        Err(EncodePacketError::Encode(e)) => {
                            if subprocess.has_failed() {
                                return Err(anyhow!("Windows OOP video writer stopped"));
                            }
                            warn!("Windows OOP encoder ffmpeg error: {e:?}");
                            Ok(())
                        }
                    }
                };

                loop {
                    match disk_monitor.poll(&base_path, &health_tx) {
                        super::super::core::DiskSpacePollResult::Exhausted { .. }
                        | super::super::core::DiskSpacePollResult::Stopped => {
                            break;
                        }
                        _ => {}
                    }

                    let convert_start = std::time::Instant::now();

                    let (ffmpeg_frame, timestamp) = match pacer.next(&video_rx, &pause_flag) {
                        Paced::Frame(frame, ts) => {
                            if last_timestamp.is_none()
                                && let Some(tx) = health_tx.get()
                            {
                                subprocess.attach_health_sender(tx);
                            }
                            last_timestamp = Some(ts);
                            match frame.as_ffmpeg() {
                                Ok(f) => {
                                    last_ffmpeg_frame = reference_video_frame(&f);
                                    (Some(f), ts)
                                }
                                Err(e) => {
                                    warn!("Windows OOP failed to convert D3D11 frame: {e:?}");
                                    duplicated_frames += 1;
                                    (
                                        last_ffmpeg_frame.as_ref().and_then(reference_video_frame),
                                        ts,
                                    )
                                }
                            }
                        }
                        Paced::Repeat(ts) => {
                            let Some(f) = &last_ffmpeg_frame else {
                                continue;
                            };
                            last_timestamp = Some(ts);
                            duplicated_frames += 1;
                            (reference_video_frame(f), ts)
                        }
                        Paced::End => {
                            let drain_start = std::time::Instant::now();
                            let drain_timeout = Duration::from_millis(500);
                            loop {
                                match video_rx.recv_timeout(Duration::from_millis(10)) {
                                    Ok(Some((frame, ts))) => {
                                        if let Ok(f) = frame.as_ffmpeg() {
                                            let normalized_ts =
                                                normalize_timestamp(ts, &mut first_timestamp);
                                            if let Err(e) = encode_one(
                                                &mut encoder,
                                                &mut subprocess,
                                                &mut tracker,
                                                f,
                                                normalized_ts,
                                                &mut slow_encode_count,
                                                &mut total_frames,
                                            ) {
                                                warn!("Failed to encode drained frame: {e}");
                                                break;
                                            }
                                        }
                                    }
                                    Ok(None) => break,
                                    Err(RecvTimeoutError::Timeout) => {
                                        if drain_start.elapsed() > drain_timeout {
                                            break;
                                        }
                                    }
                                    Err(RecvTimeoutError::Disconnected) => break,
                                }
                            }
                            break;
                        }
                    };

                    let convert_elapsed_ms = convert_start.elapsed().as_millis();
                    if convert_elapsed_ms > SLOW_THRESHOLD_MS {
                        slow_convert_count += 1;
                        if slow_convert_count <= 5 || slow_convert_count.is_multiple_of(100) {
                            debug!(
                                elapsed_ms = convert_elapsed_ms,
                                count = slow_convert_count,
                                "Windows OOP D3D11 frame conversion exceeded {}ms threshold",
                                SLOW_THRESHOLD_MS
                            );
                        }
                    }

                    let Some(ffmpeg_frame) = ffmpeg_frame else {
                        continue;
                    };

                    let normalized_ts = normalize_timestamp(timestamp, &mut first_timestamp);
                    if encode_one(
                        &mut encoder,
                        &mut subprocess,
                        &mut tracker,
                        ffmpeg_frame,
                        normalized_ts,
                        &mut slow_encode_count,
                        &mut total_frames,
                    )
                    .is_err()
                    {
                        break;
                    }
                }

                let final_ts = last_timestamp
                    .map(|t| normalize_timestamp(t, &mut first_timestamp))
                    .unwrap_or(Duration::ZERO);

                if !subprocess.has_failed()
                    && let Err(e) = encoder.flush(|pkt| subprocess.dispatch_video(pkt))
                {
                    warn!("Windows OOP encoder flush error: {e:?}");
                    // A hardware encoder whose GPU went away (a driver
                    // restart) can take many seconds to tear down. Stop does
                    // not wait for that.
                    struct Teardown<T>(T);
                    // SAFETY: the encoder is not used again; only its drop
                    // runs on the other thread.
                    unsafe impl<T> Send for Teardown<T> {}
                    let teardown = Teardown(encoder);
                    std::thread::spawn(move || drop(teardown));
                }

                let subprocess_report = subprocess.finish()?;
                tracker.finalize(final_ts);

                if total_frames > 0 {
                    debug!(
                        total_frames = total_frames,
                        duplicated_frames = duplicated_frames,
                        slow_converts = slow_convert_count,
                        slow_encodes = slow_encode_count,
                        slow_convert_pct = format!(
                            "{:.1}%",
                            100.0 * slow_convert_count as f64 / total_frames as f64
                        ),
                        slow_encode_pct = format!(
                            "{:.1}%",
                            100.0 * slow_encode_count as f64 / total_frames as f64
                        ),
                        subprocess_packets = subprocess_report.packets_written,
                        "Windows OOP M4S encoder timing summary"
                    );
                }

                Ok(())
            })?;

        ready_rx
            .recv()
            .map_err(|_| anyhow!("Windows OOP M4S encoder thread ended unexpectedly"))??;

        self.state = Some(EncoderState {
            video_tx,
            encoder_handle: Some(encoder_handle),
            progress: Some(progress),
        });

        info!(
            path = %self.base_path.display(),
            "Started Windows OOP M4S fragmented video encoder subprocess"
        );
        Ok(())
    }
}
