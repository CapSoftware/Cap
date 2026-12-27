use crate::{ConversionConfig, ConvertError, FrameConverter, VideoFramePool, create_converter};
use ffmpeg::frame;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use tracing::{debug, info, warn};

pub struct ConvertedFrame {
    pub frame: frame::Video,
    pub sequence: u64,
    pub submit_time: Instant,
    pub conversion_duration: Duration,
}

pub struct InputFrame {
    pub frame: frame::Video,
    pub sequence: u64,
    pub submit_time: Instant,
}

pub fn estimate_frame_bytes(format: ffmpeg::format::Pixel, width: u32, height: u32) -> usize {
    use ffmpeg::format::Pixel;

    let pixels = (width as usize).saturating_mul(height as usize);
    let bytes = match format {
        Pixel::NV12 | Pixel::NV21 | Pixel::YUV420P | Pixel::YUVJ420P => {
            pixels.saturating_mul(3) / 2
        }
        Pixel::UYVY422
        | Pixel::YUYV422
        | Pixel::YUV422P
        | Pixel::YUVJ422P
        | Pixel::NV16
        | Pixel::P010LE
        | Pixel::P010BE => pixels.saturating_mul(2),
        Pixel::RGB24 | Pixel::BGR24 => pixels.saturating_mul(3),
        _ => pixels.saturating_mul(4),
    };
    bytes.max(1)
}

pub struct ConverterPoolConfig {
    pub worker_count: usize,
    pub input_capacity: usize,
    pub output_capacity: usize,
    pub drop_strategy: DropStrategy,
    pub frame_pool_capacity: usize,
}

impl ConverterPoolConfig {
    pub fn budgeted(
        conversion: &ConversionConfig,
        worker_count: usize,
        requested_input: usize,
        requested_output: usize,
        max_queue_bytes: usize,
    ) -> Self {
        let input_bytes = estimate_frame_bytes(
            conversion.input_format,
            conversion.input_width,
            conversion.input_height,
        );
        let output_bytes = estimate_frame_bytes(
            conversion.output_format,
            conversion.output_width,
            conversion.output_height,
        );

        let half_budget = max_queue_bytes / 2;
        let max_input = (half_budget / input_bytes).max(2);
        let max_output = (half_budget / output_bytes).max(2);

        let input_capacity = requested_input.clamp(1, max_input);
        let output_capacity = requested_output.clamp(1, max_output);
        let frame_pool_capacity = output_capacity
            .saturating_add(worker_count)
            .saturating_add(2)
            .min(32);

        Self {
            worker_count: worker_count.max(1),
            input_capacity,
            output_capacity,
            drop_strategy: DropStrategy::DropOldest,
            frame_pool_capacity,
        }
    }
}

impl Default for ConverterPoolConfig {
    fn default() -> Self {
        Self {
            worker_count: 2,
            input_capacity: 8,
            output_capacity: 8,
            drop_strategy: DropStrategy::DropOldest,
            frame_pool_capacity: 16,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum DropStrategy {
    DropOldest,
    DropNewest,
}

pub struct ConverterPoolStats {
    pub frames_received: u64,
    pub frames_converted: u64,
    pub frames_dropped: u64,
    pub current_queue_depth: usize,
}

pub struct AsyncConverterPool {
    input_tx: Option<flume::Sender<InputFrame>>,
    input_rx: flume::Receiver<InputFrame>,
    output_rx: flume::Receiver<ConvertedFrame>,
    workers: Vec<JoinHandle<()>>,
    shutdown: Arc<AtomicBool>,
    stats: Arc<PoolStats>,
    drop_strategy: DropStrategy,
    frame_pool: Option<Arc<VideoFramePool>>,
}

struct PoolStats {
    frames_received: AtomicU64,
    frames_converted: AtomicU64,
    frames_dropped: AtomicU64,
}

impl Default for PoolStats {
    fn default() -> Self {
        Self {
            frames_received: AtomicU64::new(0),
            frames_converted: AtomicU64::new(0),
            frames_dropped: AtomicU64::new(0),
        }
    }
}

impl AsyncConverterPool {
    pub fn new(converter: Arc<dyn FrameConverter>, config: ConverterPoolConfig) -> Self {
        let converter_name = converter.name().to_string();
        Self::new_with_factory(
            move |_| Ok(Arc::clone(&converter)),
            &converter_name,
            config,
            None,
        )
        .expect("Factory using pre-created converter should not fail")
    }

    pub fn from_config(
        conversion_config: ConversionConfig,
        pool_config: ConverterPoolConfig,
    ) -> Result<Self, ConvertError> {
        let first_converter = create_converter(conversion_config.clone())?;
        let converter_name = first_converter.name().to_string();

        let frame_pool = if pool_config.frame_pool_capacity > 0 {
            Some(VideoFramePool::new(
                pool_config.frame_pool_capacity,
                conversion_config.output_format,
                conversion_config.output_width,
                conversion_config.output_height,
            ))
        } else {
            None
        };

        Self::new_with_factory(
            move |worker_id| {
                if worker_id == 0 {
                    Ok(Arc::clone(&first_converter))
                } else {
                    create_converter(conversion_config.clone())
                }
            },
            &converter_name,
            pool_config,
            frame_pool,
        )
    }

    fn new_with_factory<F>(
        factory: F,
        converter_name: &str,
        config: ConverterPoolConfig,
        frame_pool: Option<Arc<VideoFramePool>>,
    ) -> Result<Self, ConvertError>
    where
        F: Fn(usize) -> Result<Arc<dyn FrameConverter>, ConvertError> + Send + Sync + 'static,
    {
        let (input_tx, input_rx) = flume::bounded(config.input_capacity);
        let (output_tx, output_rx) = flume::bounded(config.output_capacity);
        let shutdown = Arc::new(AtomicBool::new(false));
        let stats = Arc::new(PoolStats::default());

        let mut workers = Vec::with_capacity(config.worker_count);
        let factory = Arc::new(factory);

        for worker_id in 0..config.worker_count {
            let factory = Arc::clone(&factory);
            let input_rx = input_rx.clone();
            let output_tx = output_tx.clone();
            let output_rx = output_rx.clone();
            let shutdown = Arc::clone(&shutdown);
            let stats = Arc::clone(&stats);
            let drop_strategy = config.drop_strategy;
            let frame_pool = frame_pool.clone();

            let handle = thread::Builder::new()
                .name(format!("converter-worker-{worker_id}"))
                .spawn(move || {
                    let converter = match factory(worker_id) {
                        Ok(c) => c,
                        Err(e) => {
                            warn!("Worker {} failed to create converter: {}", worker_id, e);
                            return;
                        }
                    };
                    worker_loop(WorkerContext {
                        worker_id,
                        converter,
                        input_rx,
                        output_tx,
                        output_rx,
                        shutdown,
                        stats,
                        drop_strategy,
                        frame_pool,
                    });
                })
                .expect("Failed to spawn converter worker thread");

            workers.push(handle);
        }

        info!(
            "AsyncConverterPool started with {} workers using {} converter{}",
            config.worker_count,
            converter_name,
            if frame_pool.is_some() {
                " with frame pooling"
            } else {
                ""
            }
        );

        Ok(Self {
            input_tx: Some(input_tx),
            input_rx,
            output_rx,
            workers,
            shutdown,
            stats,
            drop_strategy: config.drop_strategy,
            frame_pool,
        })
    }

    pub fn submit(&self, frame: frame::Video, sequence: u64) -> Result<(), ConvertError> {
        let Some(input_tx) = &self.input_tx else {
            return Err(ConvertError::PoolShutdown);
        };

        self.stats.frames_received.fetch_add(1, Ordering::Relaxed);
        let submit_time = Instant::now();

        let mut pending = InputFrame {
            frame,
            sequence,
            submit_time,
        };
        let mut drops = 0u64;
        let mut sent = false;

        for _ in 0..4 {
            match input_tx.try_send(pending) {
                Ok(()) => {
                    sent = true;
                    break;
                }
                Err(flume::TrySendError::Full(input)) => match self.drop_strategy {
                    DropStrategy::DropOldest => {
                        if self.input_rx.try_recv().is_ok() {
                            drops += 1;
                        }
                        pending = input;
                    }
                    DropStrategy::DropNewest => {
                        drops += 1;
                        break;
                    }
                },
                Err(flume::TrySendError::Disconnected(_)) => {
                    return Err(ConvertError::PoolShutdown);
                }
            }
        }

        if !sent && matches!(self.drop_strategy, DropStrategy::DropOldest) {
            drops += 1;
        }

        if drops > 0 {
            let prev = self
                .stats
                .frames_dropped
                .fetch_add(drops, Ordering::Relaxed);
            let now = prev + drops;
            if prev / 30 < now / 30 {
                warn!("Converter pool input full, dropped {} frames so far", now);
            }
        }

        Ok(())
    }

    pub fn try_recv(&self) -> Option<ConvertedFrame> {
        self.output_rx.try_recv().ok()
    }

    pub fn recv(&self) -> Result<ConvertedFrame, ConvertError> {
        self.output_rx
            .recv()
            .map_err(|_| ConvertError::PoolShutdown)
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Option<ConvertedFrame> {
        self.output_rx.recv_timeout(timeout).ok()
    }

    pub fn output_receiver(&self) -> flume::Receiver<ConvertedFrame> {
        self.output_rx.clone()
    }

    pub fn stats(&self) -> ConverterPoolStats {
        ConverterPoolStats {
            frames_received: self.stats.frames_received.load(Ordering::Relaxed),
            frames_converted: self.stats.frames_converted.load(Ordering::Relaxed),
            frames_dropped: self.stats.frames_dropped.load(Ordering::Relaxed),
            current_queue_depth: self.input_tx.as_ref().map(|tx| tx.len()).unwrap_or(0),
        }
    }

    pub fn return_frame(&self, frame: frame::Video) {
        if let Some(pool) = &self.frame_pool {
            pool.put(frame);
        }
    }

    pub fn frame_pool(&self) -> Option<&Arc<VideoFramePool>> {
        self.frame_pool.as_ref()
    }

    pub fn drain_with_timeout(
        &mut self,
        mut frame_handler: impl FnMut(ConvertedFrame),
        timeout: Duration,
    ) -> usize {
        self.input_tx.take();

        let deadline = std::time::Instant::now() + timeout;
        let mut drained = 0;

        while std::time::Instant::now() < deadline {
            match self.output_rx.recv_timeout(Duration::from_millis(50)) {
                Ok(frame) => {
                    frame_handler(frame);
                    drained += 1;
                }
                Err(flume::RecvTimeoutError::Timeout) => {
                    let stats = self.stats();
                    let pending = stats
                        .frames_received
                        .saturating_sub(stats.frames_converted + stats.frames_dropped);
                    if pending == 0 {
                        break;
                    }
                }
                Err(flume::RecvTimeoutError::Disconnected) => break,
            }
        }

        self.shutdown.store(true, Ordering::SeqCst);
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }

        while let Ok(frame) = self.output_rx.try_recv() {
            frame_handler(frame);
            drained += 1;
        }

        let stats = self.stats();
        info!(
            "Converter pool drained: {} frames collected, {} received, {} converted, {} dropped",
            drained, stats.frames_received, stats.frames_converted, stats.frames_dropped
        );

        drained
    }

    fn do_shutdown(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        self.input_tx.take();

        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }

        let stats = self.stats();
        info!(
            "Converter pool shutdown: {} received, {} converted, {} dropped",
            stats.frames_received, stats.frames_converted, stats.frames_dropped
        );
    }
}

struct WorkerContext {
    worker_id: usize,
    converter: Arc<dyn FrameConverter>,
    input_rx: flume::Receiver<InputFrame>,
    output_tx: flume::Sender<ConvertedFrame>,
    output_rx: flume::Receiver<ConvertedFrame>,
    shutdown: Arc<AtomicBool>,
    stats: Arc<PoolStats>,
    drop_strategy: DropStrategy,
    frame_pool: Option<Arc<VideoFramePool>>,
}

fn worker_loop(ctx: WorkerContext) {
    debug!(
        "Converter worker {} started{}",
        ctx.worker_id,
        if ctx.frame_pool.is_some() {
            " with frame pooling"
        } else {
            ""
        }
    );
    let mut local_converted = 0u64;
    let mut local_errors = 0u64;

    while !ctx.shutdown.load(Ordering::Relaxed) {
        match ctx.input_rx.recv_timeout(Duration::from_millis(100)) {
            Ok(input) => {
                let sequence = input.sequence;
                let submit_time = input.submit_time;
                let convert_start = Instant::now();

                let result = if let Some(ref pool) = ctx.frame_pool {
                    let mut output = pool.get();
                    match ctx.converter.convert_into(input.frame, &mut output) {
                        Ok(()) => Ok(output),
                        Err(e) => {
                            pool.put(output);
                            Err(e)
                        }
                    }
                } else {
                    ctx.converter.convert(input.frame)
                };

                match result {
                    Ok(converted) => {
                        let conversion_duration = convert_start.elapsed();
                        local_converted += 1;
                        ctx.stats.frames_converted.fetch_add(1, Ordering::Relaxed);

                        let mut pending = Some(ConvertedFrame {
                            frame: converted,
                            sequence,
                            submit_time,
                            conversion_duration,
                        });
                        let mut drops = 0u64;
                        let mut disconnected = false;

                        for _ in 0..4 {
                            let Some(frame_to_send) = pending.take() else {
                                break;
                            };
                            match ctx.output_tx.try_send(frame_to_send) {
                                Ok(()) => break,
                                Err(flume::TrySendError::Full(unsent)) => match ctx.drop_strategy {
                                    DropStrategy::DropOldest => {
                                        if let Ok(oldest) = ctx.output_rx.try_recv() {
                                            if let Some(ref pool) = ctx.frame_pool {
                                                pool.put(oldest.frame);
                                            }
                                            drops += 1;
                                        }
                                        pending = Some(unsent);
                                    }
                                    DropStrategy::DropNewest => {
                                        if let Some(ref pool) = ctx.frame_pool {
                                            pool.put(unsent.frame);
                                        }
                                        drops += 1;
                                        break;
                                    }
                                },
                                Err(flume::TrySendError::Disconnected(unsent)) => {
                                    if let Some(ref pool) = ctx.frame_pool {
                                        pool.put(unsent.frame);
                                    }
                                    disconnected = true;
                                    break;
                                }
                            }
                        }

                        if let Some(unsent) = pending {
                            if let Some(ref pool) = ctx.frame_pool {
                                pool.put(unsent.frame);
                            }
                            drops += 1;
                        }

                        if drops > 0 {
                            ctx.stats.frames_dropped.fetch_add(drops, Ordering::Relaxed);
                        }

                        if disconnected {
                            break;
                        }
                    }
                    Err(e) => {
                        local_errors += 1;
                        if local_errors % 10 == 1 {
                            warn!(
                                "Worker {}: conversion error (#{} total): {}",
                                ctx.worker_id, local_errors, e
                            );
                        }
                    }
                }
            }
            Err(flume::RecvTimeoutError::Timeout) => {
                continue;
            }
            Err(flume::RecvTimeoutError::Disconnected) => {
                break;
            }
        }
    }

    debug!(
        "Converter worker {} finished: {} converted, {} errors",
        ctx.worker_id, local_converted, local_errors
    );
}

impl Drop for AsyncConverterPool {
    fn drop(&mut self) {
        self.do_shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SwscaleConverter;
    use ffmpeg::format::Pixel;

    #[test]
    fn budgeted_config_caps_memory_for_1080p_and_4k() {
        let budget = 128 * 1024 * 1024;
        let hd = ConversionConfig::new(Pixel::BGRA, 1920, 1080, Pixel::NV12, 1920, 1080);
        let hd_cfg = ConverterPoolConfig::budgeted(&hd, 4, 120, 90, budget);
        let hd_bytes = hd_cfg.input_capacity * estimate_frame_bytes(Pixel::BGRA, 1920, 1080)
            + hd_cfg.output_capacity * estimate_frame_bytes(Pixel::NV12, 1920, 1080);
        assert!(
            hd_bytes <= budget,
            "1080p queue bytes {hd_bytes} exceeded budget {budget}"
        );
        assert!(hd_cfg.input_capacity >= 2 && hd_cfg.output_capacity >= 2);

        let uhd = ConversionConfig::new(Pixel::BGRA, 3840, 2160, Pixel::NV12, 3840, 2160);
        let uhd_cfg = ConverterPoolConfig::budgeted(&uhd, 4, 120, 90, budget);
        let uhd_bytes = uhd_cfg.input_capacity * estimate_frame_bytes(Pixel::BGRA, 3840, 2160)
            + uhd_cfg.output_capacity * estimate_frame_bytes(Pixel::NV12, 3840, 2160);
        assert!(
            uhd_bytes <= budget + estimate_frame_bytes(Pixel::BGRA, 3840, 2160),
            "4K queue bytes {uhd_bytes} grew unbounded"
        );
        assert_eq!(uhd_cfg.input_capacity, 2);
        assert_eq!(uhd_cfg.output_capacity, 5);
    }

    #[test]
    fn drop_oldest_evicts_stale_frames_and_recycles_pool_buffers() {
        let config = ConversionConfig::new(Pixel::BGRA, 64, 48, Pixel::NV12, 64, 48);
        let converter = Arc::new(SwscaleConverter::new(config.clone()).unwrap());
        let frame_pool = VideoFramePool::new(4, Pixel::NV12, 64, 48);

        let pool = AsyncConverterPool::new_with_factory(
            move |_| Ok(Arc::clone(&converter) as Arc<dyn FrameConverter>),
            "swscale-test",
            ConverterPoolConfig {
                worker_count: 1,
                input_capacity: 2,
                output_capacity: 2,
                drop_strategy: DropStrategy::DropOldest,
                frame_pool_capacity: 4,
            },
            Some(Arc::clone(&frame_pool)),
        )
        .unwrap();

        for seq in 0..12u64 {
            let mut f = frame::Video::new(Pixel::BGRA, 64, 48);
            f.set_pts(Some(seq as i64));
            pool.submit(f, seq).unwrap();
        }

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut received = Vec::new();
        while Instant::now() < deadline {
            let stats = pool.stats();
            if stats.current_queue_depth == 0
                && stats.frames_converted + stats.frames_dropped >= 12
                && stats.frames_converted > 0
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }

        while let Some(converted) = pool.try_recv() {
            received.push(converted.sequence);
            pool.return_frame(converted.frame);
        }

        assert!(
            !received.is_empty(),
            "expected converted frames in output queue"
        );
        assert!(
            received.contains(&11),
            "expected DropOldest to preserve latest frame (11), got {received:?}"
        );
        assert!(
            pool.stats().frames_dropped > 0,
            "expected overflow drops to be counted"
        );

        let mut follow_up = frame::Video::new(Pixel::BGRA, 64, 48);
        follow_up.set_pts(Some(12));
        pool.submit(follow_up, 12).unwrap();
        let reused = pool
            .recv_timeout(Duration::from_secs(2))
            .expect("expected converted follow-up frame");
        assert_eq!(reused.sequence, 12);
        pool.return_frame(reused.frame);

        let pool_stats = frame_pool.stats();
        assert!(
            pool_stats.reuses > 0,
            "expected pool buffer reuse during overflow/return, stats={pool_stats:?}"
        );
        assert!(
            pool_stats.allocations <= 4,
            "expected bounded pool allocations, stats={pool_stats:?}"
        );
    }
}
