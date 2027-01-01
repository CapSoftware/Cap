use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    time::SystemTime,
};

use cap_project::{RecordingMeta, RecordingMetaInner};
use serde::Serialize;

use crate::{OutputFormat, write_json};

// The desktop app's bundle identifier (`identifier` in apps/desktop-gpui/tauri.conf.json). Dev
// builds of 0.6.0 and earlier used `so.cap.desktop.dev`, which the user can reach with `--dir`.
const DESKTOP_BUNDLE_IDENTIFIER: &str = "so.cap.desktop";

fn library_dirs(app_data: &Path) -> Vec<PathBuf> {
    let store = std::fs::read(app_data.join("store"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
    let settings = store
        .as_ref()
        .and_then(|store| store.get("general_settings"));
    let mut dirs = Vec::new();

    if let Some(path) = settings
        .and_then(|settings| settings.get("recordingsPath"))
        .and_then(serde_json::Value::as_str)
    {
        dirs.push(PathBuf::from(path));
    }
    dirs.push(app_data.join("recordings"));
    if let Some(paths) = settings
        .and_then(|settings| settings.get("previousRecordingsPaths"))
        .and_then(serde_json::Value::as_array)
    {
        dirs.extend(
            paths
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(PathBuf::from),
        );
    }

    let mut seen = HashSet::new();
    dirs.retain(|path| {
        path.is_absolute()
            && path.is_dir()
            && seen.insert(path.canonicalize().unwrap_or_else(|_| path.clone()))
    });
    dirs
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RecordingRow {
    path: PathBuf,
    name: String,
    recording_type: &'static str,
    output_path: PathBuf,
    output_exists: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    sharing_link: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    warning: Option<String>,
}

fn recording_type(meta: &RecordingMeta) -> &'static str {
    match meta.inner {
        RecordingMetaInner::Studio(_) => "studio",
        RecordingMetaInner::Instant(_) => "instant",
    }
}

fn load_recordings_parallel(
    candidates: Vec<(PathBuf, SystemTime)>,
) -> Vec<(PathBuf, SystemTime, RecordingMeta)> {
    if candidates.is_empty() {
        return Vec::new();
    }
    let threads = std::thread::available_parallelism()
        .map(|parallelism| parallelism.get())
        .unwrap_or(4)
        .min(candidates.len());
    if threads <= 1 {
        return candidates
            .into_iter()
            .filter_map(|(path, created)| {
                let meta = RecordingMeta::load_for_project(&path).ok()?;
                Some((path, created, meta))
            })
            .collect();
    }
    let load_chunk = |chunk: &[(PathBuf, SystemTime)]| {
        chunk
            .iter()
            .filter_map(|(path, created)| {
                let meta = RecordingMeta::load_for_project(path).ok()?;
                Some((path.clone(), *created, meta))
            })
            .collect::<Vec<_>>()
    };
    let chunk_size = candidates.len().div_ceil(threads);
    let mut chunks: Vec<Vec<(PathBuf, SystemTime, RecordingMeta)>> =
        vec![Vec::new(); candidates.len().div_ceil(chunk_size)];
    let mut failed: Vec<usize> = Vec::new();
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for (index, chunk) in candidates.chunks(chunk_size).enumerate() {
            let spawned = std::thread::Builder::new()
                .spawn_scoped(scope, || load_chunk(chunk));
            match spawned {
                Ok(handle) => handles.push((index, handle)),
                Err(_) => failed.push(index),
            }
        }
        for (index, handle) in handles {
            match handle.join() {
                Ok(loaded) => chunks[index] = loaded,
                Err(_) => failed.push(index),
            }
        }
    });
    for index in failed {
        let start = index * chunk_size;
        let end = (start + chunk_size).min(candidates.len());
        chunks[index] = load_chunk(&candidates[start..end]);
    }
    chunks.into_iter().flatten().collect()
}

fn collect_rows(
    dirs: &[PathBuf],
    fail_on_unreadable: bool,
    created_at: impl Fn(&Path, &std::fs::Metadata) -> std::io::Result<SystemTime>,
) -> Result<Vec<RecordingRow>, String> {
    let mut candidates: Vec<(PathBuf, SystemTime)> = Vec::new();
    for dir in dirs {
        if !dir.exists() {
            continue;
        }
        let contents = match std::fs::read_dir(dir) {
            Ok(contents) => contents,
            Err(_) if !fail_on_unreadable => continue,
            Err(error) => {
                return Err(format!(
                    "Failed to read recordings directory {}: {error}",
                    dir.display()
                ));
            }
        };
        for entry in contents.flatten() {
            let path = entry.path();
            let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if !file_name.ends_with(".cap") {
                continue;
            }
            let created = match entry.file_type() {
                Ok(file_type) if file_type.is_dir() => match entry.metadata() {
                    Ok(metadata) => created_at(&path, &metadata).unwrap_or(SystemTime::UNIX_EPOCH),
                    Err(_) => SystemTime::UNIX_EPOCH,
                },
                Ok(file_type) if file_type.is_symlink() => {
                    let Ok(metadata) = path.metadata() else {
                        continue;
                    };
                    if !metadata.is_dir() {
                        continue;
                    }
                    created_at(&path, &metadata).unwrap_or(SystemTime::UNIX_EPOCH)
                }
                Ok(_) => continue,
                Err(_) => {
                    let Ok(metadata) = path.metadata() else {
                        continue;
                    };
                    if !metadata.is_dir() {
                        continue;
                    }
                    created_at(&path, &metadata).unwrap_or(SystemTime::UNIX_EPOCH)
                }
            };
            candidates.push((path, created));
        }
    }
    let mut entries = load_recordings_parallel(candidates);

    entries.sort_by_key(|entry| std::cmp::Reverse(entry.1));

    Ok(entries
        .into_iter()
        .map(|(path, _, mut meta)| {
            let warning = crate::instant_integrity::redact_for_display(&path, &mut meta);
            let output_path = meta.output_path();
            RecordingRow {
                output_exists: output_path.exists(),
                recording_type: recording_type(&meta),
                name: meta.pretty_name,
                sharing_link: meta.sharing.map(|s| s.link),
                warning,
                output_path,
                path,
            }
        })
        .collect())
}

pub fn list(dir: Option<PathBuf>, format: OutputFormat) -> Result<(), String> {
    let dirs = if let Some(path) = dir.clone().or_else(cap_cli_install::recordings_override) {
        vec![path]
    } else {
        let app_data = dirs::data_dir()
            .ok_or_else(|| "Could not determine the OS application-data directory".to_string())?
            .join(DESKTOP_BUNDLE_IDENTIFIER);
        library_dirs(&app_data)
    };

    let rows = collect_rows(&dirs, dir.is_some(), |_, metadata| metadata.created())?;

    match format {
        OutputFormat::Json => write_json(&rows),
        OutputFormat::Text => {
            if rows.is_empty() {
                match dir {
                    Some(dir) => println!("No recordings found in {}", dir.display()),
                    None => println!("No recordings found in the desktop library"),
                }
                return Ok(());
            }
            for row in &rows {
                println!(
                    "{}  [{}]  {}",
                    row.name,
                    row.recording_type,
                    row.path.display()
                );
                if let Some(warning) = &row.warning {
                    println!("  warning: {warning}");
                }
                if let Some(link) = &row.sharing_link {
                    println!("  link: {link}");
                }
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_recording(path: &Path, name: &str) {
        std::fs::create_dir_all(path).unwrap();
        std::fs::write(
            path.join("recording-meta.json"),
            serde_json::to_vec(&serde_json::json!({
                "pretty_name": name, "fps": 30, "sample_rate": null
            }))
            .unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn discovers_current_default_and_previous_storage_once() {
        let root = tempfile::tempdir().unwrap();
        let app_data = root.path().join("desktop");
        let default = app_data.join("recordings");
        let current = root.path().join("current");
        let previous = root.path().join("previous");
        for dir in [&default, &current, &previous] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(
            app_data.join("store"),
            serde_json::to_vec(&serde_json::json!({
                "general_settings": {
                    "recordingsPath": current,
                    "previousRecordingsPaths": [previous, current, "relative", root.path().join("missing"), 42]
                }
            }))
            .unwrap(),
        )
        .unwrap();

        assert_eq!(library_dirs(&app_data), vec![current, default, previous]);
    }

    #[test]
    fn falls_back_to_default_storage_without_valid_settings() {
        let root = tempfile::tempdir().unwrap();
        let default = root.path().join("recordings");
        std::fs::create_dir(&default).unwrap();
        assert_eq!(library_dirs(root.path()), vec![default.clone()]);

        for store in [
            "invalid JSON",
            r#"{"general_settings":{"recordingsPath":false,"previousRecordingsPaths":"invalid"}}"#,
        ] {
            std::fs::write(root.path().join("store"), store).unwrap();
            assert_eq!(library_dirs(root.path()), vec![default.clone()]);
        }
    }

    #[cfg(unix)]
    #[test]
    fn deduplicates_storage_reached_through_symlinks() {
        let root = tempfile::tempdir().unwrap();
        let default = root.path().join("recordings");
        let alias = root.path().join("alias");
        std::fs::create_dir(&default).unwrap();
        std::os::unix::fs::symlink(&default, &alias).unwrap();
        std::fs::write(
            root.path().join("store"),
            serde_json::to_vec(&serde_json::json!({
                "general_settings": { "recordingsPath": alias }
            }))
            .unwrap(),
        )
        .unwrap();

        assert_eq!(library_dirs(root.path()), vec![alias]);
    }

    #[test]
    fn merges_recordings_from_multiple_libraries_newest_first() {
        let root = tempfile::tempdir().unwrap();
        let recordings = [
            (root.path().join("default/oldest.cap"), "Oldest", 10),
            (root.path().join("custom/older.cap"), "Older", 20),
            (root.path().join("default/newer.cap"), "Newer", 30),
            (root.path().join("custom/newest.cap"), "Newest", 40),
        ];
        for (path, name, _) in &recordings {
            write_recording(path, name);
        }

        let rows = collect_rows(
            &[root.path().join("default"), root.path().join("custom")],
            true,
            |path, _| {
                let (_, _, seconds) = recordings
                    .iter()
                    .find(|(recording_path, _, _)| recording_path == path)
                    .unwrap();
                Ok(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(*seconds))
            },
        )
        .unwrap();
        assert_eq!(
            rows.iter().map(|row| row.name.as_str()).collect::<Vec<_>>(),
            ["Newest", "Newer", "Older", "Oldest"]
        );
    }

    #[test]
    fn skips_unavailable_roots_only_when_discovering_the_library() {
        let root = tempfile::tempdir().unwrap();
        let available = root.path().join("available");
        let unavailable = root.path().join("unavailable");
        write_recording(&available.join("example.cap"), "Available");
        std::fs::write(&unavailable, "no longer a directory").unwrap();

        let rows = collect_rows(&[unavailable.clone(), available], false, |_, metadata| {
            metadata.created()
        })
        .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "Available");
        assert!(collect_rows(&[unavailable], true, |_, metadata| metadata.created()).is_err());
    }
}
