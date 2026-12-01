use serde::{Serialize, Deserialize};
use std::time::{Duration, Instant};

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct HealthStatus {
    pub status: String,
    pub uptime_seconds: u64,
    pub version: String,
}

pub fn check_health() -> HealthStatus {
    HealthStatus {
        status: healthy.to_string(),
        uptime_seconds: 0,
        version: env!(CARGO_PKG_VERSION).to_string(),
    }
}

pub async fn measure_network_speed(target_url: &str) -> Result<f64, String> {
    let start = Instant::now();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|e| e.to_string())?;
    
    let resp = client.get(target_url).send().await.map_err(|e| e.to_string())?;
    let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
    let duration = start.elapsed();
    
    if duration.as_secs_f64() == 0.0 {
        return Ok(0.0);
    }
    
    let mb_sec = (bytes.len() as f64 / (1024.0 * 1024.0)) / duration.as_secs_f64();
    Ok(mb_sec)
}
