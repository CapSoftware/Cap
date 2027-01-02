#![cfg(target_os = "linux")]

use cap_rendering::{
    DecodedFrame, PixelFormat,
    decoder::{DecoderType, spawn_decoder},
};
use std::{
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

fn video(path: &Path, size: &str) {
    let result = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i"])
        .arg(format!("testsrc2=size={size}:rate=30:duration=2"))
        .args([
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-bf",
            "3",
            "-g",
            "30",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(path)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

fn visible_pixels(frame: &DecodedFrame) -> (Option<f64>, Vec<u8>) {
    let rows = |plane: Option<&[u8]>, stride: u32, width: u32, height: u32| {
        plane
            .unwrap()
            .chunks(stride as usize)
            .take(height as usize)
            .flat_map(|row| row[..width as usize].to_vec())
            .collect::<Vec<_>>()
    };
    let (width, height) = (frame.width(), frame.height());
    let (chroma_width, chroma_height) = (width.div_ceil(2), height.div_ceil(2));
    let mut pixels = rows(frame.y_plane(), frame.y_stride(), width, height);
    match frame.format() {
        PixelFormat::Yuv420p => {
            pixels.extend(rows(
                frame.u_plane(),
                frame.uv_stride(),
                chroma_width,
                chroma_height,
            ));
            pixels.extend(rows(
                frame.v_plane(),
                frame.uv_stride(),
                chroma_width,
                chroma_height,
            ));
        }
        PixelFormat::Nv12 => pixels.extend(rows(
            frame.uv_plane(),
            frame.uv_stride(),
            chroma_width * 2,
            chroma_height,
        )),
        PixelFormat::Rgba => panic!("software decoding returns YUV frames"),
    }
    (frame.presentation_secs(), pixels)
}

fn threads() -> (usize, usize) {
    let names = std::fs::read_dir("/proc/self/task")
        .unwrap()
        .filter_map(|task| std::fs::read_to_string(task.ok()?.path().join("comm")).ok())
        .collect::<Vec<_>>();
    let codec = names.iter().filter(|name| name.starts_with("av:")).count();
    (names.len(), codec)
}

fn descriptors_open_in(directory: &Path) -> usize {
    std::fs::read_dir("/proc/self/fd")
        .unwrap()
        .filter_map(|entry| std::fs::read_link(entry.ok()?.path()).ok())
        .filter(|target| target.starts_with(directory))
        .count()
}

async fn wait_for(mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        if condition() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    condition()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "Waits out the idle decoder retain twice and requires ffmpeg"]
async fn idle_segment_decoders_release_their_threads_and_reopen_to_the_same_frames() {
    ffmpeg::init().unwrap();
    let directory = tempfile::tempdir().unwrap();
    let directory = directory.path().canonicalize().unwrap();
    let tracks = (0..8)
        .flat_map(|segment| {
            [("screen", "1280x720"), ("camera", "640x360")]
                .map(|(name, size)| (name, size, directory.join(format!("{name}-{segment}.mp4"))))
        })
        .collect::<Vec<_>>();
    for (_, size, path) in &tracks {
        video(path, size);
    }

    let (threads_at_start, _) = threads();
    let decoders = futures::future::try_join_all(
        tracks
            .iter()
            .map(|(name, _, path)| spawn_decoder(name, path.clone(), 30, 0.0, false)),
    )
    .await
    .unwrap();
    let times = [0.0, 0.9, 0.933, 0.3, 1.95, 1.0, 0.1];
    let mut expected = Vec::new();
    for decoder in &decoders {
        assert_eq!(decoder.decoder_type(), DecoderType::FFmpegSoftware);
        for time in times {
            expected.push(visible_pixels(
                &decoder.get_frame_initial(time).await.unwrap(),
            ));
        }
    }
    let (threads_open, codec_threads_open) = threads();
    assert_eq!(descriptors_open_in(&directory), decoders.len());
    assert!(codec_threads_open >= decoders.len());

    assert!(
        wait_for(|| descriptors_open_in(&directory) == 0).await,
        "idle decoders kept their inputs open"
    );
    let (threads_idle, codec_threads_idle) = threads();
    eprintln!(
        "threads: {threads_open} open ({codec_threads_open} libavcodec), {threads_idle} idle ({codec_threads_idle} libavcodec)"
    );
    assert_eq!(codec_threads_idle, 0);
    assert!(threads_idle + codec_threads_open <= threads_open);

    let mut expected = expected.iter();
    for decoder in &decoders {
        let woke = Instant::now();
        for time in times {
            let frame = decoder.get_frame_initial(time).await.unwrap();
            if time == times[0] {
                eprintln!("first frame after an idle release in {:?}", woke.elapsed());
            }
            assert_eq!(
                &visible_pixels(&frame),
                expected.next().unwrap(),
                "time {time}"
            );
        }
    }

    assert!(wait_for(|| descriptors_open_in(&directory) == 0).await);
    drop(decoders);
    assert!(
        wait_for(|| threads().0 <= threads_at_start).await,
        "decoder workers outlived their handles"
    );
}
