use std::{
    collections::VecDeque,
    io,
    sync::{
        Arc, Mutex, Weak,
        mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError, sync_channel},
    },
    thread,
    time::{Duration, Instant},
};

type Pending<T> = Mutex<VecDeque<Option<(T, Duration)>>>;

pub(super) struct ScreenSender<T> {
    pending: Weak<Pending<T>>,
    wake: SyncSender<()>,
    limit: usize,
}

pub(super) struct ScreenInput<T> {
    pending: Arc<Pending<T>>,
    wake: Receiver<()>,
}

pub(super) fn screen_queue<T>(limit: usize) -> (ScreenSender<T>, ScreenInput<T>) {
    let pending = Arc::new(Mutex::new(VecDeque::with_capacity(limit)));
    let (wake, receiver) = sync_channel(1);
    (
        ScreenSender {
            pending: Arc::downgrade(&pending),
            wake,
            limit,
        },
        ScreenInput {
            pending,
            wake: receiver,
        },
    )
}

impl<T> ScreenSender<T> {
    pub(super) fn send(&self, item: Option<(T, Duration)>) -> io::Result<bool> {
        let disconnected = || io::Error::other("Windows screen encoder channel disconnected");
        let displaced = {
            let pending = self.pending.upgrade().ok_or_else(disconnected)?;
            let mut queue = pending.lock().unwrap_or_else(|e| e.into_inner());
            // A resized window can outlive the WGC pool through independent scaled
            // copies. Preserve the latest update even if the screen then goes still.
            let displaced = if item.is_some() && queue.len() >= self.limit {
                queue
                    .iter()
                    .rposition(Option::is_some)
                    .and_then(|i| queue.remove(i))
            } else {
                None
            };
            queue.push_back(item);
            displaced
        };
        match self.wake.try_send(()) {
            Ok(()) | Err(TrySendError::Full(())) => Ok(displaced.is_some()),
            Err(TrySendError::Disconnected(())) => Err(disconnected()),
        }
    }
}

impl<T> ScreenInput<T> {
    fn recv(&self) -> Result<Option<(T, Duration)>, RecvTimeoutError> {
        self.recv_timeout(Some(Duration::from_millis(50)))
    }

    pub(super) fn recv_timeout(
        &self,
        timeout: Option<Duration>,
    ) -> Result<Option<(T, Duration)>, RecvTimeoutError> {
        let deadline = timeout.map(|d| Instant::now() + d);
        loop {
            if let Some(item) = self
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pop_front()
            {
                return Ok(item);
            }
            match deadline {
                None => self
                    .wake
                    .recv()
                    .map_err(|_| RecvTimeoutError::Disconnected)?,
                Some(deadline) => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    self.wake.recv_timeout(remaining)?;
                }
            }
        }
    }
}

pub(super) fn queue_capacity(width: u32, height: u32, requested: usize) -> usize {
    const MAX_BYTES: u64 = 128 * 1024 * 1024;
    let stride = u64::from(width).next_multiple_of(32) * 4;
    let bytes = stride
        .saturating_mul(u64::from(height).next_multiple_of(32))
        .saturating_add(1024);
    requested.min(32).min((MAX_BYTES / bytes) as usize)
}

pub(super) fn raw_screen_frame_queue_capacity(width: u32, height: u32, requested: usize) -> usize {
    const MAX_BYTES: u64 = 128 * 1024 * 1024;
    if requested == 0 {
        return 0;
    }
    let stride = u64::from(width).next_multiple_of(32) * 4;
    let surface_bytes = stride.saturating_mul(u64::from(height).next_multiple_of(32));
    // ScaledScreenFrame retains both a CPU BGRA buffer and a D3D texture.
    let bytes = surface_bytes.saturating_mul(2).saturating_add(1024);
    let by_bytes = (MAX_BYTES / bytes).max(1) as usize;
    requested.min(32).min(by_bytes)
}

pub(super) fn convert_before_encoding<Raw, Picture: Send, R: Send>(
    input: ScreenInput<Raw>,
    capacity: usize,
    mut convert: impl FnMut(Raw) -> Picture,
    encode: impl FnOnce(Receiver<Option<((), Duration)>>, Receiver<Picture>) -> R + Send,
) -> io::Result<R> {
    thread::scope(|scope| {
        // An extra timestamp reserves the next slot before GPU readback starts.
        // The pixel queue still applies backpressure after the WGC surface is free.
        let (notify, timestamps) = sync_channel(capacity + 1);
        let (tx, pictures) = sync_channel(capacity);
        let worker = thread::Builder::new()
            .name("win-m4s-segment-encoder".to_owned())
            .spawn_scoped(scope, move || encode(timestamps, pictures))?;

        while !worker.is_finished() {
            match input.recv() {
                Ok(Some((frame, timestamp))) => {
                    if notify.send(Some(((), timestamp))).is_err()
                        || tx.send(convert(frame)).is_err()
                    {
                        break;
                    }
                }
                Ok(None) => {
                    if notify.send(None).is_err() {
                        break;
                    }
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        drop(input);
        drop(notify);
        drop(tx);
        worker
            .join()
            .map_err(|_| io::Error::other("Windows screen encoder thread panicked"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Surface(usize, Arc<AtomicUsize>);

    impl Drop for Surface {
        fn drop(&mut self) {
            self.1.fetch_add(1, Ordering::Release);
        }
    }

    #[test]
    fn queue_budgets_source_pixels_and_honours_smaller_limits() {
        assert_eq!(queue_capacity(1920, 1080, 240), 16);
        assert_eq!(queue_capacity(3840, 2160, 240), 4);
        assert_eq!(queue_capacity(7680, 4320, 240), 1);
        assert_eq!(queue_capacity(800, 600, 240), 32);
        assert_eq!(queue_capacity(1920, 1080, 2), 2);
        assert_eq!(queue_capacity(1920, 1080, 0), 0);
        assert_eq!(queue_capacity(u32::MAX, u32::MAX, 240), 0);
    }

    #[test]
    fn raw_screen_frame_queue_accounts_for_scaled_frames_and_small_overrides() {
        assert_eq!(raw_screen_frame_queue_capacity(1920, 1080, 240), 8);
        assert_eq!(raw_screen_frame_queue_capacity(3840, 2160, 240), 2);
        assert_eq!(raw_screen_frame_queue_capacity(7680, 4320, 240), 1);
        assert_eq!(raw_screen_frame_queue_capacity(800, 600, 240), 32);
        assert_eq!(raw_screen_frame_queue_capacity(1920, 1080, 1), 1);
        assert_eq!(raw_screen_frame_queue_capacity(1920, 1080, 0), 0);
    }

    #[test]
    fn screen_input_recv_timeout_preserves_latest_update_and_times_out() {
        let (tx, rx) = screen_queue(2);
        assert_eq!(
            rx.recv_timeout(Some(Duration::from_millis(5))),
            Err(RecvTimeoutError::Timeout)
        );
        assert!(!tx.send(Some((1u32, Duration::from_millis(1)))).unwrap());
        assert!(!tx.send(Some((2u32, Duration::from_millis(2)))).unwrap());
        assert!(tx.send(Some((3u32, Duration::from_millis(3)))).unwrap());
        assert_eq!(
            rx.recv_timeout(None),
            Ok(Some((1, Duration::from_millis(1))))
        );
        assert_eq!(
            rx.recv_timeout(None),
            Ok(Some((3, Duration::from_millis(3))))
        );
        drop(tx);
        assert_eq!(rx.recv_timeout(None), Err(RecvTimeoutError::Disconnected));
    }

    #[test]
    fn stalled_encoder_releases_surfaces_before_backpressure_and_drains_in_order() {
        let (raw, rx) = screen_queue(20);
        let dropped = Arc::new(AtomicUsize::new(0));
        let capacity = queue_capacity(1920, 1080, 240);
        for n in 0..19 {
            assert!(
                !raw.send(Some((
                    Surface(n, dropped.clone()),
                    Duration::from_millis(n as u64 * 67)
                )))
                .unwrap()
            );
        }
        raw.send(None).unwrap();
        drop(raw);
        let (tx, progress) = sync_channel(20);
        let observed = dropped.clone();
        convert_before_encoding(
            rx,
            capacity,
            |frame| {
                let n = frame.0;
                drop(frame);
                tx.send(n).unwrap();
                n
            },
            move |timestamps, pixels| {
                for n in 0..=capacity {
                    assert_eq!(progress.recv_timeout(Duration::from_secs(2)).unwrap(), n);
                }
                assert_eq!(observed.load(Ordering::Acquire), capacity + 1);
                assert!(progress.try_recv().is_err());
                for n in 0..19 {
                    assert_eq!(
                        timestamps.recv().unwrap(),
                        Some(((), Duration::from_millis(n as u64 * 67)))
                    );
                    assert_eq!(pixels.recv().unwrap(), n);
                }
                assert!(timestamps.recv().unwrap().is_none());
            },
        )
        .unwrap();
        assert_eq!(dropped.load(Ordering::Acquire), 19);
    }

    #[test]
    fn full_pixel_queue_reserves_the_next_timestamp_before_conversion() {
        let (tx, rx) = screen_queue(4);
        for n in 0..2 {
            tx.send(Some((n, Duration::from_millis(n * 17)))).unwrap();
        }
        drop(tx);
        let (start, wait) = sync_channel(1);
        let (go, proceed) = sync_channel(1);
        let limit = Duration::from_secs(2);
        convert_before_encoding(
            rx,
            1,
            |n| {
                if n == 1 {
                    start.send(()).unwrap();
                    proceed.recv_timeout(limit).unwrap();
                }
                n
            },
            move |timestamps, pixels| {
                wait.recv_timeout(limit).unwrap();
                assert_eq!(timestamps.recv().unwrap(), Some(((), Duration::ZERO)));
                assert_eq!(pixels.recv().unwrap(), 0);
                assert_eq!(
                    timestamps.try_recv().unwrap(),
                    Some(((), Duration::from_millis(17)))
                );
                assert!(pixels.try_recv().is_err());
                go.send(()).unwrap();
                assert_eq!(pixels.recv().unwrap(), 1);
            },
        )
        .unwrap();
    }

    #[test]
    fn full_input_preserves_final_motion_and_drains_without_a_blocking_stop() {
        let (tx, rx) = screen_queue(4);
        for n in 0..8 {
            assert_eq!(
                tx.send(Some((n, Duration::from_millis(n)))).unwrap(),
                n >= 4
            );
        }
        assert!(!tx.send(None).unwrap());
        drop(tx);
        let drained =
            convert_before_encoding(rx, 0, std::convert::identity, |timestamps, pixels| {
                timestamps
                    .into_iter()
                    .map(|item| item.map(|((), ts)| (pixels.recv().unwrap(), ts.as_millis())))
                    .collect::<Vec<_>>()
            })
            .unwrap();
        assert_eq!(
            drained,
            [Some((0, 0)), Some((1, 1)), Some((2, 2)), Some((7, 7)), None]
        );
    }

    #[test]
    fn failed_worker_releases_all_queued_surfaces_while_sender_is_live() {
        for pool in [2, 4] {
            let (tx, rx) = screen_queue(pool);
            let released = Arc::new(AtomicUsize::new(0));
            for n in 0..pool {
                assert!(
                    !tx.send(Some((Surface(n, released.clone()), Duration::ZERO)))
                        .unwrap()
                );
            }
            assert_eq!(released.load(Ordering::Acquire), 0);
            drop(rx);
            assert_eq!(released.load(Ordering::Acquire), pool);
            assert!(
                tx.send(Some((Surface(pool, released.clone()), Duration::ZERO)))
                    .is_err()
            );
            assert_eq!(released.load(Ordering::Acquire), pool + 1);
        }
    }

    #[test]
    fn worker_failure_disconnects_an_idle_input() {
        let (tx, rx) = screen_queue::<u8>(1);
        let result = convert_before_encoding(rx, 0, std::convert::identity, |_, _| {
            Err::<(), _>("encoder failed")
        })
        .unwrap();
        assert_eq!(result, Err("encoder failed"));
        assert!(tx.send(None).is_err());
    }
}
