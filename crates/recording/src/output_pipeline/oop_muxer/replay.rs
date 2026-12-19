use super::{MuxerSubprocess, MuxerSubprocessConfig, MuxerSubprocessError};
use anyhow::{Context, Result, ensure};
use cap_enc_ffmpeg::{
    fragment_manifest::FragmentManifestTracker, fragmented_mp4::read_fragment_prefix,
    h264_packet::EncodedPacket,
};
use std::{collections::VecDeque, fs, path::Path};

const MAX_BYTES: usize = 128 * 1024 * 1024;
const MAX_PACKETS: usize = 4096;

#[derive(Default)]
pub(super) struct VideoReplay {
    packets: VecDeque<EncodedPacket>,
    bytes: usize,
    evicted: u64,
    started: bool,
    completed_segments: u64,
    packets_since_scan: usize,
}

impl VideoReplay {
    pub(super) fn for_config(config: &MuxerSubprocessConfig) -> Result<Option<Self>> {
        if config.video_init.is_none()
            || config.audio_init.is_some()
            || config.init_segment_name != FragmentManifestTracker::init_segment_name()
            || config.media_segment_pattern != FragmentManifestTracker::media_segment_pattern()
        {
            return Ok(None);
        }

        if config.output_directory.try_exists()? {
            for entry in fs::read_dir(&config.output_directory)? {
                let name = entry?.file_name();
                let name = name.to_string_lossy();
                ensure!(
                    name != config.init_segment_name
                        && !name.starts_with("segment_")
                        && !name.starts_with("respawn-"),
                    "recording directory already contains video media"
                );
            }
        }
        Ok(Some(Self::default()))
    }

    pub(super) fn remember(&mut self, packet: EncodedPacket, directory: &Path) {
        if !self.started && !packet.is_keyframe {
            return;
        }
        self.started = true;
        self.bytes += packet.data.capacity();
        self.packets.push_back(packet);
        self.packets_since_scan += 1;
        if self.packets_since_scan >= 16 || self.over_limit() {
            self.packets_since_scan = 0;
            if let Err(error) = self.checkpoint(directory) {
                tracing::debug!(%error, "Awaiting a complete muxer segment");
            }
        }
        while self.over_limit() {
            self.pop();
            self.evicted += 1;
        }
    }

    fn over_limit(&self) -> bool {
        self.bytes > MAX_BYTES || self.packets.len() > MAX_PACKETS
    }

    fn pop(&mut self) {
        if let Some(packet) = self.packets.pop_front() {
            self.bytes -= packet.data.capacity();
        }
    }

    fn commit(&mut self, samples: u64) -> Result<()> {
        ensure!(
            samples > 0 && samples <= self.evicted + self.packets.len() as u64,
            "muxer segment contains an unexpected number of samples"
        );
        let discarded = samples.min(self.evicted);
        self.evicted -= discarded;
        for _ in discarded..samples {
            self.pop();
        }
        self.completed_segments += 1;
        Ok(())
    }

    // A successful pipe write can still be waiting in the child's input queue.
    // Only a closed segment with a complete sample table retires those packets.
    fn checkpoint(&mut self, directory: &Path) -> Result<()> {
        loop {
            let index = self.completed_segments + 1;
            let path = directory.join(format!("segment_{index:03}.m4s"));
            if !path.try_exists()? {
                return Ok(());
            }
            let prefix = read_fragment_prefix(&directory.join("init.mp4"), &path)
                .with_context(|| format!("reading video segment {index}"))?;
            ensure!(
                prefix.length == fs::metadata(path)?.len(),
                "incomplete video segment {index}"
            );
            self.commit(prefix.samples)?;
        }
    }

    /// Segments the writer in `directory` has closed since it started.
    pub(super) fn committed_since_restart(&mut self, directory: &Path) -> u64 {
        if let Err(error) = self.checkpoint(directory) {
            tracing::debug!(%error, "Reading the replaced writer's segments");
        }
        self.completed_segments
    }

    pub(super) fn verify_finished(&mut self, directory: &Path) -> Result<()> {
        self.checkpoint(directory)?;
        ensure!(
            self.evicted == 0 && self.packets.is_empty(),
            "muxer exited with {} video packets missing from disk",
            self.evicted + self.packets.len() as u64
        );
        Ok(())
    }

    pub(super) fn prepare_restart(&mut self, directory: &Path, next: &Path) -> Result<()> {
        self.checkpoint(directory)?;
        ensure!(
            self.evicted == 0,
            "{} uncommitted packets exceeded the replay buffer",
            self.evicted
        );
        ensure!(
            self.packets.front().is_none_or(|packet| packet.is_keyframe),
            "no keyframe at the video replay boundary"
        );
        let pending = format!("segment_{:03}.m4s.tmp", self.completed_segments + 1);
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if let Some(segment) = name.strip_prefix("segment_") {
                if let Some(index) = segment.strip_suffix(".m4s") {
                    ensure!(
                        index.parse::<u64>()? <= self.completed_segments,
                        "gap in muxer segments"
                    );
                } else if segment.ends_with(".m4s.tmp") {
                    ensure!(name == pending, "unexpected unfinished video segment");
                }
            }
        }
        let interrupted = directory.join(pending);
        if interrupted.try_exists()? {
            // A later recovery must not also promote the partial copy we are replaying.
            fs::rename(interrupted, next.join("interrupted.m4s.partial"))?;
        }
        self.completed_segments = 0;
        self.packets_since_scan = 0;
        Ok(())
    }

    pub(super) fn replay(&self, child: &mut MuxerSubprocess) -> Result<(), MuxerSubprocessError> {
        for packet in &self.packets {
            child.write_encoded_video(packet)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(pts: i64, is_keyframe: bool) -> EncodedPacket {
        EncodedPacket {
            pts,
            dts: pts,
            duration: 1,
            is_keyframe,
            data: vec![7; 16],
        }
    }

    #[test]
    fn only_complete_keyframe_aligned_ranges_can_be_replayed() {
        let directory = tempfile::tempdir().unwrap();
        let next = tempfile::tempdir().unwrap();
        let mut replay = VideoReplay::default();
        replay.remember(packet(0, false), directory.path());
        replay.remember(packet(1, true), directory.path());
        replay.remember(packet(2, false), directory.path());
        replay.remember(packet(3, true), directory.path());
        assert_eq!(replay.packets.len(), 3);
        assert!(replay.verify_finished(directory.path()).is_err());
        assert!(replay.commit(4).is_err());
        assert_eq!(replay.bytes, 48);
        replay.commit(1).unwrap();
        assert!(
            replay
                .prepare_restart(directory.path(), next.path())
                .is_err()
        );
        replay.commit(1).unwrap();
        replay
            .prepare_restart(directory.path(), next.path())
            .unwrap();
        assert_eq!(replay.packets.front().unwrap().pts, 3);
        assert_eq!(replay.bytes, 16);
        replay.commit(1).unwrap();
        replay.verify_finished(directory.path()).unwrap();
        assert_eq!(replay.bytes, 0);
    }

    #[test]
    fn eviction_prevents_a_false_recovery_until_disk_catches_up() {
        let directory = tempfile::tempdir().unwrap();
        let next = tempfile::tempdir().unwrap();
        let mut replay = VideoReplay::default();
        for index in 0..=MAX_PACKETS {
            replay.remember(packet(index as i64, true), directory.path());
        }
        assert_eq!(replay.packets.len(), MAX_PACKETS);
        assert_eq!(replay.evicted, 1);
        assert!(
            replay
                .prepare_restart(directory.path(), next.path())
                .is_err()
        );
        replay.commit(2).unwrap();
        replay
            .prepare_restart(directory.path(), next.path())
            .unwrap();
        assert_eq!(replay.packets.front().unwrap().pts, 2);
        assert_eq!(replay.evicted, 0);
    }

    #[test]
    fn a_torn_or_missing_segment_does_not_release_packets_or_hide_the_tail() {
        let directory = tempfile::tempdir().unwrap();
        let next = tempfile::tempdir().unwrap();
        let mut replay = VideoReplay::default();
        replay.remember(packet(0, true), directory.path());
        let pending = directory.path().join("segment_001.m4s.tmp");
        fs::write(&pending, b"partial").unwrap();
        let media = directory.path().join("segment_001.m4s");
        fs::write(&media, b"torn").unwrap();
        assert!(
            replay
                .prepare_restart(directory.path(), next.path())
                .is_err()
        );
        fs::rename(&media, directory.path().join("segment_002.m4s")).unwrap();
        assert!(
            replay
                .prepare_restart(directory.path(), next.path())
                .is_err()
        );
        assert_eq!(replay.packets.len(), 1);
        assert_eq!(fs::read(pending).unwrap(), b"partial");
    }

    #[test]
    fn interrupted_segment_is_preserved_outside_the_recovery_scan() {
        let directory = tempfile::tempdir().unwrap();
        let next = tempfile::tempdir().unwrap();
        let mut replay = VideoReplay::default();
        replay.remember(packet(0, true), directory.path());
        let pending = directory.path().join("segment_001.m4s.tmp");
        fs::write(&pending, b"partial").unwrap();
        replay
            .prepare_restart(directory.path(), next.path())
            .unwrap();
        assert!(!pending.exists());
        assert_eq!(
            fs::read(next.path().join("interrupted.m4s.partial")).unwrap(),
            b"partial"
        );
        assert_eq!(replay.packets.len(), 1);
    }
}
