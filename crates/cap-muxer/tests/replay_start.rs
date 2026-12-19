//! A replaced protected writer starts mid-take, at the frame after the last
//! one on disk. Its first frame must keep its exact time, not one rounded to
//! the millisecond.

use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

use cap_muxer_protocol::{
    Frame, HEARTBEAT_ENV, InitVideo, PACKET_FLAG_KEYFRAME, Packet, STREAM_INDEX_VIDEO, StartParams,
    write_frame, write_packet,
};
use ffmpeg::{codec, format, frame};

const WIDTH: u32 = 320;
const HEIGHT: u32 = 240;
const FPS: i64 = 30;
const MICROS: i64 = 1_000_000;

fn capture_time(index: i64) -> i64 {
    (index * MICROS + FPS / 2) / FPS
}

/// H.264 packets for `count` frames, keyframe first, no reordering.
fn encode(count: i64) -> (Vec<u8>, Vec<(bool, Vec<u8>)>) {
    ffmpeg::init().unwrap();
    let codec = codec::encoder::find_by_name("libx264").expect("libx264");
    let mut context = codec::context::Context::new_with_codec(codec)
        .encoder()
        .video()
        .unwrap();
    context.set_width(WIDTH);
    context.set_height(HEIGHT);
    context.set_format(format::Pixel::YUV420P);
    context.set_time_base((1, FPS as i32));
    context.set_frame_rate(Some((FPS as i32, 1)));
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
    for index in 0..count {
        let mut picture = frame::Video::new(format::Pixel::YUV420P, WIDTH, HEIGHT);
        for plane in 0..3 {
            picture.data_mut(plane).fill((index * 5 % 255) as u8);
        }
        picture.set_pts(Some(index));
        encoder.send_frame(&picture).unwrap();
        while encoder.receive_packet(&mut packet).is_ok() {
            packets.push((packet.is_key(), packet.data().unwrap().to_vec()));
        }
    }
    encoder.send_eof().unwrap();
    while encoder.receive_packet(&mut packet).is_ok() {
        packets.push((packet.is_key(), packet.data().unwrap().to_vec()));
    }
    (extradata, packets)
}

/// Writes frames `first..first + packets.len()` at their capture times in
/// microseconds through a protected writer.
fn write(directory: &Path, first: i64, extradata: Vec<u8>, packets: &[(bool, Vec<u8>)]) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_cap-muxer"))
        .env("CAP_MUXER_LOG", "warn")
        .env(HEARTBEAT_ENV, "60000")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    write_frame(
        &mut stdin,
        &Frame::InitVideo(InitVideo {
            codec: "libx264".into(),
            width: WIDTH,
            height: HEIGHT,
            frame_rate_num: FPS as i32,
            frame_rate_den: 1,
            time_base_num: 1,
            time_base_den: MICROS as i32,
            extradata,
            segment_duration_ms: 1000,
        }),
    )
    .unwrap();
    write_frame(
        &mut stdin,
        &Frame::Start(StartParams {
            output_directory: directory.to_string_lossy().into_owned(),
            init_segment_name: "init.mp4".into(),
            media_segment_pattern: "segment_$Number%03d$.m4s".into(),
        }),
    )
    .unwrap();
    for (offset, (key, data)) in packets.iter().enumerate() {
        let index = first + offset as i64;
        let pts = capture_time(index);
        write_packet(
            &mut stdin,
            &Packet {
                stream_index: STREAM_INDEX_VIDEO,
                pts,
                dts: pts,
                duration: u64::try_from(capture_time(index + 1) - pts).unwrap(),
                flags: if *key { PACKET_FLAG_KEYFRAME } else { 0 },
                data,
            },
        )
        .unwrap();
    }
    write_frame(&mut stdin, &Frame::Finish).unwrap();
    stdin.flush().unwrap();
    drop(stdin);
    assert_eq!(child.wait().unwrap().code(), Some(0));
}

/// Presentation times in microseconds of the files the writer left, read as
/// one stream (init, then the segments in order).
fn read_times(directory: &Path) -> Vec<i64> {
    let mut segments = std::fs::read_dir(directory)
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "m4s"))
        .collect::<Vec<_>>();
    segments.sort();
    let joined = directory.join("joined.mp4");
    let mut bytes = std::fs::read(directory.join("init.mp4")).unwrap();
    for segment in segments {
        bytes.extend(std::fs::read(segment).unwrap());
    }
    std::fs::write(&joined, bytes).unwrap();
    let mut input = format::input(&joined).unwrap();
    let time_base = input
        .streams()
        .best(ffmpeg::media::Type::Video)
        .unwrap()
        .time_base();
    input
        .packets()
        .filter_map(|(_, packet)| packet.pts())
        .map(|pts| {
            pts * i64::from(time_base.numerator()) * MICROS / i64::from(time_base.denominator())
        })
        .collect()
}

#[test]
fn a_replaced_writer_keeps_the_exact_time_of_its_first_frame() {
    // Frame 62 at 30 fps is 2066.667 ms, between two whole milliseconds.
    const FIRST: i64 = 62;
    let (extradata, packets) = encode(40);
    let directory = tempfile::tempdir().unwrap();
    let output = directory.path().join("respawn-1");
    write(&output, FIRST, extradata, &packets);
    let times = read_times(&output);
    let expected = (FIRST..FIRST + packets.len() as i64)
        .map(capture_time)
        .collect::<Vec<_>>();
    assert_eq!(times, expected);
}
