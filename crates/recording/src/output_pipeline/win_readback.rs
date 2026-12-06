use super::win::reference_video_frame;
use crate::screen_capture::ScreenFrame;
use anyhow::{Context, anyhow};
use scap_direct3d::{EmissionClock, OverlapQueue, Push, QueueCopy, accept_real_frame};
use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tracing::warn;

pub(super) struct DeliveredFrame {
    pub frame: ffmpeg::frame::Video,
    pub timestamp: Duration,
    pub duplicated: bool,
}

pub(super) struct ReadbackBatch {
    pub frames: Vec<DeliveredFrame>,
    pub failed: Option<(Duration, windows::core::Error)>,
}

impl ReadbackBatch {
    fn empty() -> Self {
        Self {
            frames: Vec::new(),
            failed: None,
        }
    }
}

struct PendingReadback {
    copy: scap_direct3d::StagingCopy,
    timestamp: Duration,
}

pub(super) struct SoftwareFrameReadback {
    pending: OverlapQueue<PendingReadback>,
    last: Option<ffmpeg::frame::Video>,
    overlap: bool,
    duplicate_on_failure: bool,
    clock: EmissionClock,
    discarded: Arc<AtomicU64>,
}

impl SoftwareFrameReadback {
    pub(super) fn new(overlap: bool, duplicate_on_failure: bool) -> Self {
        Self {
            pending: OverlapQueue::new(),
            last: None,
            overlap,
            duplicate_on_failure,
            clock: EmissionClock::new(),
            discarded: Arc::new(AtomicU64::new(0)),
        }
    }

    pub(super) fn discarded_counter(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.discarded)
    }

    fn count_discard(&self) -> u64 {
        self.discarded.fetch_add(1, Ordering::Relaxed) + 1
    }

    pub(super) fn flush_for_pause(&mut self) -> ReadbackBatch {
        self.finish()
    }

    pub(super) fn is_pending(&self) -> bool {
        self.pending.is_pending()
    }

    pub(super) fn discard_pending(&mut self) -> Option<Duration> {
        let pending = self.pending.flush()?;
        self.count_discard();
        let timestamp = pending.timestamp;
        drop(pending);
        Some(timestamp)
    }

    pub(super) fn discarded_total(&self) -> u64 {
        self.discarded.load(Ordering::Relaxed)
    }

    pub(super) fn on_frame(&mut self, frame: ScreenFrame, timestamp: Duration) -> ReadbackBatch {
        match frame {
            ScreenFrame::Captured(frame) if self.overlap && frame.allows_overlapped_readback() => {
                self.defer_captured(frame, timestamp)
            }
            other => self.convert_now(other, timestamp),
        }
    }

    pub(super) fn on_repeat(&mut self, timestamp: Duration) -> ReadbackBatch {
        let mut batch = self.finish();
        if batch.failed.is_none() {
            self.push_duplicate(&mut batch, timestamp);
        }
        batch
    }

    pub(super) fn finish(&mut self) -> ReadbackBatch {
        let mut batch = ReadbackBatch::empty();
        if let Some(previous) = self.pending.flush() {
            self.deliver(&mut batch, previous);
        }
        batch
    }

    pub(super) fn duplicate(&mut self, timestamp: Duration) -> Option<DeliveredFrame> {
        let last = self.last.as_ref()?;
        Some(DeliveredFrame {
            frame: reference_video_frame(last),
            timestamp,
            duplicated: true,
        })
    }

    fn defer_captured(
        &mut self,
        frame: scap_direct3d::Frame,
        timestamp: Duration,
    ) -> ReadbackBatch {
        let copy = match frame.queue_staging_copy() {
            Ok(QueueCopy::Deferred(copy)) => copy,
            Ok(QueueCopy::Unsupported(frame)) => {
                return self.convert_now(ScreenFrame::Captured(frame), timestamp);
            }
            Err(error) => {
                let mut batch = self.finish();
                self.fail(&mut batch, timestamp, error);
                return batch;
            }
        };
        match self.pending.push(PendingReadback { copy, timestamp }) {
            Push::Primed => ReadbackBatch::empty(),
            Push::Ready(previous) => {
                let mut batch = ReadbackBatch::empty();
                self.deliver(&mut batch, previous);
                batch
            }
        }
    }

    fn convert_now(&mut self, frame: ScreenFrame, timestamp: Duration) -> ReadbackBatch {
        let mut batch = self.finish();
        if batch.failed.is_some() {
            return batch;
        }
        match frame.as_ffmpeg() {
            Ok(video) => self.push_ok(&mut batch, video, timestamp),
            Err(error) => self.fail(&mut batch, timestamp, error),
        }
        batch
    }

    fn deliver(&mut self, batch: &mut ReadbackBatch, pending: PendingReadback) {
        match scap_ffmpeg::staging_copy_into_ffmpeg(pending.copy) {
            Ok(video) => self.push_ok(batch, video, pending.timestamp),
            Err(error) => self.fail(batch, pending.timestamp, error),
        }
    }

    fn push_ok(
        &mut self,
        batch: &mut ReadbackBatch,
        video: ffmpeg::frame::Video,
        timestamp: Duration,
    ) {
        let emit = accept_real_frame(
            &mut self.clock,
            &mut self.last,
            timestamp,
            reference_video_frame(&video),
            batch.failed.is_some(),
        );
        if !emit {
            if batch.failed.is_none() {
                warn!(
                    ?timestamp,
                    "dropping frame to keep readback timestamps monotonic"
                );
            }
            return;
        }
        batch.frames.push(DeliveredFrame {
            frame: video,
            timestamp,
            duplicated: false,
        });
    }

    fn push_duplicate(&mut self, batch: &mut ReadbackBatch, timestamp: Duration) {
        if batch.failed.is_some() {
            return;
        }
        let Some(delivered) = self.duplicate(timestamp) else {
            return;
        };
        if self.clock.observe(timestamp) {
            batch.frames.push(delivered);
        } else {
            warn!(
                ?timestamp,
                "dropping repeated frame to keep readback timestamps monotonic"
            );
        }
    }

    fn fail(
        &mut self,
        batch: &mut ReadbackBatch,
        timestamp: Duration,
        error: windows::core::Error,
    ) {
        warn!("Failed to convert frame: {error:?}");
        if batch.failed.is_some() || !self.clock.is_after(timestamp) {
            return;
        }
        if self.duplicate_on_failure {
            self.push_duplicate(batch, timestamp);
            return;
        }
        batch.failed = Some((timestamp, error));
    }
}

pub(super) fn submit_batch(
    readback: &mut SoftwareFrameReadback,
    batch: ReadbackBatch,
    submit: &mut dyn FnMut(DeliveredFrame) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let mut frames = batch.frames.into_iter();
    let submit_result = loop {
        let Some(delivered) = frames.next() else {
            break Ok(());
        };
        let timestamp = delivered.timestamp;
        if let Err(error) = submit(delivered) {
            let discarded = readback.count_discard();
            warn!(
                ?timestamp,
                discarded, "discarded frame that failed to encode"
            );
            break Err(error);
        }
    };
    if let Some((timestamp, _)) = &batch.failed {
        let discarded = readback.count_discard();
        warn!(
            ?timestamp,
            discarded, "discarded frame that failed readback"
        );
    }
    let result = match (submit_result, batch.failed) {
        (Err(error), _) => Err(error),
        (Ok(()), Some((_, error))) => Err(anyhow!(error)).context("frame readback"),
        (Ok(()), None) => Ok(()),
    };
    if result.is_err() {
        for dropped in frames {
            let discarded = readback.count_discard();
            warn!(
                timestamp = ?dropped.timestamp,
                discarded,
                "discarded frame dropped after an earlier encode error"
            );
        }
        if let Some(timestamp) = readback.discard_pending() {
            warn!(
                ?timestamp,
                discarded = readback.discarded.load(Ordering::Relaxed),
                "discarded overlapped frame after encoder error"
            );
        }
    }
    result
}

pub(super) fn release_while_paused(
    readback: &mut SoftwareFrameReadback,
    paused: bool,
    submit: &mut dyn FnMut(DeliveredFrame) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    if !paused {
        return Ok(());
    }
    let batch = readback.flush_for_pause();
    submit_batch(readback, batch, submit)
}
