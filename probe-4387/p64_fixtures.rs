// Probe example (not committed to the product): writes Studio projects with
// this tree's own fixture writer and project serializer.
// Usage: p64_fixtures <out dir> <set>   set = old (plain, zoom, captions) | new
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

fn segment(duration: f64, camera: bool) -> SegmentSpec {
    SegmentSpec {
        display: VideoTrackSpec::new(1920, 1080, 30, Timing::Constant { duration }),
        camera: camera.then(|| VideoTrackSpec::new(640, 480, 30, Timing::Constant { duration })),
        mic: Some(audio(AudioSource::Mic, duration)),
        system_audio: Some(audio(AudioSource::System, duration)),
    }
}

fn main() -> anyhow::Result<()> {
    let out = std::path::PathBuf::from(std::env::args().nth(1).expect("out dir"));
    let set = std::env::args().nth(2).unwrap_or_else(|| "old".into());
    std::fs::create_dir_all(&out)?;
    let specs: Vec<(&str, f64, bool)> = if set == "new" {
        vec![("new", 8.0, true)]
    } else {
        vec![("plain", 8.0, true), ("zoom", 10.0, false), ("captions", 8.0, false)]
    };
    for (name, duration, camera) in specs {
        let spec = FixtureSpec {
            name: name.into(),
            segments: vec![segment(duration, camera)],
        };
        let dir = out.join(format!("{name}.cap"));
        write_fixture(&spec, &dir)?;
        println!("{}", dir.display());
    }
    Ok(())
}
