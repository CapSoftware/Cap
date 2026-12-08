"""Scratch only, never in a PR. The forced-order seam for proof A, the same lines for main and for the fix.
core.rs, in the video mux task: with TAIL_SEAM set in the environment the frame loop waits on a token of its own
that is never cancelled, so it ends only when its frame channel closes ("mux-video stream ended (rx closed)").
The task's own stop token is left alone, so what the tree does AFTER the loop with it is the tree's own code.
Without TAIL_SEAM the loop waits on a clone of the tree's token and nothing changes.
studio_recording.rs: one ignored test making one recording with the real actor into TAIL_OUT (TAIL_SHAPE = pause,
stop or instant; system audio on) and printing one TAILPROBE line; it logs "tail probe: stop requested" before
every pause and stop, so the time to the rx-closed line can be read from the take's log.
Usage: tail_probe_patch2.py <repo root>"""
import sys

root = sys.argv[1]
p = root + "/crates/recording/src/output_pipeline/core.rs"
s = open(p).read()
old = """        let res = stop_token
            .run_until_cancelled(async {
                loop {
                    let mut waited_for_frame = true;
"""
assert s.count(old) == 1, s.count(old)
s = s.replace(old, """        let frame_loop_token = if std::env::var("TAIL_SEAM").is_ok() {
            CancellationToken::new()
        } else {
            stop_token.clone()
        };
        let res = frame_loop_token
            .run_until_cancelled(async {
                loop {
                    let mut waited_for_frame = true;
""")
open(p, "w").write(s)

p = root + "/crates/recording/src/studio_recording.rs"
s = open(p).read()
anchor = "    fn test_video_info() -> VideoInfo {"
assert s.count(anchor) == 1
test = r'''    #[cfg(target_os = "macos")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore = "records the real screen"]
    async fn tail_probe() {
        tracing_subscriber::fmt()
            .with_writer(std::io::stderr)
            .with_ansi(false)
            .try_init()
            .ok();
        ::ffmpeg::init().unwrap();
        let shape = std::env::var("TAIL_SHAPE").unwrap();
        let dir = std::path::PathBuf::from(std::env::var("TAIL_OUT").unwrap());
        let limit = Duration::from_secs(40);
        let ms = |since: Instant| since.elapsed().as_secs_f64() * 1000.0;
        let content: SendableShareableContent = cidre::sc::ShareableContent::current()
            .await
            .expect("Screen Recording permission is required")
            .into();
        let target = screen_capture::ScreenCaptureTarget::Display {
            id: scap_targets::Display::primary().id(),
        };
        let mut line = format!(
            "TAILPROBE shape={shape} seam={}",
            std::env::var("TAIL_SEAM").is_ok()
        );
        if shape == "instant" {
            let handle = crate::instant_recording::Actor::builder(dir.clone(), target)
                .with_system_audio(true)
                .build(Some(content))
                .await
                .unwrap();
            let started = Instant::now();
            tokio::time::sleep(Duration::from_millis(3500)).await;
            line += &format!(" part0_ms={:.0}", ms(started));
            tracing::info!("tail probe: stop requested");
            let asked = Instant::now();
            let stopped = tokio::time::timeout(limit, handle.stop()).await;
            line += &format!(" stop_ms={:.0}", ms(asked));
            match &stopped {
                Ok(Ok(completed)) => line += &format!(" stop=ok status={:?}", completed.meta).replace(", ", ","),
                Ok(Err(error)) => line += &format!(" stop=ERR[{error:#}]"),
                Err(_) => line += " stop=DID_NOT_RETURN_IN_40S",
            }
            println!("{line}");
            return;
        }
        let handle = Actor::builder(dir.clone(), target)
            .with_system_audio(true)
            .with_max_fps(30)
            .with_keyboard_capture(false)
            .build(Some(content))
            .await
            .unwrap();
        let started = Instant::now();
        tokio::time::sleep(Duration::from_millis(3500)).await;
        if shape == "pause" {
            let part = ms(started);
            tracing::info!("tail probe: stop requested");
            let asked = Instant::now();
            let paused = tokio::time::timeout(limit, handle.pause()).await;
            line += &format!(
                " part0_ms={part:.0} pause_ok={} pause_ms={:.0}",
                matches!(paused, Ok(Ok(()))),
                ms(asked)
            );
            tokio::time::sleep(Duration::from_millis(700)).await;
            let asked = Instant::now();
            let resumed = tokio::time::timeout(limit, handle.resume()).await;
            line += &format!(
                " resume_ok={} resume_ms={:.0}",
                matches!(resumed, Ok(Ok(()))),
                ms(asked)
            );
            let resumed_at = Instant::now();
            tokio::time::sleep(Duration::from_millis(3500)).await;
            line += &format!(" part1_ms={:.0}", ms(resumed_at));
        } else {
            line += &format!(" part0_ms={:.0}", ms(started));
        }
        tracing::info!("tail probe: stop requested");
        let asked = Instant::now();
        let stopped = tokio::time::timeout(limit, handle.stop()).await;
        line += &format!(" stop_ms={:.0}", ms(asked));
        match &stopped {
            Ok(Ok(completed)) => {
                line += &format!(" stop=ok status={:?}", completed.meta.status());
            }
            Ok(Err(error)) => line += &format!(" stop=ERR[{error:#}]"),
            Err(_) => line += " stop=DID_NOT_RETURN_IN_40S",
        }
        println!("{line}");
    }

'''
s = s.replace(anchor, test + anchor)
open(p, "w").write(s)
print("tail probe patch 2 applied")
