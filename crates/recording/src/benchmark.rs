use std::{
    sync::{
        Arc, RwLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(Debug, Clone)]
pub struct FrameTiming {
    pub receive_time: Instant,
    pub conversion_start: Option<Instant>,
    pub conversion_end: Option<Instant>,
    pub encode_start: Option<Instant>,
    pub encode_end: Option<Instant>,
    pub sequence: u64,
}

impl FrameTiming {
    pub fn new(sequence: u64) -> Self {
        Self {
            receive_time: Instant::now(),
            conversion_start: None,
            conversion_end: None,
            encode_start: None,
            encode_end: None,
            sequence,
        }
    }

    pub fn conversion_duration(&self) -> Option<Duration> {
        match (self.conversion_start, self.conversion_end) {
            (Some(start), Some(end)) => Some(end.duration_since(start)),
            _ => None,
        }
    }

    pub fn encode_duration(&self) -> Option<Duration> {
        match (self.encode_start, self.encode_end) {
            (Some(start), Some(end)) => Some(end.duration_since(start)),
            _ => None,
        }
    }

    pub fn total_pipeline_latency(&self) -> Option<Duration> {
        self.encode_end
            .map(|end| end.duration_since(self.receive_time))
    }
}

pub const MAX_METRIC_SAMPLES: usize = 4096;

#[derive(Default, Debug, Clone)]
pub struct MetricTracker {
    pub samples: Vec<u64>,
    pub total_count: u64,
    pub sum_ns: u128,
    pub max_ns: u64,
}

impl MetricTracker {
    pub fn record(&mut self, value: u64) {
        self.total_count += 1;
        self.sum_ns += value as u128;
        if value > self.max_ns {
            self.max_ns = value;
        }
        if self.samples.len() >= MAX_METRIC_SAMPLES {
            let drop_count = self.samples.len() - MAX_METRIC_SAMPLES + 1;
            self.samples.drain(..drop_count);
        }
        self.samples.push(value);
    }

    pub fn avg(&self) -> Option<Duration> {
        if self.total_count == 0 {
            None
        } else {
            let avg_ns = (self.sum_ns / self.total_count as u128) as u64;
            Some(Duration::from_nanos(avg_ns))
        }
    }

    pub fn max(&self) -> Option<Duration> {
        if self.total_count == 0 {
            None
        } else {
            Some(Duration::from_nanos(self.max_ns))
        }
    }
}

#[derive(Default)]
pub struct PipelineMetrics {
    pub frames_received: AtomicU64,
    pub frames_converted: AtomicU64,
    pub frames_encoded: AtomicU64,
    pub frames_dropped_input: AtomicU64,
    pub frames_dropped_output: AtomicU64,
    pub frames_dropped_conversion: AtomicU64,
    conversion_tracker: RwLock<MetricTracker>,
    encode_tracker: RwLock<MetricTracker>,
    pipeline_latency_tracker: RwLock<MetricTracker>,
    pub start_time: RwLock<Option<Instant>>,
    pub end_time: RwLock<Option<Instant>>,
}

impl PipelineMetrics {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn start(&self) {
        *self.start_time.write().unwrap() = Some(Instant::now());
    }

    pub fn stop(&self) {
        *self.end_time.write().unwrap() = Some(Instant::now());
    }

    pub fn record_frame_received(&self) {
        self.frames_received.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_frame_converted(&self, duration: Duration) {
        self.frames_converted.fetch_add(1, Ordering::Relaxed);
        self.conversion_tracker
            .write()
            .unwrap()
            .record(duration.as_nanos() as u64);
    }

    pub fn record_frame_encoded(&self, encode_duration: Duration, pipeline_latency: Duration) {
        self.frames_encoded.fetch_add(1, Ordering::Relaxed);
        self.encode_tracker
            .write()
            .unwrap()
            .record(encode_duration.as_nanos() as u64);
        self.pipeline_latency_tracker
            .write()
            .unwrap()
            .record(pipeline_latency.as_nanos() as u64);
    }

    pub fn record_dropped_input(&self) {
        self.frames_dropped_input.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_dropped_output(&self) {
        self.frames_dropped_output.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_dropped_conversion(&self) {
        self.frames_dropped_conversion
            .fetch_add(1, Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> MetricsSnapshot {
        let conv = self.conversion_tracker.read().unwrap().clone();
        let enc = self.encode_tracker.read().unwrap().clone();
        let lat = self.pipeline_latency_tracker.read().unwrap().clone();

        let start = *self.start_time.read().unwrap();
        let end = *self.end_time.read().unwrap();
        let duration = match (start, end) {
            (Some(s), Some(e)) => Some(e.duration_since(s)),
            (Some(s), None) => Some(Instant::now().duration_since(s)),
            _ => None,
        };

        MetricsSnapshot {
            frames_received: self.frames_received.load(Ordering::Relaxed),
            frames_converted: self.frames_converted.load(Ordering::Relaxed),
            frames_encoded: self.frames_encoded.load(Ordering::Relaxed),
            frames_dropped_input: self.frames_dropped_input.load(Ordering::Relaxed),
            frames_dropped_output: self.frames_dropped_output.load(Ordering::Relaxed),
            frames_dropped_conversion: self.frames_dropped_conversion.load(Ordering::Relaxed),
            avg_conversion: conv.avg(),
            max_conversion: conv.max(),
            conversion_times_ns: conv.samples,
            avg_encode: enc.avg(),
            max_encode: enc.max(),
            encode_times_ns: enc.samples,
            avg_pipeline_latency: lat.avg(),
            max_pipeline_latency: lat.max(),
            pipeline_latencies_ns: lat.samples,
            duration,
        }
    }
}

#[derive(Debug, Clone)]
pub struct MetricsSnapshot {
    pub frames_received: u64,
    pub frames_converted: u64,
    pub frames_encoded: u64,
    pub frames_dropped_input: u64,
    pub frames_dropped_output: u64,
    pub frames_dropped_conversion: u64,
    pub avg_conversion: Option<Duration>,
    pub max_conversion: Option<Duration>,
    pub conversion_times_ns: Vec<u64>,
    pub avg_encode: Option<Duration>,
    pub max_encode: Option<Duration>,
    pub encode_times_ns: Vec<u64>,
    pub avg_pipeline_latency: Option<Duration>,
    pub max_pipeline_latency: Option<Duration>,
    pub pipeline_latencies_ns: Vec<u64>,
    pub duration: Option<Duration>,
}

impl MetricsSnapshot {
    pub fn total_frames_dropped(&self) -> u64 {
        self.frames_dropped_input + self.frames_dropped_output + self.frames_dropped_conversion
    }

    pub fn drop_rate(&self) -> f64 {
        if self.frames_received == 0 {
            0.0
        } else {
            self.total_frames_dropped() as f64 / self.frames_received as f64 * 100.0
        }
    }

    pub fn effective_fps(&self) -> f64 {
        match self.duration {
            Some(d) if d.as_secs_f64() > 0.0 => self.frames_encoded as f64 / d.as_secs_f64(),
            _ => 0.0,
        }
    }

    pub fn avg_conversion_time(&self) -> Option<Duration> {
        self.avg_conversion
    }

    pub fn avg_encode_time(&self) -> Option<Duration> {
        self.avg_encode
    }

    pub fn avg_pipeline_latency(&self) -> Option<Duration> {
        self.avg_pipeline_latency
    }

    pub fn percentile_encode_time(&self, p: f64) -> Option<Duration> {
        percentile_duration(&self.encode_times_ns, p)
    }

    pub fn percentile_conversion_time(&self, p: f64) -> Option<Duration> {
        percentile_duration(&self.conversion_times_ns, p)
    }

    pub fn percentile_pipeline_latency(&self, p: f64) -> Option<Duration> {
        percentile_duration(&self.pipeline_latencies_ns, p)
    }

    pub fn max_encode_time(&self) -> Option<Duration> {
        self.max_encode
    }

    pub fn max_conversion_time(&self) -> Option<Duration> {
        self.max_conversion
    }

    pub fn max_pipeline_latency(&self) -> Option<Duration> {
        self.max_pipeline_latency
    }

    pub fn print_report(&self) {
        println!("\n=== Pipeline Performance Report ===\n");

        if let Some(duration) = self.duration {
            println!("Recording Duration: {:.2}s", duration.as_secs_f64());
        }

        println!("\n--- Frame Statistics ---");
        println!("  Frames Received:    {}", self.frames_received);
        println!("  Frames Converted:   {}", self.frames_converted);
        println!("  Frames Encoded:     {}", self.frames_encoded);
        println!("  Effective FPS:      {:.1}", self.effective_fps());

        println!("\n--- Drop Statistics ---");
        println!("  Dropped (Input):      {}", self.frames_dropped_input);
        println!("  Dropped (Conversion): {}", self.frames_dropped_conversion);
        println!("  Dropped (Output):     {}", self.frames_dropped_output);
        println!("  Total Dropped:        {}", self.total_frames_dropped());
        println!("  Drop Rate:            {:.2}%", self.drop_rate());

        println!(
            "\n--- Conversion Timing (All-time avg/max; percentiles over recent window of {} samples) ---",
            self.conversion_times_ns.len()
        );
        if let Some(avg) = self.avg_conversion_time() {
            println!("  Average:  {avg:?}");
        }
        if let Some(p50) = self.percentile_conversion_time(50.0) {
            println!("  P50:      {p50:?}");
        }
        if let Some(p95) = self.percentile_conversion_time(95.0) {
            println!("  P95:      {p95:?}");
        }
        if let Some(p99) = self.percentile_conversion_time(99.0) {
            println!("  P99:      {p99:?}");
        }
        if let Some(max) = self.max_conversion_time() {
            println!("  Max:      {max:?}");
        }

        println!(
            "\n--- Encoding Timing (All-time avg/max; percentiles over recent window of {} samples) ---",
            self.encode_times_ns.len()
        );
        if let Some(avg) = self.avg_encode_time() {
            println!("  Average:  {avg:?}");
        }
        if let Some(p50) = self.percentile_encode_time(50.0) {
            println!("  P50:      {p50:?}");
        }
        if let Some(p95) = self.percentile_encode_time(95.0) {
            println!("  P95:      {p95:?}");
        }
        if let Some(p99) = self.percentile_encode_time(99.0) {
            println!("  P99:      {p99:?}");
        }
        if let Some(max) = self.max_encode_time() {
            println!("  Max:      {max:?}");
        }

        println!(
            "\n--- Total Pipeline Latency (All-time avg/max; percentiles over recent window of {} samples) ---",
            self.pipeline_latencies_ns.len()
        );
        if let Some(avg) = self.avg_pipeline_latency() {
            println!("  Average:  {avg:?}");
        }
        if let Some(p50) = self.percentile_pipeline_latency(50.0) {
            println!("  P50:      {p50:?}");
        }
        if let Some(p95) = self.percentile_pipeline_latency(95.0) {
            println!("  P95:      {p95:?}");
        }
        if let Some(p99) = self.percentile_pipeline_latency(99.0) {
            println!("  P99:      {p99:?}");
        }
        if let Some(max) = self.max_pipeline_latency() {
            println!("  Max:      {max:?}");
        }

        println!("\n--- Performance Assessment ---");
        let can_sustain_30fps = self.effective_fps() >= 29.5;
        let low_drop_rate = self.drop_rate() < 1.0;
        let acceptable_latency = self
            .percentile_pipeline_latency(95.0)
            .map(|l| l < Duration::from_millis(100))
            .unwrap_or(true);

        println!(
            "  Can sustain 30 FPS:   {}",
            if can_sustain_30fps {
                "YES ✓"
            } else {
                "NO ✗"
            }
        );
        println!(
            "  Low drop rate (<1%):  {}",
            if low_drop_rate { "YES ✓" } else { "NO ✗" }
        );
        println!(
            "  Acceptable latency:   {}",
            if acceptable_latency {
                "YES ✓"
            } else {
                "NO ✗"
            }
        );

        println!("\n=== End Report ===\n");
    }

    pub fn to_json(&self) -> String {
        serde_json::json!({
            "duration_secs": self.duration.map(|d| d.as_secs_f64()),
            "frames": {
                "received": self.frames_received,
                "converted": self.frames_converted,
                "encoded": self.frames_encoded,
                "dropped_input": self.frames_dropped_input,
                "dropped_conversion": self.frames_dropped_conversion,
                "dropped_output": self.frames_dropped_output,
                "total_dropped": self.total_frames_dropped(),
                "drop_rate_percent": self.drop_rate(),
                "effective_fps": self.effective_fps(),
            },
            "conversion_ms": {
                "avg": self.avg_conversion_time().map(|d| d.as_secs_f64() * 1000.0),
                "p50": self.percentile_conversion_time(50.0).map(|d| d.as_secs_f64() * 1000.0),
                "p95": self.percentile_conversion_time(95.0).map(|d| d.as_secs_f64() * 1000.0),
                "p99": self.percentile_conversion_time(99.0).map(|d| d.as_secs_f64() * 1000.0),
                "max": self.max_conversion_time().map(|d| d.as_secs_f64() * 1000.0),
                "recent_samples_window": self.conversion_times_ns.len(),
            },
            "encoding_ms": {
                "avg": self.avg_encode_time().map(|d| d.as_secs_f64() * 1000.0),
                "p50": self.percentile_encode_time(50.0).map(|d| d.as_secs_f64() * 1000.0),
                "p95": self.percentile_encode_time(95.0).map(|d| d.as_secs_f64() * 1000.0),
                "p99": self.percentile_encode_time(99.0).map(|d| d.as_secs_f64() * 1000.0),
                "max": self.max_encode_time().map(|d| d.as_secs_f64() * 1000.0),
                "recent_samples_window": self.encode_times_ns.len(),
            },
            "pipeline_latency_ms": {
                "avg": self.avg_pipeline_latency().map(|d| d.as_secs_f64() * 1000.0),
                "p50": self.percentile_pipeline_latency(50.0).map(|d| d.as_secs_f64() * 1000.0),
                "p95": self.percentile_pipeline_latency(95.0).map(|d| d.as_secs_f64() * 1000.0),
                "p99": self.percentile_pipeline_latency(99.0).map(|d| d.as_secs_f64() * 1000.0),
                "max": self.max_pipeline_latency().map(|d| d.as_secs_f64() * 1000.0),
                "recent_samples_window": self.pipeline_latencies_ns.len(),
            },
        })
        .to_string()
    }
}

fn percentile_duration(times_ns: &[u64], p: f64) -> Option<Duration> {
    if times_ns.is_empty() {
        return None;
    }
    let mut sorted: Vec<u64> = times_ns.to_vec();
    sorted.sort_unstable();
    let idx = ((p / 100.0) * (sorted.len() - 1) as f64).round() as usize;
    Some(Duration::from_nanos(sorted[idx]))
}

#[derive(Debug, Clone)]
pub struct BenchmarkConfig {
    pub duration_secs: u64,
    pub warmup_secs: u64,
    pub target_fps: u32,
    pub camera_resolution: Option<(u32, u32)>,
    pub output_json: bool,
}

impl Default for BenchmarkConfig {
    fn default() -> Self {
        Self {
            duration_secs: 10,
            warmup_secs: 2,
            target_fps: 30,
            camera_resolution: None,
            output_json: false,
        }
    }
}

pub struct EncoderInfo {
    pub name: String,
    pub is_hardware: bool,
    pub gpu_type: Option<String>,
}

impl EncoderInfo {
    pub fn detect() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self {
                name: "h264_videotoolbox".to_string(),
                is_hardware: true,
                gpu_type: Some(detect_macos_gpu()),
            }
        }

        #[cfg(target_os = "windows")]
        {
            let (name, gpu) = detect_windows_encoder();
            Self {
                name,
                is_hardware: true,
                gpu_type: gpu,
            }
        }

        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            Self {
                name: "libx264".to_string(),
                is_hardware: false,
                gpu_type: None,
            }
        }
    }

    pub fn print_info(&self) {
        println!("Encoder: {} (Hardware: {})", self.name, self.is_hardware);
        if let Some(gpu) = &self.gpu_type {
            println!("GPU: {gpu}");
        }
    }
}

#[cfg(target_os = "macos")]
fn detect_macos_gpu() -> String {
    "Apple Silicon / Intel UHD".to_string()
}

#[cfg(target_os = "windows")]
fn detect_windows_encoder() -> (String, Option<String>) {
    let encoders = ["h264_nvenc", "h264_qsv", "h264_amf", "h264_mf"];
    for name in encoders {
        if ffmpeg::codec::encoder::find_by_name(name).is_some() {
            let gpu = match name {
                "h264_nvenc" => Some("NVIDIA".to_string()),
                "h264_qsv" => Some("Intel QuickSync".to_string()),
                "h264_amf" => Some("AMD".to_string()),
                "h264_mf" => Some("Windows Media Foundation".to_string()),
                _ => None,
            };
            return (name.to_string(), gpu);
        }
    }
    ("libx264".to_string(), None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipeline_metrics_bounds_sample_buffers_for_long_recordings() {
        let metrics = PipelineMetrics::new();
        // Record an early spike at frame 5
        metrics.record_frame_converted(Duration::from_millis(500));
        metrics.record_frame_encoded(Duration::from_millis(600), Duration::from_millis(700));

        for i in 1..50_000u64 {
            metrics.record_frame_converted(Duration::from_micros(i % 1000));
            metrics.record_frame_encoded(
                Duration::from_micros((i + 1) % 1000),
                Duration::from_millis(5),
            );
        }

        let snap = metrics.snapshot();
        assert_eq!(snap.frames_converted, 50_000);
        assert_eq!(snap.frames_encoded, 50_000);
        assert_eq!(snap.conversion_times_ns.len(), MAX_METRIC_SAMPLES);
        assert_eq!(snap.encode_times_ns.len(), MAX_METRIC_SAMPLES);
        assert_eq!(snap.pipeline_latencies_ns.len(), MAX_METRIC_SAMPLES);

        // Verify that all-time max and average preserve the early stall
        assert_eq!(snap.max_conversion_time(), Some(Duration::from_millis(500)));
        assert_eq!(snap.max_encode_time(), Some(Duration::from_millis(600)));
        assert_eq!(snap.max_pipeline_latency(), Some(Duration::from_millis(700)));
        assert!(snap.avg_conversion_time().is_some());
    }

    #[test]
    fn benchmark_memory_delta_109() {
        use crate::memory_profiling::get_memory_usage;

        let base_rss = get_memory_usage().map(|s| s.resident_mb).unwrap_or(0.0);
        // Simulate 1,000,000 frame timing events (unbounded Vec vs bounded MetricTracker)
        let mut unbounded: Vec<u64> = Vec::new();
        for i in 0..1_000_000u64 {
            unbounded.push(i);
        }
        let unbounded_bytes = unbounded.capacity() * std::mem::size_of::<u64>();
        drop(unbounded);

        let metrics = PipelineMetrics::new();
        for i in 0..1_000_000u64 {
            metrics.record_frame_converted(Duration::from_micros(i % 1000));
            metrics.record_frame_encoded(Duration::from_micros(i % 1000), Duration::from_millis(5));
        }
        let snap = metrics.snapshot();
        let bounded_bytes = (snap.conversion_times_ns.capacity()
            + snap.encode_times_ns.capacity()
            + snap.pipeline_latencies_ns.capacity())
            * std::mem::size_of::<u64>();
        let after_rss = get_memory_usage().map(|s| s.resident_mb).unwrap_or(0.0);
        println!(
            "CAP109_MEM_BENCH: unbounded_vec_bytes={} ({:.2} MB) | bounded_3vecs_bytes={} ({:.2} KB) | rss_before_mb={:.2} | rss_after_mb={:.2}",
            unbounded_bytes,
            unbounded_bytes as f64 / (1024.0 * 1024.0),
            bounded_bytes,
            bounded_bytes as f64 / 1024.0,
            base_rss,
            after_rss
        );
        assert!(bounded_bytes < 256 * 1024);
    }
}
