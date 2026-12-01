// Scratch example (not committed): writes real Cap Studio projects for the
// real-app fuzz run. Usage: fuzz_fixtures <out dir>
use cap_verify::audio_code::AudioSource;
use cap_verify::fixture::{
    AudioTrackSpec, FixtureSpec, SegmentSpec, Timing, VideoTrackSpec, write_fixture,
};

fn audio(source: AudioSource, duration: f64) -> AudioTrackSpec {
    AudioTrackSpec {
        source,
        sample_rate: 48_000,
        channels: if source == AudioSource::System { 2 } else { 1 },
        duration,
        start_time: 0.0,
    }
}

fn segment(w: u32, h: u32, fps: u32, duration: f64, camera: bool) -> SegmentSpec {
    SegmentSpec {
        display: VideoTrackSpec::new(w, h, fps, Timing::Constant { duration }),
        camera: camera
            .then(|| VideoTrackSpec::new(320, 240, 30, Timing::Constant { duration })),
        mic: Some(audio(AudioSource::Mic, duration)),
        system_audio: Some(audio(AudioSource::System, duration)),
    }
}

fn main() -> anyhow::Result<()> {
    let out = std::path::PathBuf::from(std::env::args().nth(1).expect("out dir"));
    std::fs::create_dir_all(&out)?;
    let specs = [
        FixtureSpec {
            name: "short".into(),
            segments: vec![segment(1920, 1080, 30, 20.0, true)],
        },
        FixtureSpec {
            name: "clips".into(),
            segments: vec![
                segment(1280, 720, 30, 8.0, true),
                segment(1280, 720, 60, 6.0, false),
                segment(1920, 1080, 30, 7.0, true),
            ],
        },
        FixtureSpec {
            name: "long".into(),
            segments: vec![segment(640, 360, 10, 3600.0, false)],
        },
    ];
    for spec in &specs {
        let dir = out.join(format!("{}.cap", spec.name));
        let started = std::time::Instant::now();
        write_fixture(spec, &dir)?;
        println!("{} in {:.1?}", dir.display(), started.elapsed());
    }
    Ok(())
}
