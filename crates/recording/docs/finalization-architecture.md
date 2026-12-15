# Studio recording finalization and recovery

## Shipped architecture

Normal Stop (`RecoveryManager::remux_if_needed` / `finalize_with_preparing`) keeps the existing
publication journal: the original `content/segments` tree is renamed into a recovery workspace at
publish, the rebuilt tree is renamed in, and metadata/config are replaced with the commit last.
The expensive parts around that journal were changed:

- **Metadata-fingerprint snapshots.** `recovery_snapshot` no longer BLAKE3-hashes every media byte
  several times per stop. Small JSON/meta/cursor inputs are content-hashed. Track media files are
  fingerprinted with length, modification time, file identity (dev/inode or Windows file id) and
  only 4 KiB samples at the head and tail. The exclusive `RecoveryLock`/`RecordingLock` is what
  makes the middle of an immutable fragment trustworthy; sampling keeps the existing edge-byte
  corruption and snapshot-restore tests meaningful without reading tens of gigabytes.
- **Hard-link staging instead of copying.** `stage_recovery_input_with_durability` creates the
  staged tree with directories and copies only small non-media files. Media files are hard-linked
  to the locked originals (same inode, zero bytes copied), so `finalize_staged` reads originals in
  place while writing new final outputs into the staged tree. Fallback copy is still supported on
  filesystems without hard links and is verified by content samples.
- **Only new outputs are flushed.** `sync_recovery_input` skips hard-linked originals (already
  immutable and durable) and fsyncs only staged files with a single link (new outputs, metadata,
  copied small files) plus Unix directory entries. `retirement` continues to retire the original
  tree with the existing receipt checks.
- **Bounded finalization validation.** `validate_recovery_track_inputs` streams init+fragments
  through `SegmentedInput` instead of writing a full `.validate-*.mp4` copy. Bounded normal-stop
  validation decodes the first and last fragment boundary, probes seek points across the final
  container, and checks the first/last GOP of the completed track. Full recovery/salvage still
  fully decodes with `EXPLODE|CRC`.

## Dual progressive sink design (not enabled yet)

The remaining O(media) cost of a normal Studio stop is the stream-copy remux from `m4s`
fragments into `display.mp4` (and camera). A progressive MP4 written while encoding removes that
pause for any duration: Stop becomes trailer + fsync + rename, O(1) in recording length.

### Packet path

`SegmentedVideoMuxer` drives `SegmentedVideoEncoder::queue_frame`; encoded H.264 packets are
handed to `MuxSink<SegmentMux>` (`enc-ffmpeg/src/mux/write_behind.rs`). The dual sink wraps that
sink in a tee that keeps the existing DASH `SegmentMux` as the primary (crash-recovery) path and
also offers every packet, in order, to a `ProgressiveMp4Sink`.

`ProgressiveMp4Sink` writes `<segment>/display.mp4.part`:

1. Parse `avcC` (SPS/PPS) and codec parameters from the DASH `init.mp4` written on the first
   keyframe, or from the encoder's extradata directly. Write `ftyp` and an `mdat` box with an
   8-byte size placeholder (64-bit `largesize` header).
2. Convert Annex-B/AVCC packet payload to 4-byte length-prefixed NAL units, append to `mdat`,
   and record per-sample `(offset, size, duration, is_keyframe, pts)`. No reordering is needed
   when the encoder emits no B-frames; if composition offsets appear, write a `ctts` table from
   the recorded PTS/DTS delta.
3. On Stop: patch the `mdat` size with `pwrite`, append `moov` (`mvhd`, one `trak` with
   `tkhd/mdia/minf/stbl`: `stsd` + `avc1` + `avcC`, `stts`, optional `ctts`, `stss`, `stsc`,
   `stsz`, `stco/co64`), flush the file, and atomically rename `display.mp4.part` to
   `display.mp4.complete` (a marker consumed by finalization). Keep the `m4s`/manifest files
   untouched, so crash recovery is unchanged.
4. If any invariant fails mid-recording — encoder switch/fallback (extradata change), pause or
   resume boundary, write error, non-monotonic DTS, oversized table — mark the sink failed,
   truncate/remove `.part`, and let Stop fall back to the existing remux. The marker is only
   trusted when the manifest says complete and the fragment stream matches the progressive
   sample count/duration.

### Finalization integration

`finalize_segment_video` checks for a verified `display.mp4.complete` sibling before remuxing:
copy/hard-link it as the new `display.mp4`, skip `validate_recovery_track_inputs` full input scan
(it was already decoded by the encoder), and run the bounded container/seek/tail validation on
the finished file. Audio and camera keep the existing path until the same sink is added to their
encoders. Publication, rollback, backup retirement, and crash receipts do not change.

### Why it is not in this patch

`segmented_stream.rs` is being changed concurrently for incremental manifests, and a tee that
changes packet lifetime/backpressure affects the hardware-fallback and write-behind stall
contracts (`StorageStalled`, `FINISH_LIMIT`) that recovery depends on. The safe staged/hard-link
and bounded-validation work here is independent and leaves the dual sink as an additive follow-up
with clear invariants.
