use crate::{
    cache::ExportCache,
    export_key::{
        ExportIdentity, chunk_key_parts, chunk_local_config, content_chunk_key_parts,
        fingerprint_project,
    },
    mp4::chunk_plan::{chunk_key_material, content_keys_eligible},
};
use cap_project::ProjectConfiguration;
use serde_json::Value;

#[derive(Clone)]
pub(crate) struct ChunkCacheHandle {
    pub cache: ExportCache,
    pub key: String,
}

pub(crate) struct ChunkKeyContext {
    pub identity: ExportIdentity,
    pub source_digest: [u8; 32],
    pub encoder_tag: String,
}

impl ChunkKeyContext {
    pub(crate) fn new(
        project_path: &std::path::Path,
        project: &ProjectConfiguration,
        output_path: &std::path::Path,
        adapter_name: &str,
        software_adapter: bool,
        encoder_tag: String,
    ) -> Option<Self> {
        let source_digest = fingerprint_project(project_path, project, Some(output_path))?;
        Some(Self {
            identity: ExportIdentity::runtime(adapter_name, software_adapter),
            source_digest,
            encoder_tag,
        })
    }

    pub(crate) fn chunk_key(
        &self,
        project: &ProjectConfiguration,
        fps: u32,
        start_frame: u32,
        end_frame: u32,
        preroll: u32,
    ) -> Option<String> {
        if content_keys_eligible(project)
            && let Some(material) =
                chunk_key_material(project, fps, start_frame, end_frame, preroll)
        {
            return Some(content_chunk_key_parts(
                &self.identity,
                &self.source_digest,
                &material.config,
                &material.content,
                &self.encoder_tag,
            ));
        }
        let config = chunk_local_config(project, fps, start_frame, end_frame, preroll)?;
        Some(compute_chunk_key(
            &self.identity,
            &self.source_digest,
            &config,
            &self.encoder_tag,
            start_frame,
            end_frame,
            preroll,
        ))
    }
}

pub(crate) fn compute_chunk_key(
    identity: &ExportIdentity,
    source_digest: &[u8; 32],
    local_config: &Value,
    encoder_tag: &str,
    start_frame: u32,
    end_frame: u32,
    preroll: u32,
) -> String {
    chunk_key_parts(
        identity,
        source_digest,
        local_config,
        encoder_tag,
        start_frame,
        end_frame,
        preroll,
    )
}

pub(crate) fn commit_spool(handle: &ChunkCacheHandle, source: &std::path::Path, packet_count: u32) {
    if packet_count == 0 {
        return;
    }
    if let Err(error) = handle.cache.store_chunk(&handle.key, source, packet_count) {
        tracing::debug!(%error, key = %handle.key, "could not persist turbo chunk spool");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export_key::{canonical_json, chunk_local_config, fingerprint_project};
    use crate::mp4::ExportCompression;
    use crate::mp4::Mp4ExportSettings;
    use cap_project::{ProjectConfiguration, XY};

    fn project(config: Value) -> ProjectConfiguration {
        serde_json::from_value(config).unwrap()
    }

    fn timeline(extra: Value) -> ProjectConfiguration {
        let mut timeline = serde_json::json!({
            "segments": [{ "recordingSegment": 0, "start": 0.0, "end": 60.0, "timescale": 1.0 }],
            "zoomSegments": [],
        });
        if let Some(map) = timeline.as_object_mut()
            && let Some(extra) = extra.as_object()
        {
            for (key, value) in extra {
                map.insert(key.clone(), value.clone());
            }
        }
        project(serde_json::json!({ "timeline": timeline }))
    }

    fn identity() -> ExportIdentity {
        ExportIdentity {
            app_version: "test".to_string(),
            pipeline_version: 1,
            os: "test",
            arch: "test",
            os_release: "test".to_string(),
            ffmpeg_version: "test".to_string(),
            ffmpeg_configuration: "test".to_string(),
            adapter_name: "test".to_string(),
            software_adapter: false,
        }
    }

    fn key(project: &ProjectConfiguration, start: u32, end: u32, preroll: u32) -> String {
        let config = chunk_local_config(project, 30, start, end, preroll).unwrap();
        compute_chunk_key(
            &identity(),
            &[3u8; 32],
            &config,
            "encoder-v1",
            start,
            end,
            preroll,
        )
    }

    #[test]
    fn caption_edit_only_invalidates_the_chunk_it_overlaps() {
        let base = timeline(serde_json::json!({
            "captionSegments": [{
                "id": "c1", "start": 50.0, "end": 52.0, "text": "before"
            }]
        }));
        let edited = timeline(serde_json::json!({
            "captionSegments": [{
                "id": "c1", "start": 50.0, "end": 52.0, "text": "after"
            }]
        }));
        let early_base = key(&base, 0, 450, 0);
        let early_edited = key(&edited, 0, 450, 0);
        assert_eq!(early_base, early_edited);
        let late_base = key(&base, 1350, 1800, 15);
        let late_edited = key(&edited, 1350, 1800, 15);
        assert_ne!(late_base, late_edited);
    }

    #[test]
    fn source_config_edits_change_chunk_keys_conservatively() {
        let base = timeline(serde_json::json!({}));
        let early = key(&base, 0, 450, 0);
        let late = key(&base, 1350, 1800, 15);

        let mut edited = base.clone();
        edited.background.padding = 42.0;
        assert_ne!(key(&edited, 0, 450, 0), early);
        assert_ne!(key(&edited, 1350, 1800, 15), late);

        let mut edited = base.clone();
        edited.audio.mute = true;
        assert_ne!(key(&edited, 0, 450, 0), early);

        let mut edited = base.clone();
        edited.cursor.size = 99;
        assert_ne!(key(&edited, 0, 450, 0), early);

        let mut edited = base.clone();
        let zoom: cap_project::ZoomSegment = serde_json::from_value(serde_json::json!({
            "start": 40.0, "end": 45.0, "amount": 2.0, "mode": "auto"
        }))
        .unwrap();
        edited.timeline.as_mut().unwrap().zoom_segments.push(zoom);
        assert_eq!(key(&edited, 0, 450, 0), early);
        assert_ne!(key(&edited, 1200, 1350, 15), late);

        let mut edited = base.clone();
        edited
            .timeline
            .as_mut()
            .unwrap()
            .audio_segments
            .push(cap_project::AudioTrackSegment {
                start: 50.0,
                end: 55.0,
                track: 0,
                path: "content/music.wav".to_string(),
                name: None,
                enabled: true,
                trim_start: 0.0,
                volume_db: 0.0,
                fade_in: 0.0,
                fade_out: 0.0,
                duration: None,
            });
        assert_eq!(key(&edited, 0, 450, 0), early);
        assert_ne!(key(&edited, 1350, 1800, 15), late);

        let mut edited = base.clone();
        edited
            .markers
            .push(cap_project::TimelineMarker::new(0, 1.0));
        assert_eq!(key(&edited, 0, 450, 0), early);

        let mut edited = base.clone();
        edited.hidden_text_segments.push(0);
        assert!(chunk_local_config(&edited, 30, 0, 450, 0).is_none());
    }

    #[test]
    fn encoder_settings_and_identity_change_chunk_keys() {
        let base = timeline(serde_json::json!({}));
        let config = chunk_local_config(&base, 30, 0, 300, 0).unwrap();
        let base_key = compute_chunk_key(&identity(), &[0u8; 32], &config, "enc", 0, 300, 0);
        assert_ne!(
            base_key,
            compute_chunk_key(&identity(), &[1u8; 32], &config, "enc", 0, 300, 0)
        );
        assert_ne!(
            base_key,
            compute_chunk_key(&identity(), &[0u8; 32], &config, "enc2", 0, 300, 0)
        );
        assert_ne!(
            base_key,
            compute_chunk_key(&identity(), &[0u8; 32], &config, "enc", 0, 301, 0)
        );
        assert_ne!(
            base_key,
            compute_chunk_key(&identity(), &[0u8; 32], &config, "enc", 0, 300, 15)
        );
        let mut other = identity();
        other.adapter_name = "another-gpu".to_string();
        assert_ne!(
            base_key,
            compute_chunk_key(&other, &[0u8; 32], &config, "enc", 0, 300, 0)
        );
        let mut other = identity();
        other.ffmpeg_version = "different".to_string();
        assert_ne!(
            base_key,
            compute_chunk_key(&other, &[0u8; 32], &config, "enc", 0, 300, 0)
        );
    }

    #[test]
    fn project_fingerprint_tracks_media_assets_and_excludes_cache_output() {
        let directory = tempfile::tempdir().unwrap();
        let project_dir = directory.path().join("recording.cap");
        std::fs::create_dir_all(project_dir.join("content")).unwrap();
        std::fs::create_dir_all(project_dir.join("derived/export-cache/v1")).unwrap();
        let display = project_dir.join("content/display.mp4");
        std::fs::write(&display, b"display bytes").unwrap();
        std::fs::write(project_dir.join("project-config.json"), b"{}").unwrap();
        let project = ProjectConfiguration::default();
        let output = project_dir.join("output/result.mp4");
        let first = fingerprint_project(&project_dir, &project, Some(&output)).unwrap();
        std::fs::write(
            project_dir.join("project-config.json"),
            b"{\"markers\":[{\"time\":1.0}]}",
        )
        .unwrap();
        assert_eq!(
            fingerprint_project(&project_dir, &project, Some(&output)).unwrap(),
            first
        );
        std::fs::write(
            project_dir.join("derived/export-cache/v1/temp.bin"),
            b"cache",
        )
        .unwrap();
        std::fs::create_dir_all(project_dir.join("screenshots")).unwrap();
        std::fs::write(project_dir.join("screenshots/display.jpg"), b"thumb").unwrap();
        std::fs::create_dir_all(project_dir.join("output")).unwrap();
        std::fs::write(&output, b"old export").unwrap();
        let second = fingerprint_project(&project_dir, &project, Some(&output)).unwrap();
        std::fs::write(&display, b"mutated display").unwrap();
        let third = fingerprint_project(&project_dir, &project, Some(&output)).unwrap();
        assert_eq!(first, second);
        assert_ne!(second, third);
    }

    #[test]
    fn local_config_serialization_is_stable_across_key_order() {
        let project = timeline(serde_json::json!({}));
        let left = canonical_json(&project).unwrap();
        let right = canonical_json(&project).unwrap();
        assert_eq!(left, right);
        let settings = Mp4ExportSettings {
            fps: 30,
            resolution_base: XY::new(1920, 1080),
            compression: ExportCompression::Maximum,
            custom_bpp: None,
            force_ffmpeg_decoder: false,
            optimize_filesize: false,
        };
        assert_eq!(
            canonical_json(&settings).unwrap(),
            canonical_json(&settings).unwrap()
        );
    }
}
