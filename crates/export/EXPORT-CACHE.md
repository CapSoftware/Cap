# Persistent Export Cache

## Layout

Each project caches its own exports under the recording bundle:

```
<project>/derived/export-cache/v1/
  exports/<key>.mp4       final published MP4 artifact
  exports/<key>.json      stamp: format_version, kind, key, size, blake3, created_unix_ms
  chunks/<key>.packets    turbo chunk packet spool (frames relative to chunk start)
  chunks/<key>.json       stamp: same fields plus packet_count
  locks/<kind>-<key>.lock single-flight lock (pid + stale detection)
```

`CAP_EXPORT_CACHE_DIR` overrides the cache root (useful for tests or moving the cache off a small project volume); the project path is part of the key so a shared cache root cannot collide across projects. `CAP_EXPORT_CACHE_MAX_BYTES` overrides the LRU size cap (default 4 GiB). Because the default lives inside the `.cap` directory, deleting a recording removes its cache with it.

## Exact export cache (standard and turbo)

- `export_key::export_key` computes a blake3 hex key over:
  - a schema version and the pipeline tag (`standard-v1:audio=<bool>`, or turbo with the exact plan: chunk frame ranges, threads, total frames, audio flag);
  - app/crate version, cache pipeline version, OS/arch/uname release, FFmpeg version + build configuration, and the WGPU adapter name + software-adapter flag (encoder/GPU/OS identity);
  - canonical JSON of the normalized `ProjectConfiguration` with `markers` removed, `screenEnhancement` (skipped by serde) and `hiddenTextSegments` (skipped by serde) added explicitly;
  - canonical JSON of `Mp4ExportSettings` and relevant recording/studio metadata;
  - a project source digest: every file under the project directory sorted by path, with relative path, size, mtime ns, inode/device, and content hash (full blake3 for files <= 1 MiB, first+last 64 KiB plus size for larger media), plus fingerprints of external assets referenced by the config (background wallpaper/image, style overrides, image/audio timeline segments, camera picture). Symlinks hash their target path and resolved target.
  - Excluded from the source digest because they are not export inputs: `derived/`, `screenshots/`, `output/`, `project-config.json` (its content is already hashed canonically from memory, so marker and editor edits that do not change the export do not invalidate), and the explicit output path (and its `.mp4` form). Any unreadable/missing input or serialization failure returns `None`, which is a cache miss.
- Lookup verifies the stamp schema/kind/key, artifact size, and full blake3 hash. A mismatch deletes the entry and re-exports; partial or corrupt artifacts are never served.
- A hit stages a fresh `TemporaryExportOutput` in the destination directory, replaces its bytes via APFS `clonefile` (macOS) / `FICLONE` (Linux) with `std::fs::copy` fallback (Windows and non-reflink filesystems), and publishes through the existing `publish` atomic rename/`PreviousExport` semantics. Hardlinks are never used, so editing the published file cannot mutate the cache.
- Misses are serialized per key with an in-process async mutex plus a cross-process lock file. The artifact is committed to the cache only after the output has been published, atomically (temp + rename, then stamp). A failed or cancelled export leaves no cache entry.
- Hits call the progress callback once with the final frame index so callers can still cancel, then publish.

## Turbo chunk spool cache

- Turbo chunks are planned as content-anchored units (`mp4/chunk_plan.rs`) rather than equal splits of the output: boundaries fall whenever the timeline-to-recording mapping crosses a fixed power-of-two source-time anchor (4–64 s, targeting ~32 chunks), changes recording clip, enters/leaves a transition or hold, or hits a safety cap. Pure timeline shifts (trim leading, insert/delete an earlier clip, reorder/move clips) therefore keep the same source-span chunks for everything whose local content did not change.
- Chunk keys (`content_chunk_key_parts`, key schema v2) hash encoder/GPU/OS identity, the project source digest, the encoder tag (resolution, fps, time base, bpp bits, compression/crf, filesize mode, x264 threads + capped crf, audio flag), a **relative chunk config**, and a **content digest**. The relative config drops `timeline.segments`/`transitions`, keeps timeline overlays overlapping the chunk's lookback/lookahead window with overlay `start`/`end` shifted by the chunk's own start time, and drops source caption segments already projected into `timeline.captionSegments`. The content digest hashes every rendered frame's mapping over the chunk's preroll + encoded window: recording clip, quantized source time, segment end/timescale/hide-cursor, transition kind/progress/duration, hold frames, tail frames, cursor visibility, and (when `cursor.stop_movement_in_last_seconds` is set) the distance from the chunk end to the video end. Nothing in the key is an absolute output frame index.
- Projects whose visuals depend on absolute output frame numbers keep the v1 absolute-window key and never shift-reuse chunks: film grain in either color grade, or an animated gradient background (base or style override). Hidden-text projects remain uncacheable. The source digest is still global (every project file + referenced asset), so config-only trims/inserts/moves reuse freely while any media mutation conservatively invalidates all chunks.
- Chunk planning is decoupled from encoding concurrency: `TurboOptions.chunks` / default core count selects parallel workers (1–4), and a worker pool renders and encodes live chunks from a queue with one encoder per worker (`cores / workers` x264 threads). When fewer chunks are live, those live chunks get boosted threads but are not committed under the nominal-thread key; the exact-export cache still stores the finished output.
- Cacheable chunks are spooled in the existing packet format (29-byte header: pts/dts/duration/key/len) with a packet count in the stamp. On a hit the spool is hash-verified, parameter sets are compared with `same_parameter_sets`, packet count is checked against the chunk range, and packets are written through the normal offset/rescale path (`pts + start`, `rescale_ts(video_time_base, stream_time_base)`). Chunk 0 is also spooled (rescaled to `video_time_base` before writing) and can be replayed without rendering.
- Spool commits only happen after the encoder flush and only when the spool's packet count equals the chunk's expected frame count; a failed/cancelled render or encoder cannot publish a short spool under a full key. Cache writes remain temp-file + atomic rename, stamps are written after artifacts, and existing corrupt/partial entries are deleted and re-encoded.

## Correctness notes and known limitations

- Hardware encoders (VideoToolbox / NVENC / etc.) and the existing concurrent turbo pipeline are not bit-deterministic across fresh runs; the exact cache serves the previously produced valid bytes and chunk reuse reproduces the originally encoded chunk bytes exactly. Standard-pipeline fresh exports are deterministic and covered by decoded-frame + audio md5 equivalence tests.
- `streaming_audio` is an implementation strategy for the same PCM mix, so it is not part of the key; a cached file produced with streaming audio can be served for a non-streaming export.
- System font files are not hashed individually; font family/style names are in the config, OS release is in the identity, and project-local font/assets are covered by the project walk.
- Large media files are fingerprinted by size, mtime ns, inode/device and head/tail 64 KiB rather than a full hash.
- Chunk reuse covers exact-window edits (late caption/text/style/zoom/audio/mask edits) and pure timeline shifts (trim leading, insert/delete an earlier clip, reorder/move clips). Boundary chunks still re-encode: the chunk containing a trimmed or changed seam, the first chunk of a clip placed at a new position when its preceding preroll frames differ (preroll exists for camera blur mask smoothing), and the first/last chunks of a resized timeline. Interior chunks replay their stored packet bytes shifted by the new output frame offset, so decode output for those ranges is bit-identical to a fresh export's content.
- Audio is not chunked: every export, including a shift edit that reuses all video chunks, still renders and AAC-encodes the full timeline audio (though video packets are interleaved against cached frames). On long timelines this full audio pass now dominates shift-edit time; per-range audio spool reuse is the next incremental win.
- The standard (non-turbo, VideoToolbox-first) export path still has exact cache only. Its single hardware encoder's reference state spans GOPs, so persistent per-GOP chunking would need a standard-path GOP plan plus conservative conditions on hardware encoder determinism; not implemented in this change. Standard exports do benefit from the exact cache and remain the fallback when turbo fails.
- The one-hour shift benchmark reduces re-encoded video chunks from 57/57 to 1/57 (trim), 1–2/58 (insert), 1/29 (delete) and 3/58 (move), with overall wall/CPU bounded by the full audio re-encode and cache verification rather than video rendering.
