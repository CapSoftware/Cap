use serde_json::{Value, json};

fn metrics(source: &Value, keys: &[&str]) -> Value {
    let mut result = json!({});
    for &key in keys {
        let value = &source[key];
        if value.is_number() || value.is_boolean() {
            result[key] = value.clone();
        }
    }
    result
}

fn choice(result: &mut Value, source: &Value, key: &str, allowed: &[&str]) {
    if let Some(value) = source[key].as_str()
        && allowed.contains(&value)
    {
        result[key] = Value::from(value);
    }
}

fn sample(
    result: &mut Value,
    source: &Value,
    key: &str,
    limit: usize,
    project: fn(&Value) -> Value,
) {
    if let Some(rows) = source[key].as_array() {
        result[key] = Value::Array(rows.iter().take(limit).map(project).collect());
    }
}

fn sync_test(test: &Value) -> Value {
    let mut result = json!({});
    choice(&mut result, test, "mode", &["studio", "instant", "both"]);
    choice(
        &mut result,
        test,
        "verdict",
        &["pass", "warn", "fail", "inconclusive"],
    );
    for leg in ["recording", "microphone", "export", "instant"] {
        if test[leg].is_object() {
            result[leg] = metrics(
                &test[leg],
                &[
                    "paired_events",
                    "inlier_events",
                    "median_offset_ms",
                    "mad_ms",
                    "drift_ms_per_min",
                    "total_drift_ms",
                    "span_secs",
                    "min_offset_ms",
                    "max_offset_ms",
                ],
            );
        }
    }
    for key in ["studio_error", "instant_error"] {
        if test[key].is_string() {
            result[key] = Value::Bool(true);
        }
    }
    result["diagnostics"] = metrics(
        &test["diagnostics"],
        &["beep_snr", "audio_output_latency_ms", "emission_skew_ms"],
    );
    result["thresholds"] = metrics(
        &test["thresholds"],
        &[
            "pass_offset_ms",
            "pass_total_drift_ms",
            "warn_offset_ms",
            "warn_total_drift_ms",
            "max_raw_export_delta_ms",
        ],
    );
    result
}

fn system(info: &Value) -> Value {
    let mut result = metrics(
        info,
        &[
            "graphicsCaptureSupported",
            "d3D11VideoProcessorAvailable",
            "metalSupported",
        ],
    );
    for key in ["macosVersion", "windowsVersion"] {
        if info[key].is_object() {
            result[key] = metrics(
                &info[key],
                &[
                    "major",
                    "minor",
                    "patch",
                    "build",
                    "isAppleSilicon",
                    "meetsRequirements",
                ],
            );
        }
    }
    if info["renderingStatus"].is_object() {
        result["renderingStatus"] = metrics(
            &info["renderingStatus"],
            &[
                "isUsingSoftwareRendering",
                "isUsingBasicRenderDriver",
                "hardwareEncodingAvailable",
            ],
        );
    }
    if info["gpuInfo"].is_object() {
        let gpu = &info["gpuInfo"];
        result["gpuInfo"] = metrics(gpu, &["dedicatedVideoMemoryMb", "supportsHardwareEncoding"]);
        choice(
            &mut result["gpuInfo"],
            gpu,
            "vendor",
            &["NVIDIA", "AMD", "Intel", "Qualcomm", "ARM", "Microsoft"],
        );
    }
    if let Some(encoders) = info["availableEncoders"].as_array() {
        let known = [
            "h264_videotoolbox",
            "h264_nvenc",
            "h264_qsv",
            "h264_amf",
            "h264_mf",
            "h264_vaapi",
            "hevc_videotoolbox",
            "hevc_nvenc",
            "hevc_qsv",
            "hevc_amf",
            "hevc_mf",
            "hevc_vaapi",
            "libx264",
            "libx265",
        ];
        result["availableEncoders"] = known
            .into_iter()
            .filter(|name| encoders.iter().any(|encoder| encoder == name))
            .map(Value::from)
            .collect();
    }
    result
}

fn audio_device(device: &Value) -> Value {
    let mut result = metrics(
        device,
        &[
            "sampleRate",
            "channels",
            "isDefault",
            "isBluetooth",
            "isUsb",
            "isBuiltin",
        ],
    );
    choice(
        &mut result,
        device,
        "sampleFormat",
        &[
            "I8", "I16", "I24", "I32", "I64", "U8", "U16", "U24", "U32", "U64", "F32", "F64",
        ],
    );
    result
}

fn recording(entry: &Value) -> Value {
    let mut result = json!({});
    choice(&mut result, entry, "mode", &["studio", "instant"]);
    choice(
        &mut result,
        entry,
        "status",
        &["complete", "failed", "in_progress", "needs_remux"],
    );
    if entry["error"].is_string() {
        result["hasError"] = Value::Bool(true);
    }
    if let Some(segments) = entry["segments"].as_array() {
        result["segmentCount"] = Value::from(segments.len());
        if let Some(segment) = segments.first() {
            let mut first = metrics(segment, &["displayFps", "cameraFps"]);
            if let Some(display) = segment["displayStartTime"].as_f64() {
                for (start, offset) in [
                    ("cameraStartTime", "cameraOffsetMs"),
                    ("micStartTime", "micOffsetMs"),
                    ("systemAudioStartTime", "systemAudioOffsetMs"),
                ] {
                    if let Some(time) = segment[start].as_f64() {
                        first[offset] = Value::from(((time - display) * 1000.0).round());
                    }
                }
            }
            for key in ["micGapSummary", "systemAudioGapSummary"] {
                if segment[key].is_object() {
                    first[key] = metrics(
                        &segment[key],
                        &[
                            "total_overlap_trimmed_ms",
                            "startup_overlap_trimmed_ms",
                            "overlap_dropped_frames",
                            "startup_overlap_drops",
                        ],
                    );
                }
            }
            result["firstSegment"] = first;
        }
    }
    result
}

pub fn summarize(report: &Value) -> Value {
    let mut result = metrics(report, &["schemaVersion"]);
    let hardware = &report["hardware"];
    result["hardware"] = metrics(
        hardware,
        &["cpuCores", "totalMemoryMb", "availableMemoryMb"],
    );
    choice(
        &mut result["hardware"],
        hardware,
        "architecture",
        &["x86", "x86_64", "aarch64", "arm"],
    );
    result["system"] = system(&report["system"]);
    result["storage"] = metrics(&report["storage"], &["availableSpaceMb", "totalSpaceMb"]);
    let settings = &report["settings"];
    result["settings"] = metrics(
        settings,
        &[
            "maxFps",
            "instantModeMaxResolution",
            "customCursorCapture",
            "outOfProcessMuxer",
            "crashRecoveryRecording",
            "enableNativeCameraPreview",
            "editorPreviewSpeed",
            "captureKeyboardEvents",
        ],
    );
    choice(
        &mut result["settings"],
        settings,
        "studioRecordingQuality",
        &["compatibility", "balanced", "ultra"],
    );
    choice(
        &mut result["settings"],
        settings,
        "editorPreviewQuality",
        &["quarter", "half", "full"],
    );
    choice(
        &mut result["settings"],
        settings,
        "updateChannel",
        &["stable", "nightly"],
    );
    result["permissions"] = json!({});
    for key in ["screenRecording", "camera", "microphone", "accessibility"] {
        choice(
            &mut result["permissions"],
            &report["permissions"],
            key,
            &["granted", "denied", "not_requested", "not_needed"],
        );
    }
    sample(&mut result, report, "displays", 6, |display| {
        metrics(
            display,
            &["width", "height", "refreshRate", "scaleFactor", "isPrimary"],
        )
    });
    sample(&mut result, report, "cameras", 4, |camera| {
        let mut device = json!({});
        sample(&mut device, camera, "formats", 3, |format| {
            metrics(format, &["width", "height", "frameRate"])
        });
        device
    });
    sample(&mut result, report, "microphones", 6, audio_device);
    sample(&mut result, report, "audioOutputs", 6, audio_device);
    sample(&mut result, report, "recentRecordings", 5, recording);
    if report["syncTest"].is_object() {
        result["syncTest"] = sync_test(&report["syncTest"]);
    }
    if report["syncTestError"].is_string() {
        result["syncTestError"] = Value::Bool(true);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_measurements_without_free_text_identifiers_or_absolute_times() {
        let result = summarize(&json!({
            "reportId": "private", "generatedAt": "private",
            "hardware": {"cpuCores": 10, "cpuBrand": "private", "architecture": "aarch64"},
            "settings": {"instanceId": "private", "recordingsPath": "/Users/private", "serverUrl": "private", "maxFps": 60, "studioRecordingQuality": "balanced"},
            "permissions": {"camera": "denied", "microphone": "private"},
            "system": {"screenCaptureSupported": true, "availableEncoders": ["h264_nvenc", "private"], "gpuInfo": {"vendor": "NVIDIA", "description": "private"}},
            "displays": [{"id": "private", "name": "private", "refreshRate": 120}],
            "microphones": [{"name": "private", "sampleRate": 48000, "isBluetooth": true}],
            "cameras": [{"modelId": "private", "formats": [{"width": 1920, "pixelFormat": "private"}]}],
            "recentRecordings": [{"created": "private", "mode": "studio", "status": "failed", "error": "private",
                "segments": [{"displayStartTime": 1700000000.0, "micStartTime": 1700000000.025, "micDeviceId": "private",
                    "micGapSummary": {"overlap_dropped_frames": 2, "extra": "private"}}]}],
            "syncTest": {"mode": "both", "verdict": "fail", "summary": "private", "instant_error": "private",
                "recording": {"median_offset_ms": -130.5, "events": [[1, 2]], "extra": "private"},
                "diagnostics": {"project_path": "private", "beep_snr": 18.0}},
        }));
        let serialized = result.to_string();
        assert!(!serialized.contains("private"));
        assert!(!serialized.contains("1700000000"));
        assert_eq!(result["permissions"], json!({"camera": "denied"}));
        assert!(result["system"].get("screenCaptureSupported").is_none());
        assert_eq!(result["system"]["availableEncoders"], json!(["h264_nvenc"]));
        assert_eq!(
            result["settings"],
            json!({"maxFps": 60, "studioRecordingQuality": "balanced"})
        );
        assert_eq!(result["microphones"][0]["sampleRate"], 48000);
        assert_eq!(
            result["syncTest"]["recording"],
            json!({"median_offset_ms": -130.5})
        );
        assert_eq!(result["syncTest"]["instant_error"], true);
        let segment = &result["recentRecordings"][0]["firstSegment"];
        assert_eq!(segment["micOffsetMs"], 25.0);
        assert_eq!(segment["micGapSummary"]["overlap_dropped_frames"], 2);
    }

    #[test]
    fn rejects_nested_payloads_and_caps_device_lists_without_a_sync_result() {
        let result = summarize(&json!({
            "hardware": {"cpuCores": {"injected": "private"}, "architecture": ["private"]},
            "cameras": vec![json!({"formats": vec![json!({"width": "private"}); 100]}); 100],
            "syncTestError": "private",
        }));
        assert_eq!(result["hardware"], json!({}));
        assert_eq!(result["cameras"].as_array().unwrap().len(), 4);
        assert_eq!(result["cameras"][0]["formats"].as_array().unwrap().len(), 3);
        assert!(result.get("syncTest").is_none());
        assert_eq!(result["syncTestError"], true);
        assert!(!result.to_string().contains("private"));
    }
}
