use cap_recording::oop_muxer::{
    AudioStreamInit, MuxerSubprocess, MuxerSubprocessConfig, RespawningMuxerSubprocess,
    VideoStreamInit, resolve_muxer_binary,
};
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const TEST_WIDTH: u32 = 640;
const TEST_HEIGHT: u32 = 360;
const TEST_FPS: u32 = 30;

fn setup_muxer_binary() -> PathBuf {
    let workspace = env!("CARGO_MANIFEST_DIR");
    let binary_name = format!("cap-muxer{}", std::env::consts::EXE_SUFFIX);
    let target_debug = PathBuf::from(workspace)
        .join("../../target/debug")
        .join(&binary_name);
    let target_release = PathBuf::from(workspace)
        .join("../../target/release")
        .join(&binary_name);

    let local_binary = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .join("..")
        .join(&binary_name);
    for candidate in [local_binary, target_debug, target_release] {
        if candidate.is_file() {
            return candidate;
        }
    }

    panic!("cap-muxer binary not found; run `cargo build -p cap-muxer` before the OOP muxer tests");
}

/// Writes an executable stand-in script through a child shell. A file this
/// process wrote itself could still be open in another test's child between
/// its fork and exec, and the system refuses to run a file open for writing
/// ("text file busy").
#[cfg(unix)]
fn write_script(path: &Path, contents: &str) {
    use std::io::Write;
    let mut shell = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg("cat > \"$1\" && chmod 700 \"$1\"")
        .arg("sh")
        .arg(path)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    shell
        .stdin
        .take()
        .unwrap()
        .write_all(contents.as_bytes())
        .unwrap();
    assert!(shell.wait().unwrap().success());
}

fn minimal_video_config(output_dir: &std::path::Path, extradata: Vec<u8>) -> MuxerSubprocessConfig {
    MuxerSubprocessConfig {
        output_directory: output_dir.to_path_buf(),
        init_segment_name: "init.mp4".to_string(),
        media_segment_pattern: "segment_$Number%03d$.m4s".to_string(),
        video_init: Some(VideoStreamInit {
            codec: "libx264".to_string(),
            width: TEST_WIDTH,
            height: TEST_HEIGHT,
            frame_rate: (TEST_FPS as i32, 1),
            time_base: (1, 90_000),
            extradata,
            segment_duration_ms: 2000,
        }),
        audio_init: None,
    }
}

#[test]
fn subprocess_spawns_and_finishes_cleanly_without_packets() {
    let bin = setup_muxer_binary();
    let temp_dir = TempDir::new().unwrap();
    let output_dir = temp_dir.path().join("video");

    let config = minimal_video_config(&output_dir, Vec::new());
    let subprocess = MuxerSubprocess::spawn(bin, config, None)
        .expect("spawn cap-muxer subprocess with no packets");

    let report = subprocess
        .finish()
        .expect("subprocess finishes cleanly with no packets");
    assert_eq!(report.exit_code, Some(0));
    assert_eq!(report.packets_written, 0);
}

fn empty_audio_init() -> AudioStreamInit {
    AudioStreamInit {
        codec: "aac".into(),
        sample_rate: 48_000,
        channels: 2,
        sample_format: "fltp".into(),
        time_base: (1, 48_000),
        extradata: vec![0x11, 0x90],
    }
}

#[test]
fn empty_audio_and_combined_streams_preserve_initialization_files() {
    let binary = setup_muxer_binary();
    for with_video in [false, true] {
        let directory = TempDir::new().unwrap();
        let output = directory.path().join("output");
        let mut config = minimal_video_config(&output, Vec::new());
        if !with_video {
            config.video_init = None;
        }
        config.audio_init = Some(empty_audio_init());
        config.init_segment_name = "init_$RepresentationID$.mp4".into();
        let subprocess = MuxerSubprocess::spawn(binary.clone(), config, None).unwrap();
        let report = subprocess.finish().unwrap();
        assert_eq!(report.exit_code, Some(0));
        assert_eq!(report.packets_written, 0);
        assert!(output.join("init_0.mp4").is_file());
        assert_eq!(output.join("init_1.mp4").is_file(), with_video);
        assert!(
            std::fs::read(output.join("dash_manifest.mpd"))
                .unwrap()
                .is_empty()
        );
        assert!(!output.join("dash_manifest.mpd.tmp").exists());
    }
}

#[test]
fn discarded_packets_before_first_video_keyframe_leave_a_clean_empty_output() {
    let directory = TempDir::new().unwrap();
    let output = directory.path().join("output");
    let mut config = minimal_video_config(&output, Vec::new());
    config.audio_init = Some(empty_audio_init());
    config.init_segment_name = "init_$RepresentationID$.mp4".into();
    let mut subprocess = MuxerSubprocess::spawn(setup_muxer_binary(), config, None).unwrap();
    subprocess
        .write_video_packet(0, 0, 3_000, false, &[1, 2, 3])
        .unwrap();
    subprocess
        .write_audio_packet(0, 0, 1_024, &[4, 5, 6])
        .unwrap();
    let report = subprocess.finish().unwrap();
    assert_eq!(report.exit_code, Some(0));
    assert_eq!(report.packets_written, 2);
    assert!(output.join("init_0.mp4").is_file());
    assert!(output.join("init_1.mp4").is_file());
    assert!(
        std::fs::read(output.join("dash_manifest.mpd"))
            .unwrap()
            .is_empty()
    );
    assert!(std::fs::read_dir(&output).unwrap().all(|entry| {
        !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with(".m4s")
    }));
}

#[test]
fn subprocess_exits_after_finish_or_abort_without_waiting_for_stdin_eof() {
    use cap_muxer_protocol::{Frame, InitVideo, StartParams, write_frame};
    use std::io::Write;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    let binary = setup_muxer_binary();
    for (initialized, frame, expected_exit) in [
        (false, Some(Frame::Finish), 0),
        (false, Some(Frame::Abort("test".into())), 40),
        (true, Some(Frame::Finish), 0),
        (true, Some(Frame::Abort("test".into())), 40),
        (true, None, 0),
    ] {
        let directory = TempDir::new().unwrap();
        let mut child = Command::new(&binary)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take();
        let writer = stdin.as_mut().unwrap();
        if initialized {
            write_frame(
                writer,
                &Frame::InitVideo(InitVideo {
                    codec: "libx264".into(),
                    width: TEST_WIDTH,
                    height: TEST_HEIGHT,
                    frame_rate_num: TEST_FPS as i32,
                    frame_rate_den: 1,
                    time_base_num: 1,
                    time_base_den: 90_000,
                    extradata: Vec::new(),
                    segment_duration_ms: 2_000,
                }),
            )
            .unwrap();
            write_frame(
                writer,
                &Frame::Start(StartParams {
                    output_directory: directory.path().to_string_lossy().into_owned(),
                    init_segment_name: "init.mp4".into(),
                    media_segment_pattern: "segment_$Number%03d$.m4s".into(),
                }),
            )
            .unwrap();
        }
        if let Some(frame) = &frame {
            write_frame(writer, frame).unwrap();
            writer.flush().unwrap();
        } else {
            writer.flush().unwrap();
            drop(stdin.take());
        }
        let started = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if started.elapsed() >= Duration::from_secs(3) {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("muxer waited for stdin EOF after receiving {frame:?}");
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        drop(stdin);
        assert_eq!(status.code(), Some(expected_exit));
        if initialized {
            assert!(directory.path().join("init.mp4").is_file());
        }
    }
}

#[cfg(unix)]
#[test]
fn finish_waits_for_a_muxer_that_takes_more_than_five_seconds_to_exit() {
    use cap_muxer_protocol::{Frame, read_frame};
    use std::io::Cursor;
    use std::time::{Duration, Instant};

    let directory = TempDir::new().unwrap();
    let binary = directory.path().join("slow-exit-muxer");
    write_script(&binary, "#!/bin/sh\ncat > \"$0.received\"\nsleep 6\n");
    let config = minimal_video_config(&directory.path().join("video"), Vec::new());
    let mut subprocess = MuxerSubprocess::spawn(binary, config, None).unwrap();
    let payload = vec![42; 128 * 1024];
    subprocess
        .write_video_packet(0, 0, 1, true, &payload)
        .unwrap();
    let started = Instant::now();
    let report = subprocess.finish().unwrap();
    assert_eq!(report.exit_code, Some(0));
    assert!(started.elapsed() >= Duration::from_secs(5));

    let received = std::fs::read(directory.path().join("slow-exit-muxer.received")).unwrap();
    let mut reader = Cursor::new(received.as_slice());
    assert!(matches!(
        read_frame(&mut reader).unwrap(),
        Frame::InitVideo(_)
    ));
    assert!(matches!(read_frame(&mut reader).unwrap(), Frame::Start(_)));
    let Frame::Packet(packet) = read_frame(&mut reader).unwrap() else {
        panic!("expected the video packet");
    };
    assert_eq!(packet.data, payload);
    assert!(matches!(read_frame(&mut reader).unwrap(), Frame::Finish));
}

#[cfg(unix)]
#[test]
fn finish_preserves_packets_when_a_slow_muxer_takes_more_than_five_seconds() {
    use cap_muxer_protocol::{Frame, read_frame};
    use std::io::Cursor;
    use std::time::{Duration, Instant};

    let directory = TempDir::new().unwrap();
    let binary = directory.path().join("slow-muxer");
    write_script(&binary, "#!/bin/sh\nsleep 6\ncat > \"$0.received\"\n");
    let config = minimal_video_config(&directory.path().join("video"), Vec::new());
    let mut subprocess = MuxerSubprocess::spawn(binary, config, None).unwrap();
    let payload = vec![42; 128 * 1024];
    let started = Instant::now();
    subprocess
        .write_video_packet(0, 0, 1, true, &payload)
        .unwrap();
    let report = subprocess.finish().unwrap();
    assert_eq!(report.exit_code, Some(0));
    assert!(started.elapsed() >= Duration::from_secs(5));

    let received = std::fs::read(directory.path().join("slow-muxer.received")).unwrap();
    let mut reader = Cursor::new(received.as_slice());
    assert!(matches!(
        read_frame(&mut reader).unwrap(),
        Frame::InitVideo(_)
    ));
    assert!(matches!(read_frame(&mut reader).unwrap(), Frame::Start(_)));
    let Frame::Packet(packet) = read_frame(&mut reader).unwrap() else {
        panic!("expected the buffered video packet");
    };
    assert_eq!(packet.data, payload);
    assert!(matches!(read_frame(&mut reader).unwrap(), Frame::Finish));
    assert_eq!(reader.position(), received.len() as u64);
}

#[test]
fn subprocess_survives_kill_and_parent_reports_crashed() {
    let bin = setup_muxer_binary();
    let temp_dir = TempDir::new().unwrap();
    let output_dir = temp_dir.path().join("video");

    let fake_extradata = vec![0x01, 0x64, 0x00, 0x33, 0xFF, 0xE1, 0x00, 0x17];
    let config = minimal_video_config(&output_dir, fake_extradata);

    use cap_recording::PipelineHealthEvent;
    let (health_tx, mut health_rx) = tokio::sync::mpsc::channel::<PipelineHealthEvent>(16);

    let mut subprocess =
        MuxerSubprocess::spawn(bin, config, Some(health_tx)).expect("spawn cap-muxer subprocess");

    subprocess
        .kill_for_testing()
        .expect("kill subprocess for testing");

    std::thread::sleep(std::time::Duration::from_millis(100));

    let write_result = subprocess.write_video_packet(0, 0, 0, false, &[0u8; 256]);
    assert!(
        write_result.is_err() || {
            let _ = subprocess.finish();
            true
        }
    );

    let mut saw_crashed = false;
    for _ in 0..10 {
        match health_rx.try_recv() {
            Ok(PipelineHealthEvent::MuxerCrashed { .. }) => {
                saw_crashed = true;
                break;
            }
            Ok(_) => {}
            Err(tokio::sync::mpsc::error::TryRecvError::Empty) => {
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => break,
        }
    }

    assert!(
        saw_crashed,
        "parent should emit PipelineHealthEvent::MuxerCrashed after kill"
    );
}

/// The override is process wide, so both of its cases run in one test: two
/// tests setting it at once would race.
#[test]
fn resolve_muxer_binary_follows_the_env_override() {
    let temp = TempDir::new().unwrap();
    let fake = temp.path().join("fake-muxer");
    std::fs::write(&fake, b"").unwrap();
    unsafe {
        std::env::set_var(cap_recording::oop_muxer::ENV_BIN_PATH, &fake);
    }
    let resolved = resolve_muxer_binary().expect("resolve with override");
    assert_eq!(resolved, fake);

    unsafe {
        std::env::set_var(
            cap_recording::oop_muxer::ENV_BIN_PATH,
            "/nonexistent/path/definitely-not-here-12345",
        );
    }
    let err = resolve_muxer_binary().unwrap_err();
    assert!(err.to_string().contains("missing path"));
    unsafe {
        std::env::remove_var(cap_recording::oop_muxer::ENV_BIN_PATH);
    }
}

#[test]
fn respawning_subprocess_reports_clean_exit_when_no_crash() {
    let bin = setup_muxer_binary();
    let temp_dir = TempDir::new().unwrap();
    let output_dir = temp_dir.path().join("video");

    let config = minimal_video_config(&output_dir, Vec::new());
    let respawn =
        RespawningMuxerSubprocess::new(bin, config, None, 2).expect("spawn respawn subprocess");

    assert_eq!(respawn.respawn_attempts(), 0);

    let report = respawn.finish().expect("clean finish");
    assert_eq!(report.exit_code, Some(0));
}

#[test]
fn subprocess_survives_finish_after_init_only() {
    let bin = setup_muxer_binary();
    let temp_dir = TempDir::new().unwrap();
    let output_dir = temp_dir.path().join("video");

    let fake_extradata = vec![0x01, 0x64, 0x00, 0x33, 0xFF, 0xE1, 0x00, 0x17];
    let config = minimal_video_config(&output_dir, fake_extradata.clone());

    let subprocess = MuxerSubprocess::spawn(bin, config, None)
        .expect("spawn cap-muxer with non-empty extradata");
    let report = subprocess.finish().expect("finish cleanly");
    assert_eq!(report.exit_code, Some(0));

    let init_path = output_dir.join("init.mp4");
    assert!(
        init_path.exists(),
        "init.mp4 should be written when extradata is supplied"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn software_worker_reuses_input_and_recovers_scaled_frames() {
    use cap_enc_ffmpeg::{
        h264::H264Preset,
        h264_packet::worker::{Config, Frames, Worker},
    };
    use cap_media_info::{Pixel, VideoInfo};
    use std::os::unix::net::UnixStream;

    let binary = setup_muxer_binary();
    for format in [Pixel::NV12, Pixel::BGRA, Pixel::UYVY422] {
        let info = VideoInfo {
            pixel_format: format,
            width: 320,
            height: 240,
            time_base: (1, 90_000).into(),
            frame_rate: (30, 1).into(),
        };
        let mut config = Config::new(info, H264Preset::Ultrafast, 0.1, Some((160, 120))).unwrap();
        config.use_software();
        let (tail, _writer) = UnixStream::pair().unwrap();
        let mut frames = Frames::create(&config).unwrap();
        let mut first_pass = None;
        for pass in 0..2 {
            let (mut worker, stream) =
                Worker::spawn(&binary, &config, &tail, Some(&frames)).unwrap();
            assert_eq!(stream.codec, "libx264");
            assert_eq!((stream.width, stream.height), (160, 120));
            let mut packets = Vec::new();
            for i in 0..4u8 {
                if pass == 0 {
                    let (slot, mut frame) = frames.acquire((1 << i) - 1).unwrap();
                    assert_eq!(slot, i);
                    for plane in 0..frame.planes() {
                        frame.data_mut(plane).fill(48 + i * 30);
                    }
                }
                packets.extend(worker.submit(Some((i, i64::from(i) * 3_000))).unwrap());
            }
            packets.extend(worker.submit(None).unwrap());
            worker.acknowledge_finish().unwrap();
            assert_eq!(packets.len(), 4);
            assert!(packets[0].is_keyframe);
            let mut encoded = Vec::new();
            for (index, packet) in packets.into_iter().enumerate() {
                assert_eq!(packet.pts, index as i64 * 3_000);
                assert!(!packet.data.is_empty());
                encoded.push(packet.data);
            }
            if let Some(original) = &first_pass {
                assert_eq!(&encoded, original);
            } else {
                first_pass = Some(encoded);
            }
        }
    }
}

#[test]
fn encoder_to_subprocess_end_to_end_produces_playable_init_and_segments() {
    assert_encoded_recording_survives_finish(60);
}

#[test]
fn the_only_encoded_packet_is_flushed_before_empty_output_is_decided() {
    assert_encoded_recording_survives_finish(1);
}

fn synthetic_encoder(
    output_dir: &Path,
) -> (
    cap_enc_ffmpeg::h264_packet::H264PacketEncoder,
    MuxerSubprocessConfig,
) {
    use cap_enc_ffmpeg::h264::{H264EncoderBuilder, H264Preset};
    use cap_media_info::{Pixel, VideoInfo};
    ffmpeg::init().unwrap();
    let video_info = VideoInfo {
        pixel_format: Pixel::NV12,
        width: 320,
        height: 240,
        time_base: ffmpeg::Rational(1, 1_000_000),
        frame_rate: ffmpeg::Rational(30, 1),
    };

    let encoder = H264EncoderBuilder::new(video_info)
        .with_preset(H264Preset::Ultrafast)
        .build_standalone()
        .expect("standalone encoder");

    let extradata = encoder.extradata();
    assert!(
        !extradata.is_empty(),
        "expected non-empty extradata from standalone libx264 encoder"
    );

    let config = MuxerSubprocessConfig {
        output_directory: output_dir.to_path_buf(),
        init_segment_name: "init.mp4".to_string(),
        media_segment_pattern: "segment_$Number%03d$.m4s".to_string(),
        video_init: Some(VideoStreamInit {
            codec: "libx264".to_string(),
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
            extradata,
            segment_duration_ms: 500,
        }),
        audio_init: None,
    };

    (encoder, config)
}

fn synthetic_frame(i: u64) -> ffmpeg::frame::Video {
    let mut frame = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::NV12, 320, 240);
    for plane_idx in 0..frame.planes() {
        let data = frame.data_mut(plane_idx);
        for (idx, byte) in data.iter_mut().enumerate() {
            *byte = ((i * 13 + idx as u64 * 7) & 0xFF) as u8;
        }
    }
    frame
}

fn assert_encoded_recording_survives_finish(frame_count: u64) {
    use cap_enc_ffmpeg::h264_packet::EncodePacketError;
    let bin = setup_muxer_binary();
    let temp_dir = TempDir::new().unwrap();
    let output_dir = temp_dir.path().join("video");
    std::fs::create_dir_all(&output_dir).unwrap();
    let (mut encoder, config) = synthetic_encoder(&output_dir);
    let mut subprocess =
        MuxerSubprocess::spawn(bin, config, None).expect("spawn cap-muxer subprocess");

    fn ship_packet(
        subprocess: &mut MuxerSubprocess,
        pkt: cap_enc_ffmpeg::h264_packet::EncodedPacket,
    ) -> Result<(), EncodePacketError> {
        subprocess
            .write_video_packet(
                pkt.pts,
                pkt.dts,
                pkt.duration.max(0) as u64,
                pkt.is_keyframe,
                &pkt.data,
            )
            .map_err(|_| {
                EncodePacketError::Encode(ffmpeg::Error::Other {
                    errno: ffmpeg::ffi::AVERROR_EXTERNAL,
                })
            })
    }

    for i in 0..frame_count {
        let frame = synthetic_frame(i);
        let timestamp = std::time::Duration::from_millis(i * 33);
        let sub_ref = &mut subprocess;
        encoder
            .encode_frame(frame, timestamp, |pkt| ship_packet(sub_ref, pkt))
            .expect("encode_frame succeeds");
    }

    let sub_ref_flush = &mut subprocess;
    encoder
        .flush(|pkt| ship_packet(sub_ref_flush, pkt))
        .expect("flush succeeds");

    let report = subprocess.finish().expect("subprocess finish cleanly");
    assert_eq!(report.exit_code, Some(0));
    assert_eq!(report.packets_written, frame_count);

    let init_path = output_dir.join("init.mp4");
    assert!(
        init_path.exists(),
        "init.mp4 must exist after end-to-end encode"
    );
    let init_meta = std::fs::metadata(&init_path).unwrap();
    assert!(
        init_meta.len() > 100,
        "init.mp4 should be non-trivially sized, got {} bytes",
        init_meta.len()
    );

    let mut segments = Vec::new();
    for entry in std::fs::read_dir(&output_dir).unwrap().flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with("segment_") && name_str.ends_with(".m4s") {
            let meta = entry.metadata().unwrap();
            assert!(
                meta.len() > 0,
                "segment file {name_str} should be non-empty"
            );
            segments.push(entry.path());
        }
    }
    assert!(
        !segments.is_empty(),
        "expected at least one segment_*.m4s file"
    );
    segments.sort();
    let combined_path = temp_dir.path().join("combined.mp4");
    let mut combined = std::fs::read(init_path).unwrap();
    for segment in segments {
        combined.extend(std::fs::read(segment).unwrap());
    }
    std::fs::write(&combined_path, combined).unwrap();
    assert_eq!(decode_frames(&combined_path).len() as u64, frame_count);
}

fn decode_frames(path: &Path) -> Vec<(i64, blake3::Hash)> {
    use ffmpeg::Rescale;
    let mut input = ffmpeg::format::input(path).unwrap();
    let stream = input.streams().best(ffmpeg::media::Type::Video).unwrap();
    let stream_index = stream.index();
    let time_base = stream.time_base();
    let mut decoder = ffmpeg::codec::context::Context::from_parameters(stream.parameters())
        .unwrap()
        .decoder()
        .video()
        .unwrap();
    let mut decoded_frames = Vec::new();
    let mut receive_frames = |decoder: &mut ffmpeg::decoder::Video| loop {
        let mut frame = ffmpeg::frame::Video::empty();
        match decoder.receive_frame(&mut frame) {
            Ok(()) => {
                let mut hash = blake3::Hasher::new();
                for plane in 0..frame.planes() {
                    let width = frame.plane_width(plane) as usize;
                    for row in frame
                        .data(plane)
                        .chunks_exact(frame.stride(plane))
                        .take(frame.plane_height(plane) as usize)
                    {
                        hash.update(&row[..width]);
                    }
                }
                let pts = frame.pts().unwrap().rescale(time_base, (1, 1_000_000));
                decoded_frames.push((pts, hash.finalize()));
            }
            Err(ffmpeg::Error::Other { errno }) if errno == ffmpeg::ffi::EAGAIN => break,
            Err(ffmpeg::Error::Eof) => break,
            Err(error) => panic!("Failed to decode finalized recording: {error}"),
        }
    };
    for (stream, packet) in input.packets() {
        if stream.index() == stream_index {
            decoder.send_packet(&packet).unwrap();
            receive_frames(&mut decoder);
        }
    }
    decoder.send_eof().unwrap();
    receive_frames(&mut decoder);
    decoded_frames
}

#[test]
fn killed_writers_preserve_every_decoded_frame_and_timestamp() {
    use cap_recording::recovery::RecoveryManager;
    use std::time::{Duration, Instant};

    let temp = TempDir::new().unwrap();
    let (mut encoder, config) = synthetic_encoder(temp.path());
    let mut packets = Vec::new();
    let mut collect = |packet| {
        packets.push(packet);
        Ok(())
    };
    for index in 0..165 {
        encoder
            .encode_frame(
                synthetic_frame(index),
                Duration::from_millis(index * 33),
                &mut collect,
            )
            .unwrap();
    }
    encoder.flush(collect).unwrap();
    assert_eq!(packets.len(), 165);
    let run = |name: &str, crashes: &[usize]| {
        let directory = temp.path().join(name);
        let mut config = config.clone();
        config.output_directory = directory.clone();
        let mut writer =
            RespawningMuxerSubprocess::protected_for_testing(setup_muxer_binary(), config, 3)
                .unwrap();
        for (index, packet) in packets.iter().enumerate() {
            writer
                .write_video_packet(
                    packet.pts,
                    packet.dts,
                    packet.duration.max(0) as u64,
                    packet.is_keyframe,
                    &packet.data,
                )
                .unwrap();
            if crashes.contains(&(index + 1)) {
                if index + 1 == 89 {
                    // Generous: other tests load the machine when run in parallel.
                    let deadline = Instant::now() + Duration::from_secs(30);
                    let first = directory.join("segment_001.m4s");
                    while !first.exists() && Instant::now() < deadline {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    assert!(first.is_file());
                }
                writer.kill_for_testing().unwrap();
            }
        }
        let report = writer.finish().unwrap();
        assert_eq!(report.packets_written, packets.len() as u64);
        for attempt in 1..=crashes.len() {
            let respawn = directory.join(format!("respawn-{attempt}"));
            assert!(respawn.is_dir());
            // Recovery joins a protected writer's replacements as replayed files.
            assert!(respawn.join("replayed-writer").is_file());
        }
        let output = temp.path().join(format!("{name}.mp4"));
        RecoveryManager::finalize_to_progressive_mp4(&directory, &output).unwrap();
        decode_frames(&output)
    };
    let baseline = run("clean", &[]);
    assert_eq!(baseline.len(), packets.len());
    for (name, crashes) in [
        ("first-packet", &[1][..]),
        ("first-pair", &[2]),
        ("keyframe-boundary", &[12, 13]),
        ("before-first-segment", &[17]),
        ("before-rollover", &[60]),
        ("during-rollover", &[61]),
        ("after-rollover", &[63]),
        ("consecutive", &[1, 2, 3]),
        ("last-pair", &[164, 165]),
        ("mid-segment", &[89]),
        ("at-stop", &[165]),
        ("repeated", &[89, 92, 165]),
    ] {
        let recovered = run(name, crashes);
        assert_eq!(recovered.len(), baseline.len(), "{name}");
        for (index, (actual, expected)) in recovered.iter().zip(&baseline).enumerate() {
            assert_eq!(actual, expected, "{name} frame {index}");
        }
    }
}

/// Without protection a killed writer is replaced as it always was: lazily,
/// in a fresh directory, with nothing replayed, and the report counts the
/// last writer's packets.
#[test]
fn the_unprotected_writer_restarts_without_replay() {
    use std::time::Duration;

    let temp = TempDir::new().unwrap();
    let (mut encoder, config) = synthetic_encoder(temp.path());
    let mut packets = Vec::new();
    let mut collect = |packet| {
        packets.push(packet);
        Ok(())
    };
    for index in 0..40 {
        encoder
            .encode_frame(
                synthetic_frame(index),
                Duration::from_millis(index * 33),
                &mut collect,
            )
            .unwrap();
    }
    encoder.flush(collect).unwrap();
    let directory = temp.path().join("unprotected");
    let mut config = config.clone();
    config.output_directory = directory.clone();
    let mut writer = RespawningMuxerSubprocess::new(setup_muxer_binary(), config, None, 3).unwrap();
    for (index, packet) in packets.iter().enumerate() {
        writer
            .write_video_packet(
                packet.pts,
                packet.dts,
                packet.duration.max(0) as u64,
                packet.is_keyframe,
                &packet.data,
            )
            .unwrap();
        if index + 1 == 20 {
            writer.kill_for_testing().unwrap();
        }
    }
    assert_eq!(writer.respawn_attempts(), 1);
    let report = writer.finish().unwrap();
    assert_eq!(report.packets_written, packets.len() as u64 - 20);
    assert!(directory.join("respawn-1").is_dir());
    assert!(!directory.join("respawn-2").exists());
    // Joined as on main.
    assert!(!directory.join("respawn-1/replayed-writer").exists());
}

#[test]
fn replay_refuses_to_count_media_from_an_existing_recording() {
    let directory = TempDir::new().unwrap();
    let original = directory.path().join("segment_001.m4s");
    std::fs::write(&original, b"previous recording").unwrap();
    let config = minimal_video_config(directory.path(), Vec::new());
    assert!(matches!(
        RespawningMuxerSubprocess::protected_for_testing(setup_muxer_binary(), config, 2),
        Err(cap_recording::oop_muxer::MuxerSubprocessError::Replay(_))
    ));
    assert_eq!(std::fs::read(original).unwrap(), b"previous recording");
}

#[cfg(unix)]
#[test]
fn a_successful_exit_cannot_hide_a_missing_tail() {
    use cap_recording::oop_muxer::{MuxerSubprocessError, MuxerSubprocessFinishError};
    let directory = TempDir::new().unwrap();
    let binary = directory.path().join("silent-writer");
    write_script(
        &binary,
        &format!(
            "#!/bin/sh\necho '{}' >&2\nexec cat >/dev/null\n",
            cap_muxer_protocol::OUTPUT_READY
        ),
    );
    let config = minimal_video_config(directory.path(), Vec::new());
    let mut writer = RespawningMuxerSubprocess::protected_for_testing(binary, config, 2).unwrap();
    writer
        .write_video_packet(0, 0, 3000, true, &[1, 2, 3])
        .unwrap();
    assert!(matches!(
        writer.finish(),
        Err(MuxerSubprocessFinishError::Reaped(
            MuxerSubprocessError::Replay(_)
        ))
    ));
}

#[cfg(target_os = "macos")]
#[test]
fn incompatible_recordings_do_not_request_surfaces() {
    use cap_enc_ffmpeg::{h264::H264Preset, h264_packet::worker::Config};
    use cap_media_info::{Pixel, VideoInfo};

    for (format, preset, output, software) in [
        (Pixel::BGRA, H264Preset::Ultrafast, None, false),
        (Pixel::NV12, H264Preset::HighThroughput, None, false),
        (Pixel::NV12, H264Preset::Ultrafast, Some((320, 180)), false),
        (Pixel::NV12, H264Preset::Ultrafast, None, true),
    ] {
        let info = VideoInfo::from_raw_ffmpeg(format, TEST_WIDTH, TEST_HEIGHT, TEST_FPS);
        let mut config = Config::new(info, preset, 0.1, output).unwrap();
        if software {
            config.use_software();
        }
        config.prefer_surfaces();
        assert!(!config.uses_surfaces());
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires a hardware VideoToolbox H.264 encoder"]
fn surface_worker_replays_the_last_unacknowledged_picture_and_drains_once() {
    use cap_enc_ffmpeg::{
        h264::H264Preset,
        h264_packet::worker::{Config, Worker, copy_sample},
    };
    use cap_media_info::{Pixel, VideoInfo};
    use cidre::{cm, cv};
    use std::os::unix::net::UnixStream;

    let info = VideoInfo::from_raw_ffmpeg(Pixel::NV12, TEST_WIDTH, TEST_HEIGHT, TEST_FPS);
    let mut config = Config::new(info, H264Preset::Ultrafast, 0.1, None).unwrap();
    config.prefer_surfaces();
    assert!(config.uses_surfaces());
    let (tail, _writer) = UnixStream::pair().unwrap();
    let binary = setup_muxer_binary();

    let buf = cv::PixelBuf::new(320, 180, cv::PixelFormat::_420V, None).unwrap();
    let desc = cm::VideoFormatDesc::with_image_buf(&buf).unwrap();
    let timing = cm::SampleTimingInfo {
        duration: cm::Time::new(1, 30),
        pts: cm::Time::new(0, 30),
        dts: cm::Time::invalid(),
    };
    let source =
        cm::SampleBuf::with_image_buf(&buf, true, None, std::ptr::null(), &desc, &timing).unwrap();
    let sample = copy_sample(&source, TEST_WIDTH, TEST_HEIGHT).unwrap();
    let startup = std::time::Instant::now();
    let (mut first, stream) = Worker::spawn(&binary, &config, &tail, None).unwrap();
    let timeout = Worker::recovery_timeout(startup.elapsed());
    assert_eq!(stream.codec, "h264_videotoolbox");
    assert!(first.submit_surface(&source, 0, false).unwrap().is_empty());
    let packets = first.submit_surface(&sample, 33_333, true).unwrap();
    assert_eq!(packets.len(), 1);
    assert_eq!(packets[0].pts, 0);
    assert!(packets[0].is_keyframe);
    drop(first);

    let (mut replacement, next) =
        Worker::spawn_with_timeout(&binary, &config, &tail, None, timeout).unwrap();
    assert!(stream == next);
    assert!(
        replacement
            .submit_surface(&sample, 33_333, true)
            .unwrap()
            .is_empty()
    );
    let replay = replacement.submit_surface(&sample, 66_667, true).unwrap();
    assert_eq!(replay.len(), 1);
    assert_eq!(replay[0].pts, 33_333);
    assert!(replay[0].is_keyframe);
    let last = replacement.submit(None).unwrap();
    assert_eq!(last.len(), 1);
    assert_eq!(last[0].pts, 66_667);
    replacement.acknowledge_finish().unwrap();
}

#[cfg(target_os = "macos")]
#[test]
fn failed_encoder_startup_does_not_block_the_next_attempt() {
    use cap_enc_ffmpeg::{
        h264::H264Preset,
        h264_packet::worker::{Config, Worker},
    };
    use cap_media_info::{Pixel, VideoInfo};
    use std::{
        os::unix::net::UnixStream,
        time::{Duration, Instant},
    };

    let info = VideoInfo::from_raw_ffmpeg(Pixel::NV12, TEST_WIDTH, TEST_HEIGHT, TEST_FPS);
    let mut config = Config::new(info, H264Preset::Ultrafast, 0.1, None).unwrap();
    config.prefer_surfaces();
    assert!(config.uses_surfaces());
    let (tail, _writer) = UnixStream::pair().unwrap();
    let dir = TempDir::new().unwrap();
    let binary = dir.path().join("encoder");
    for (script, replacing) in [("exit 23", false), ("kill -STOP $$", true)] {
        write_script(&binary, &format!("#!/bin/sh\n{script}\n"));
        let start = Instant::now();
        let result = if replacing {
            Worker::spawn_with_timeout(
                &binary,
                &config,
                &tail,
                None,
                Worker::recovery_timeout(Duration::ZERO),
            )
        } else {
            Worker::spawn(&binary, &config, &tail, None)
        };
        let Err(error) = result else {
            panic!("invalid encoder passed startup")
        };
        assert!(start.elapsed() < Duration::from_secs(2));
        if replacing {
            assert!(matches!(
                error.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            ));
        } else {
            assert!(matches!(
                error.kind(),
                std::io::ErrorKind::UnexpectedEof
                    | std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::BrokenPipe
            ));
        }
    }
}
