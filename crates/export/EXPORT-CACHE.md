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

- Turbo chunks are keyed by `turbo_cache::ChunkKeyContext`: encoder/GPU/OS identity, source digest, encoder tag (resolution, fps, time base, bpp bits, compression/crf, filesize mode, x264 threads + capped crf, audio flag), chunk frame range, preroll frames, and a chunk-local project config.
- The chunk-local config keeps global settings and all timeline source segments/transitions and enabled fullscreen text (which affect timeline mapping), but only keeps timeline overlays (zoom, scene, mask, text, caption, keyboard, audio, style, image, shape, camera3d) overlapping the chunk's rendered window with an 8 s lookback and 1 s lookahead, and drops source caption segments already projected into `timeline.captionSegments`. This keeps edits local: a caption edit near the end of the timeline reuses every earlier chunk. Changes to global settings, source clips/transitions, hidden text state, or referenced source files conservatively invalidate all chunks.
- Cacheable chunks are spooled in the existing packet format (29-byte header: pts/dts/duration/key/len) with a packet count in the stamp. On a hit the spool is hash-verified, parameter sets are compared with `same_parameter_sets`, packet count is checked against the chunk range, and packets are written through the normal offset/rescale path (`pts + start`, `rescale_ts(video_time_base, stream_time_base)`). Chunk 0 is also spooled (rescaled to `video_time_base` before writing) and can be replayed without rendering.
- When fewer chunks are live because some were reused, the live chunks get more x264 threads (`cores / live_chunks`) so a single edited tail chunk still uses the machine. These boosted chunks are validated and stitched normally but are not committed under the nominal-thread key; the exact-export cache still stores the completed output. If SPS/PPS or packet counts ever disagree, the stitch fails as before instead of writing a mismatched stream.

## Correctness notes and known limitations

- Hardware encoders (VideoToolbox / NVENC / etc.) and the existing concurrent turbo pipeline are not bit-deterministic across fresh runs; the exact cache serves the previously produced valid bytes and chunk reuse reproduces the originally encoded chunk bytes exactly. Standard-pipeline fresh exports are deterministic and covered by decoded-frame + audio md5 equivalence tests.
- `streaming_audio` is an implementation strategy for the same PCM mix, so it is not part of the key; a cached file produced with streaming audio can be served for a non-streaming export.
- System font files are not hashed individually; font family/style names are in the config, OS release is in the identity, and project-local font/assets are covered by the project walk.
- Large media files are fingerprinted by size, mtime ns, inode/device and head/tail 64 KiB rather than a full hash.
- Chunk reuse is exact-window reuse: an edit that keeps the total frame count and chunk plan (e.g. late caption/text/style/zoom/audio/mask edit) reuses earlier chunks. A trim/insert that changes chunk boundaries re-encodes currently; the next step is content-anchored fixed-size chunk planning (or relative-time chunk keys with translated keyframes) so shift-aware PTS offset reuse can cover trims/inserts too. The stitch path already applies per-chunk PTS/DTS offsets and the chunk spool format is offset-independent.
