use std::{
    sync::{Arc, Mutex, PoisonError, mpsc},
    thread,
};

use crate::{
    BlurSessionHandle, blur_disabled, notify_blur_session,
    segmentation::{self, INFERENCE_THREAD_STACK_SIZE},
};

/// What the segmentation model made of one camera picture, before any of the
/// smoothing that depends on the pictures around it.
#[derive(Default)]
pub struct SegmentedPicture {
    pub(crate) rgba: Vec<u8>,
    pub(crate) mask: Vec<f32>,
}

type FillPicture = Box<dyn FnOnce(&mut Vec<u8>) + Send>;

struct Job {
    fill: FillPicture,
    done: mpsc::Sender<SegmentedPicture>,
}

/// Runs the segmentation model on several pictures at once. The model keeps
/// nothing between pictures, so the order they finish in does not matter.
pub struct MaskPreparer {
    running: Mutex<Option<Running>>,
}

struct Running {
    jobs: mpsc::Sender<Job>,
    workers: Vec<thread::JoinHandle<()>>,
    blur_session: BlurSessionHandle,
}

impl Running {
    fn stop(self) {
        drop(self.jobs);
        for worker in self.workers {
            let _ = worker.join();
        }
        // Only once the workers' sessions are gone.
        drop(self.blur_session);
    }
}

impl MaskPreparer {
    pub fn new(workers: usize) -> anyhow::Result<Self> {
        if blur_disabled() {
            anyhow::bail!("camera background blur disabled by crash recovery");
        }
        notify_blur_session(true);
        let blur_session = BlurSessionHandle;
        let (jobs, queue) = mpsc::channel::<Job>();
        let queue = Arc::new(Mutex::new(queue));
        let workers = (0..workers)
            .map(|_| {
                let queue = queue.clone();
                thread::Builder::new()
                    .name("cap-mask-ahead".into())
                    .stack_size(INFERENCE_THREAD_STACK_SIZE)
                    .spawn(move || run(&queue))
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            running: Mutex::new(Some(Running {
                jobs,
                workers,
                blur_session,
            })),
        })
    }

    /// `fill` writes the picture as 256x256 RGBA and runs on a worker. The
    /// receiver disconnects if the mask could not be made.
    pub fn prepare(
        &self,
        fill: impl FnOnce(&mut Vec<u8>) + Send + 'static,
    ) -> mpsc::Receiver<SegmentedPicture> {
        let (done, mask) = mpsc::channel();
        if let Some(running) = &*self.running.lock().unwrap_or_else(PoisonError::into_inner) {
            let _ = running.jobs.send(Job {
                fill: Box::new(fill),
                done,
            });
        }
        mask
    }

    /// Blocks until the workers have finished.
    pub fn stop(&self) {
        if let Some(running) = self.take_running() {
            running.stop();
        }
    }

    fn take_running(&self) -> Option<Running> {
        self.running
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }
}

impl Drop for MaskPreparer {
    fn drop(&mut self) {
        // Reached without `stop` when an export is dropped, which can happen
        // on an async thread.
        if let Some(running) = self.take_running() {
            let _ = thread::Builder::new()
                .name("cap-mask-stop".into())
                .spawn(move || running.stop());
        }
    }
}

fn run(queue: &Mutex<mpsc::Receiver<Job>>) {
    let mut session = match segmentation::create_session(Some(1)) {
        Ok(session) => session,
        Err(error) => {
            tracing::warn!("Camera masks will not be prepared ahead: {error:#}");
            return;
        }
    };
    let mut input = segmentation::model_input();
    loop {
        let Ok(Ok(job)) = queue.lock().map(|queue| queue.recv()) else {
            return;
        };
        let mut rgba = Vec::new();
        (job.fill)(&mut rgba);
        let mut mask = Vec::new();
        match segmentation::infer(&mut session, &mut input, &rgba, &mut mask) {
            Ok(()) => {
                let _ = job.done.send(SegmentedPicture { rgba, mask });
            }
            Err(error) => tracing::warn!("Preparing a camera mask failed: {error:#}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stopping_waits_for_the_workers_and_dropping_does_not() {
        let preparer = || {
            let (jobs, queue) = mpsc::channel::<Job>();
            let (release, held) = mpsc::channel::<()>();
            let (finished, done) = mpsc::channel();
            let worker = thread::spawn(move || {
                while queue.recv().is_ok() {}
                let _ = held.recv();
                let _ = finished.send(());
            });
            let preparer = MaskPreparer {
                running: Mutex::new(Some(Running {
                    jobs,
                    workers: vec![worker],
                    blur_session: BlurSessionHandle,
                })),
            };
            (preparer, release, done)
        };

        let (dropped, release, done) = preparer();
        drop(dropped);
        assert!(done.try_recv().is_err());
        release.send(()).unwrap();
        done.recv().unwrap();

        let (stopped, release, done) = preparer();
        release.send(()).unwrap();
        stopped.stop();
        done.try_recv().unwrap();
        assert!(stopped.prepare(|_| {}).recv().is_err());
    }

    #[test]
    #[ignore = "requires ONNX Runtime"]
    fn masks_made_side_by_side_match_the_renderers_own() {
        let pictures: Vec<Vec<u8>> = (0..6u32)
            .map(|seed| {
                (0..256 * 256 * 4u32)
                    .map(|index| (index / 4 % 256 * (seed + 1) / 3 + index / 1024) as u8)
                    .collect()
            })
            .collect();
        let preparer = MaskPreparer::new(3).unwrap();
        let prepared: Vec<_> = pictures
            .iter()
            .cloned()
            .map(|picture| preparer.prepare(move |rgba| *rgba = picture))
            .collect();
        let mut model = segmentation::SegmentationModel::new().unwrap();
        for (picture, prepared) in pictures.iter().zip(prepared) {
            let prepared = prepared.recv().unwrap();
            assert!(prepared.rgba == *picture);
            assert!(prepared.mask == model.run_inference(picture).unwrap());
        }
    }
}
