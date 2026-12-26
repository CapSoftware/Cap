use cap_export::{
    ExporterBase,
    mov::MovExportSettings,
    mp4::{ExportCompression, Mp4ExportSettings, turbo::TurboOptions},
};
use cap_project::{ProjectConfiguration, XY};
use std::{
    fs,
    path::Path,
    process::Command,
    sync::{Arc, Mutex, atomic::AtomicBool},
};

static ENV_LOCK: Mutex<()> = Mutex::new(());

fn create_vfr_hold_project(path: &Path) {
    fs::create_dir_all(path).unwrap();
    let video = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=0x1e3a5f:s=320x180:r=30:d=0.6",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=320x180:r=30:d=0.4",
            "-f",
            "lavfi",
            "-i",
            "color=c=0x5f2d1e:s=320x180:r=30:d=0.6",
            "-filter_complex",
            "[0:v][1:v][2:v]concat=n=3:v=1:a=0,format=yuv420p[v]",
            "-map",
            "[v]",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-threads",
            "1",
        ])
        .arg(path.join("display.mp4"))
        .output()
        .unwrap();
    assert!(
        video.status.success(),
        "{}",
        String::from_utf8_lossy(&video.stderr)
    );
    fs::write(
        path.join("recording-meta.json"),
        serde_json::to_vec(&serde_json::json!({
            "pretty_name": "Skip unchanged frames test",
            "display": { "path": "display.mp4", "fps": 30 }
        }))
        .unwrap(),
    )
    .unwrap();
}

fn framemd5_lines(path: &Path) -> Vec<String> {
    let output = Command::new("ffmpeg")
        .args(["-v", "error", "-xerror", "-i"])
        .arg(path)
        .args([
            "-map",
            "0:v:0",
            "-fps_mode",
            "passthrough",
            "-f",
            "framemd5",
            "-",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .filter(|line| !line.starts_with('#') && !line.trim().is_empty())
        .map(str::to_string)
        .collect()
}

fn set_skip_disabled(disabled: bool) {
    unsafe {
        if disabled {
            std::env::set_var("CAP_EXPORT_DISABLE_FRAME_SKIP", "1");
        } else {
            std::env::remove_var("CAP_EXPORT_DISABLE_FRAME_SKIP");
        }
    }
}

async fn run_mp4_export(
    project: &Path,
    output: &Path,
    optimize_filesize: bool,
    force_ffmpeg_decoder: bool,
) -> std::path::PathBuf {
    let base = Box::pin(
        ExporterBase::builder(project.to_path_buf())
            .with_config(ProjectConfiguration::default())
            .with_output_path(output.to_path_buf())
            .with_force_ffmpeg_decoder(force_ffmpeg_decoder)
            .build(),
    )
    .await
    .unwrap();
    let settings = Mp4ExportSettings {
        fps: 60,
        resolution_base: XY::new(320, 180),
        compression: ExportCompression::Maximum,
        custom_bpp: None,
        force_ffmpeg_decoder,
        optimize_filesize,
    };
    Box::pin(settings.export(base, |_| true)).await.unwrap()
}

async fn run_turbo_mp4_export(project: &Path, output: &Path) -> std::path::PathBuf {
    let prepared = Box::pin(
        ExporterBase::builder(project.to_path_buf())
            .with_config(ProjectConfiguration::default())
            .with_output_path(output.to_path_buf())
            .build_for_mp4(Arc::new(AtomicBool::new(false))),
    )
    .await
    .unwrap();
    let settings = Mp4ExportSettings {
        fps: 60,
        resolution_base: XY::new(320, 180),
        compression: ExportCompression::Maximum,
        custom_bpp: None,
        force_ffmpeg_decoder: false,
        optimize_filesize: false,
    };
    Box::pin(settings.export_prepared_turbo(
        prepared,
        TurboOptions {
            chunks: Some(2),
            strict: true,
        },
        |_| true,
    ))
    .await
    .unwrap()
}

async fn run_mov_export(project: &Path, output: &Path) -> std::path::PathBuf {
    let base = Box::pin(
        ExporterBase::builder(project.to_path_buf())
            .with_config(ProjectConfiguration::default())
            .with_output_path(output.to_path_buf())
            .build(),
    )
    .await
    .unwrap();
    let settings = MovExportSettings {
        fps: 60,
        resolution_base: XY::new(320, 180),
        cursor_only: false,
    };
    Box::pin(settings.export(base, |_| true)).await.unwrap()
}

#[test]
fn end_to_end_mp4_and_mov_exports_are_bit_exact_with_frame_skip() {
    let _guard = ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(|| {
            let dir = tempfile::tempdir().unwrap();
            let project = dir.path().join("project.cap");
            create_vfr_hold_project(&project);

            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();

            for force_ffmpeg in [false, true] {
                let out_off = dir.path().join(format!("sw-off-{force_ffmpeg}.mp4"));
                let out_on = dir.path().join(format!("sw-on-{force_ffmpeg}.mp4"));

                set_skip_disabled(true);
                let written_off =
                    runtime.block_on(run_mp4_export(&project, &out_off, true, force_ffmpeg));
                set_skip_disabled(false);
                let written_on =
                    runtime.block_on(run_mp4_export(&project, &out_on, true, force_ffmpeg));

                let md5_off = framemd5_lines(&written_off);
                let md5_on = framemd5_lines(&written_on);
                assert!(
                    md5_off.len() >= 90,
                    "expected >=90 frames, got {}",
                    md5_off.len()
                );
                assert_eq!(
                    md5_on, md5_off,
                    "bit-exact framemd5 mismatch on libx264 export (force_ffmpeg={force_ffmpeg})"
                );
            }

            let hw_off = dir.path().join("hw-off.mp4");
            let hw_on = dir.path().join("hw-on.mp4");
            set_skip_disabled(true);
            let written_hw_off = runtime.block_on(run_mp4_export(&project, &hw_off, false, false));
            set_skip_disabled(false);
            let written_hw_on = runtime.block_on(run_mp4_export(&project, &hw_on, false, false));
            let hw_md5_off = framemd5_lines(&written_hw_off);
            let hw_md5_on = framemd5_lines(&written_hw_on);
            assert_eq!(hw_md5_on.len(), hw_md5_off.len());
            assert_eq!(
                hw_md5_on, hw_md5_off,
                "bit-exact framemd5 mismatch on hardware MP4 export"
            );

            let turbo_off = dir.path().join("turbo-off.mp4");
            let turbo_on = dir.path().join("turbo-on.mp4");
            set_skip_disabled(true);
            let written_turbo_off = runtime.block_on(run_turbo_mp4_export(&project, &turbo_off));
            set_skip_disabled(false);
            let written_turbo_on = runtime.block_on(run_turbo_mp4_export(&project, &turbo_on));
            let turbo_md5_off = framemd5_lines(&written_turbo_off);
            let turbo_md5_on = framemd5_lines(&written_turbo_on);
            assert_eq!(turbo_md5_on.len(), turbo_md5_off.len());
            assert_eq!(
                turbo_md5_on, turbo_md5_off,
                "bit-exact framemd5 mismatch on turbo MP4 export"
            );

            let mov_off = dir.path().join("mov-off.mov");
            let mov_on = dir.path().join("mov-on.mov");
            set_skip_disabled(true);
            let written_mov_off = runtime.block_on(run_mov_export(&project, &mov_off));
            set_skip_disabled(false);
            let written_mov_on = runtime.block_on(run_mov_export(&project, &mov_on));
            let mov_md5_off = framemd5_lines(&written_mov_off);
            let mov_md5_on = framemd5_lines(&written_mov_on);
            assert_eq!(mov_md5_on.len(), mov_md5_off.len());
            assert_eq!(
                mov_md5_on, mov_md5_off,
                "bit-exact framemd5 mismatch on MOV ProRes export"
            );
        })
        .unwrap()
        .join()
        .unwrap();
}
