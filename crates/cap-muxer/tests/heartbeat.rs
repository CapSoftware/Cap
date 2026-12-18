//! Protected recording's writer reports that it is alive while it works, and
//! exits when one frame keeps it busy past its work limit with no output, so
//! the recorder replaces a writer that is stuck rather than slow.

use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc::{Receiver, RecvTimeoutError},
    time::{Duration, Instant},
};

use cap_muxer_protocol::{
    Frame, HEARTBEAT, HEARTBEAT_ENV, InitVideo, PACKET_FLAG_KEYFRAME, Packet, STREAM_INDEX_VIDEO,
    StartParams, write_frame, write_packet,
};
use ffmpeg::{codec, format, frame};

const WIDTH: u32 = 320;
const HEIGHT: u32 = 240;
const FPS: i32 = 30;

type EncodedPacket = (i64, i64, bool, Vec<u8>);

fn encode(count: i64) -> (Vec<u8>, Vec<EncodedPacket>) {
    ffmpeg::init().unwrap();
    let codec = codec::encoder::find_by_name("libx264").expect("libx264");
    let mut context = codec::context::Context::new_with_codec(codec)
        .encoder()
        .video()
        .unwrap();
    context.set_width(WIDTH);
    context.set_height(HEIGHT);
    context.set_format(format::Pixel::YUV420P);
    context.set_time_base((1, FPS));
    context.set_frame_rate(Some((FPS, 1)));
    context.set_gop(FPS as u32);
    context.set_max_b_frames(0);
    context.set_flags(codec::Flags::GLOBAL_HEADER);
    let mut options = ffmpeg::Dictionary::new();
    options.set("preset", "ultrafast");
    options.set("tune", "zerolatency");
    let mut encoder = context.open_as_with(codec, options).unwrap();
    let extradata = unsafe {
        let ctx = encoder.as_ptr();
        std::slice::from_raw_parts((*ctx).extradata, (*ctx).extradata_size as usize).to_vec()
    };
    let mut packets = Vec::new();
    let mut packet = ffmpeg::Packet::empty();
    let mut drain = |encoder: &mut ffmpeg::encoder::Video, packets: &mut Vec<_>| {
        while encoder.receive_packet(&mut packet).is_ok() {
            packets.push((
                packet.pts().unwrap(),
                packet.dts().unwrap(),
                packet.is_key(),
                packet.data().unwrap().to_vec(),
            ));
        }
    };
    for index in 0..count {
        let mut picture = frame::Video::new(format::Pixel::YUV420P, WIDTH, HEIGHT);
        for plane in 0..3 {
            picture.data_mut(plane).fill((index * 3 % 255) as u8);
        }
        picture.set_pts(Some(index));
        encoder.send_frame(&picture).unwrap();
        drain(&mut encoder, &mut packets);
    }
    encoder.send_eof().unwrap();
    drain(&mut encoder, &mut packets);
    (extradata, packets)
}

struct Writer {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<(Instant, String)>,
}

impl Writer {
    fn start(work_limit_ms: u64) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_cap-muxer"))
            .env("CAP_MUXER_LOG", "warn")
            .env(HEARTBEAT_ENV, work_limit_ms.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        let (sender, lines) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines() {
                let Ok(line) = line else { return };
                if sender.send((Instant::now(), line)).is_err() {
                    return;
                }
            }
        });
        Self {
            child,
            stdin,
            lines,
        }
    }

    fn send(&mut self, frame: &Frame) {
        write_frame(&mut self.stdin, frame).unwrap();
        self.stdin.flush().unwrap();
    }

    fn init(&mut self, extradata: Vec<u8>) {
        self.send(&Frame::InitVideo(InitVideo {
            codec: "libx264".into(),
            width: WIDTH,
            height: HEIGHT,
            frame_rate_num: FPS,
            frame_rate_den: 1,
            time_base_num: 1,
            time_base_den: FPS,
            extradata,
            segment_duration_ms: 1000,
        }));
    }

    fn start_output(&mut self, directory: &std::path::Path) {
        self.send(&Frame::Start(StartParams {
            output_directory: directory.to_string_lossy().into_owned(),
            init_segment_name: "init.mp4".into(),
            media_segment_pattern: "segment_$Number%03d$.m4s".into(),
        }));
    }

    /// Lines from cap-muxer until `wait` passes with nothing new.
    fn lines_until_quiet_for(&self, wait: Duration, give_up: Duration) -> Vec<(Instant, String)> {
        let deadline = Instant::now() + give_up;
        let mut lines = Vec::new();
        while Instant::now() < deadline {
            match self.lines.recv_timeout(wait) {
                Ok(line) => lines.push(line),
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => break,
            }
        }
        lines
    }

    /// Every line from cap-muxer for `span`.
    fn lines_for(&self, span: Duration) -> Vec<(Instant, String)> {
        let until = Instant::now() + span;
        let mut lines = Vec::new();
        while let Some(left) = until.checked_duration_since(Instant::now()) {
            match self.lines.recv_timeout(left) {
                Ok(line) => lines.push(line),
                Err(_) => break,
            }
        }
        lines
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn beats(lines: &[(Instant, String)]) -> usize {
    lines.iter().filter(|(_, line)| line == HEARTBEAT).count()
}

#[test]
fn a_writer_waiting_for_input_says_nothing() {
    let (extradata, packets) = encode(45);
    let directory = tempfile::tempdir().unwrap();
    let mut writer = Writer::start(60_000);
    writer.init(extradata);
    writer.start_output(&directory.path().join("display"));
    for (pts, dts, key, data) in &packets {
        write_packet(
            &mut writer.stdin,
            &Packet {
                stream_index: STREAM_INDEX_VIDEO,
                pts: *pts,
                dts: *dts,
                duration: 1,
                flags: if *key { PACKET_FLAG_KEYFRAME } else { 0 },
                data,
            },
        )
        .unwrap();
    }
    writer.stdin.flush().unwrap();
    // Once the writer has caught up, it waits for input and reports nothing.
    let settled = writer.lines_until_quiet_for(Duration::from_millis(300), Duration::from_secs(10));
    assert!(
        settled
            .iter()
            .any(|(_, line)| line == cap_muxer_protocol::OUTPUT_READY),
        "the output opens: {settled:?}"
    );
    assert_eq!(beats(&writer.lines_for(Duration::from_millis(500))), 0);

    writer.send(&Frame::Finish);
    let status = writer.child.wait().unwrap();
    assert_eq!(status.code(), Some(0));
}

/// An output that never accepts a byte (a FIFO nobody reads) holds the writer
/// inside one frame for good.
#[cfg(unix)]
#[test]
fn a_writer_stuck_on_one_frame_exits_after_its_work_limit() {
    const LIMIT: Duration = Duration::from_millis(400);
    let directory = tempfile::tempdir().unwrap();
    let output = directory.path().join("display");
    std::fs::create_dir_all(&output).unwrap();
    let fifo =
        std::ffi::CString::new(output.join("init.mp4").to_string_lossy().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);

    let (extradata, _) = encode(1);
    let mut writer = Writer::start(LIMIT.as_millis() as u64);
    writer.init(extradata);
    let started = Instant::now();
    writer.start_output(&output);

    let lines = writer.lines_for(LIMIT + Duration::from_secs(2));
    let stuck = lines
        .iter()
        .position(|(_, line)| line.starts_with("cap-muxer stuck on one frame"))
        .unwrap_or_else(|| panic!("the writer says it is stuck: {lines:?}"));
    let (stuck_at, _) = lines[stuck];
    assert!(stuck_at.duration_since(started) >= LIMIT.saturating_sub(Duration::from_millis(50)));
    assert!(
        beats(&lines[..stuck]) >= 5,
        "it reports while the frame is young: {lines:?}"
    );
    assert_eq!(
        beats(&lines[stuck..]),
        0,
        "and nothing after its work limit: {lines:?}"
    );
    let status = writer.child.wait().unwrap();
    assert_eq!(status.code(), Some(70), "it exits as stuck");
}
