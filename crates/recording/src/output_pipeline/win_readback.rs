use super::win::reference_video_frame;
use crate::screen_capture::ScreenFrame;
use anyhow::{Context, anyhow};
use scap_direct3d::{OverlapQueue, Push};
use std::time::Duration;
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

struct PendingReadback {
    copy: scap_direct3d::StagingCopy,
    timestamp: Duration,
}

pub(super) struct SoftwareFrameReadback {
    pending: OverlapQueue<PendingReadback>,
    last: Option<ffmpeg::frame::Video>,
}

impl SoftwareFrameReadback {
    pub(super) fn new() -> Self {
        Self {
            pending: OverlapQueue::new(),
            last: None,
        }
    }

    pub(super) fn flush_for_pause(&mut self) -> ReadbackBatch {
        self.finish()
    }

    pub(super) fn is_pending(&self) -> bool {
        self.pending.is_pending()
    }

    pub(super) fn on_frame(&mut self, frame: ScreenFrame, timestamp: Duration) -> ReadbackBatch {
        let frame = match frame {
            ScreenFrame::Captured(frame) => frame,
            scaled => {
                let mut batch = self.finish();
                match scaled.as_ffmpeg() {
                    Ok(video) => {
                        self.remember(&video);
                        batch.frames.push(DeliveredFrame {
                            frame: video,
                            timestamp,
                            duplicated: false,
                        });
                    }
                    Err(error) => {
                        warn!("Failed to convert scaled frame: {error:?}");
                        batch.failed = Some((timestamp, error));
                    }
                }
                return batch;
            }
        };

        let copy = match frame.queue_staging_copy() {
            Ok(copy) => copy,
            Err(error) => {
                warn!("Failed to queue screen readback: {error:?}");
                let mut batch = self.finish();
                batch.failed = Some((timestamp, error));
                return batch;
            }
        };
        match self.pending.push(PendingReadback { copy, timestamp }) {
            Push::Primed => ReadbackBatch {
                frames: Vec::new(),
                failed: None,
            },
            Push::Ready(previous) => self.map_pending(previous),
        }
    }

    pub(super) fn on_repeat(&mut self, timestamp: Duration) -> ReadbackBatch {
        let mut batch = self.finish();
        if let Some(duplicated) = self.duplicate(timestamp) {
            batch.frames.push(duplicated);
        }
        batch
    }

    pub(super) fn finish(&mut self) -> ReadbackBatch {
        match self.pending.flush() {
            Some(previous) => self.map_pending(previous),
            None => ReadbackBatch {
                frames: Vec::new(),
                failed: None,
            },
        }
    }

    pub(super) fn duplicate(&mut self, timestamp: Duration) -> Option<DeliveredFrame> {
        let last = self.last.as_ref()?;
        Some(DeliveredFrame {
            frame: reference_video_frame(last),
            timestamp,
            duplicated: true,
        })
    }

    fn map_pending(&mut self, pending: PendingReadback) -> ReadbackBatch {
        match scap_ffmpeg::staging_copy_into_ffmpeg(pending.copy) {
            Ok(video) => {
                self.remember(&video);
                ReadbackBatch {
                    frames: vec![DeliveredFrame {
                        frame: video,
                        timestamp: pending.timestamp,
                        duplicated: false,
                    }],
                    failed: None,
                }
            }
            Err(error) => {
                warn!("Failed to map screen readback: {error:?}");
                ReadbackBatch {
                    frames: Vec::new(),
                    failed: Some((pending.timestamp, error)),
                }
            }
        }
    }

    fn remember(&mut self, frame: &ffmpeg::frame::Video) {
        self.last = Some(reference_video_frame(frame));
    }
}

pub(super) fn submit_batch(
    readback: &mut SoftwareFrameReadback,
    batch: ReadbackBatch,
    duplicate_on_failure: bool,
    submit: &mut dyn FnMut(DeliveredFrame) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    for delivered in batch.frames {
        submit(delivered)?;
    }
    let Some((timestamp, error)) = batch.failed else {
        return Ok(());
    };
    warn!("Failed to convert frame: {error:?}");
    if duplicate_on_failure {
        if let Some(delivered) = readback.duplicate(timestamp) {
            submit(delivered)?;
        }
        return Ok(());
    }
    Err(anyhow!(error)).context("frame readback")
}
