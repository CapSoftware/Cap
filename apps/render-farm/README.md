# Render farm

Server-side Studio export, split across a fleet of NVIDIA GPU workers. An export
is cut into chunks that render in parallel; each chunk streams playable HLS
segments while it renders and uploads its share of the final MP4 directly into
one S3 multipart upload.

- **Coordinator** (`RF_ROLE=coordinator`): plans chunks and audio sections,
  schedules them fairly across exports, assembles the MP4 header, keeps the HLS
  playlist, and journals state to S3 so a restart resumes in-flight exports.
- **Worker** (`RF_ROLE=worker`, one per GPU): runs render slots (`cap-render-farm`
  engine processes from `crates/render-farm`) and CPU audio lanes.

## How an export flows

1. `POST /jobs {recording, resolution, fps, compression}` indexes the source
   MP4s (cached per recording), probes the project with the engine, and plans
   chunks sized by render work (~6 s per chunk) plus a short lead-in chunk so the
   first HLS segment never waits on a large download.
2. Workers fetch only the byte ranges their chunk needs into sparse local files,
   render with frames kept on the GPU end to end (NVDEC → CUDA → Vulkan
   compositing → CUDA → NVENC), publish 2 s fMP4 segments per finished GOP, and
   upload the chunk's MP4 bytes as multipart parts.
3. Audio (Studio Sound) renders in sections split on clip boundaries, on the
   coordinator's and workers' spare CPU cores.
4. When every chunk is in, the coordinator writes the `moov` as part 1 and
   completes the upload. `hlsUrl` is playable within a few seconds of the
   request; the MP4 is ready when the job reports `ready`.

## Reliability

- Chunks that fail retry with backoff; slow or stuck chunks are hedged on another
  slot, and a worker-side watchdog kills engines that stop reporting progress.
- A worker that restarts or stops heartbeating has its tasks requeued; `SIGTERM`
  drains a worker (finishes running tasks, takes no new ones) before it exits.
- Job acceptance waits for a durable request receipt; interrupted planning is
  replayed after restart. The plan and each video dispatch reservation are durable
  before work is sent.
  Each chunk has six disjoint part ranges (five original attempts plus a hedge).
  Retries never wrap around to old ranges; exhausting the range budget fails the
  export. A restart restores reservations, attempt numbers and hedge ownership.
- Accepted video results and audio packets are durable before acknowledgement or
  use by another task. Concurrent copies cannot replace the first accepted result.
- Recovery recognizes a completed MP4 by its expected size and header, including
  when S3 committed completion but its response was lost.
- Failed playlist writes retain the unpublished cursor and retry without waiting
  for another segment report. The final journal marker waits for the HLS end list.
- Probes run serially with a two-minute execution deadline and one fresh-process
  retry after exit or timeout; a failed engine does not poison future exports.
- `RF_REQUIRE_GPU=1` refuses a chunk whose engine fell back to software decoding
  or rendering, so it is retried on a healthy engine instead of slowing the job.
- Finished jobs keep a summary for `RF_JOB_RETENTION_MS`; a job with no progress
  for `RF_JOB_STALL_MS` fails and releases its upload.

## Deployment

```sh
docker build -f apps/render-farm/Dockerfile -t cap-render-farm .
```

The journal format is versioned. On restart the coordinator resumes only jobs
written in its own version and aborts the uploads of any others, so before
deploying a version that changes it, stop sending exports and let the active
jobs finish. Version 3 (stashed chunk openings instead of padded parts)
replaces version 2.

Run workers with the NVIDIA container toolkit (`--gpus all`) and `--init`.
Give the coordinator a bucket-scoped IAM role (or keys), a shared `RF_TOKEN`,
and a lifecycle rule on the bucket that aborts incomplete multipart uploads and
expires `hls/`, `jobs/` and `stash/` objects. The coordinator deletes each
export's `stash/` objects when it ends and sweeps any it missed, so a day's
expiry there is only a backstop.

| Variable | Default | Role |
| --- | --- | --- |
| `RF_ROLE` | `worker` | `coordinator` or `worker` |
| `RF_TOKEN` | required | Bearer token between clients, coordinator and workers |
| `RF_S3_ENDPOINT`, `RF_S3_BUCKET`, `RF_S3_REGION` | required | Bucket holding recordings, outputs, HLS and the journal |
| `RF_S3_IMDS` | off | Use the instance role instead of `RF_S3_ACCESS_KEY_ID`/`RF_S3_SECRET_ACCESS_KEY` |
| `RF_MEDIA_S3_BUCKET` (`_REGION`, `_ENDPOINT`) | the `RF_S3_*` bucket | Bucket holding recordings and receiving exports; may belong to another account whose policy grants the farm's role. Objects are written `bucket-owner-full-control`; the journal stays in `RF_S3_BUCKET` |
| `RF_CALLBACK_HOSTS` | none | Host suffixes a job's `callbackUrl` may use (e.g. `vercel.app,cap.so`) |
| `RF_CALLBACK_SECRET` | `RF_TOKEN` | HMAC key for callback signatures |
| `RF_TRANSCODE_ENCODER` | `h264_nvenc` | Encoder for source transcodes (`libx264` without a GPU) |
| `RF_COORDINATOR_URL` | `http://127.0.0.1:8080` | Coordinator address (workers) and its advertised URL |
| `RF_SLOTS` / `RF_AUDIO_SLOTS` | `5` / `4` | Render slots and audio lanes per worker (tuned on one L4 with 8 vCPUs) |
| `RF_LOCAL_AUDIO_SLOTS` | `2` | Audio lanes on the coordinator |
| `RF_CHUNK_WORK_SECONDS` | `6` | Target render work per chunk |
| `RF_SLOT_MEGAPIXELS_PER_SEC` | `450` | Planning estimate of one slot's throughput |
| `RF_HLS` / `RF_HLS_SEGMENT_SECONDS` | on / `2` | Progressive HLS output |
| `RF_LEAD_IN_SECONDS` | `4` | Length of the lead-in chunk |
| `RF_MIN_AUDIO_SECTION_SECONDS` | `10` | Shortest audio section; shorter sections spread a short export's audio over more lanes |
| `RF_JOURNAL` | on | Resume unfinished jobs after a coordinator restart |
| `RF_MAX_ACTIVE_JOBS` | `32` | Further `POST /jobs` get `429` |
| `RF_MAX_SOURCE_FILES` / `RF_MAX_SOURCE_BYTES` | `4096` / 256 GiB | Largest recording manifest a job accepts |
| `RF_MAX_EXPORT_SECONDS` | 4 h | Longest export a job accepts |
| `RF_SOURCE_KEY_PREFIXES` | none | Shared bucket prefixes a manifest may reference besides its own recording |
| `RF_JOB_STALL_MS` / `RF_JOB_RETENTION_MS` | 10 min / 1 h | Job watchdog and summary retention |
| `RF_STALL_MS` | `30000` | Worker engine watchdog |
| `RF_DRAIN_MS` | 15 min | Longest a `SIGTERM` drain may take |
| `CAP_DECODER_READAHEAD` | `0` | Frames each decoder decodes ahead of the renderer. Leave off until the decoder's readahead keeps the first frames of a clip (see the worker's `engineEnv`) |
| `RF_HOT_SWAP` | off | Development: pull the engine, app and tuning from the bucket's `bin/` pointers |
| `RF_CACHE` | on | Set to `0` to disable the persistent chunk/audio/transcode cache |
| `RF_CACHE_DIR` | `<RF_WORK_DIR>/cache` | Local disk cache directory; set the same path on a local coordinator and worker to share it |
| `RF_CACHE_MAX_BYTES` | 2 GiB | Local cache size cap; least-recently-used entries are evicted |
| `RF_CACHE_REMOTE` | off | Workers publish and read cache artifacts under `cache/v1/` in the farm bucket and the coordinator reuses them during planning |
| `RF_CACHE_REMOTE_MAX_BYTES` | none | Optional cap; remote entries are evicted oldest-first after publishing |
| `RF_CACHE_VERIFY_REMOTE` | on | Coordinator downloads and checksums a remote cached payload before reuse; `0` skips the read and trusts the content-addressed object |
| `RF_CACHE_TOOL_VERSION` | `cap-render-farm-cache-1` | Bump (or set) when engine/renderer output changes; part of every cache key |
| `RF_CACHE_LOCK_WAIT_MS` | `30000` | How long a worker waits for another process building the same key before rendering uncached |

## Cross-job chunk cache

Every video chunk, audio section and source transcode has a content-addressed
key: SHA-256 over the canonicalised source `FileSpec`s (object key, size, byte
ranges and S3 ETag where the planner read one), content digests of the small
project/overlay files (path-stable, so an unchanged project re-saved into a new
project folder still hits), render settings (fps, resolution, bpp, frame range,
threads), the audio packet range and audio source inputs for muxed chunks, the
encoder and `RF_CACHE_TOOL_VERSION`. Identical inputs under a new project
folder or new output key therefore reuse the previous job's work. A change to
a global project config invalidates every chunk that reads it; partial reuse
applies when only some chunks' ranges or inputs change (for example trimming
the tail changes the last chunk while earlier chunks hit).

- **Worker local cache** (`RF_CACHE_DIR`): `v1/<kind>/<key>/{meta.json,payload}`
  with atomic temp+rename writes, SHA-256 verification on every read, a
  per-key file lock plus in-process single-flight (a concurrent slot waits for
  the builder or falls back to rendering), LRU eviction, and GC of temp files,
  orphan entries and stale locks. A cache hit skips source materialisation and
  the GPU engine and uploads the cached bytes directly. HLS hits rebuild the
  raw video view from the interleaved payload and replay the same segment
  builder, so segment bytes and reports match a fresh render.
- **Shared object-store cache** (`RF_CACHE_REMOTE=1`): workers additionally
  write `cache/v1/<kind>/<key>/meta.json` and `payload.*` to the farm bucket
  (`journalS3`); workers on other boxes import and verify the payload into
  their local cache, and the coordinator checks the cache during planning.
  Cached video chunks are not dispatched to workers at all: the coordinator
  validates the payload checksum, synthesises matching HLS segments if needed
  (using the stored interleaved layout and video block table), and stitches
  cached and fresh chunks together. A cached chunk is stitched from its
  content-addressed payload object with a server-side `UploadPartCopy` when it
  can stand alone, or joined into the header/neighbour part; cached payloads
  never pass through worker upload parts. Cached audio sections are fetched by
  the coordinator and accepted through the normal `acceptAudio` path.
- **Protocol compatibility**: `cacheKey` and `sourceSize` are additive task
  fields ignored by older workers, and `cache` on results plus `cache` in the
  job summary/plan are additive. Older coordinators omit `cacheKey`; new
  workers then compute the same key from the task fields locally. Stats show
  `hits`, `misses`, `reusedBytes`, `coordinatorHits`, `workerHits` and
  `fallbacks`; a checksum, size, metadata or upload failure invalidates the
  entry and enqueues a fresh render/transcode instead of failing the job.
- **Determinism boundary**: encoded bytes are only reused for the exact same
  key (codec, encoder options, renderer version and inputs). Raising
  `RF_CACHE_TOOL_VERSION` or changing `RF_ENCODER`/`RF_TRANSCODE_ENCODER`
  misses all old entries; the Rust engine remains a stateless renderer and
  needs no cache code of its own. Without `RF_CACHE_DIR` the default local
  cache lives beside the role's `RF_WORK_DIR`; setting `RF_CACHE_DIR` to the
  same directory on a local coordinator and worker gives local/cloud parity
  without S3. Remote caches rely on S3's atomic PUT for whole-object
  visibility; concurrent builders on different hosts write identical bytes
  for the same key. Add `cache/` to the bucket lifecycle rule or set
  `RF_CACHE_REMOTE_MAX_BYTES` to bound stored artifacts.

## Product integration

A job can export a recording that lives in the product's bucket:

- `sourceRoot` names the recording's folder (e.g. `<owner>/<video>/`); manifest
  keys may point anywhere inside it, so a small render project (manifest,
  project config, cursors) can sit beside the untouched source files.
- `output: { key, hlsPrefix }` places the MP4 and HLS segments inside that
  folder instead of `out/` and `hls/`. The MP4 key must be unused and is
  committed with a conditional write. HLS files go in `hlsPrefix/<job-id>/`
  so concurrent exports cannot replace each other's playlists or segments.
- `callbackUrl` receives the job's outcome once it is ready or failed, signed
  `x-render-farm-signature: sha256=<hex HMAC of the body>`. `GET /jobs/:id`
  reports `progress` (0-1), `hlsSegments` and a freshly signed `hlsUrl`.

Browser recordings are WebM with no seek index and few keyframes, so chunks
cannot start in the middle of them. A manifest entry with `transcodeFrom`
names such a source; the coordinator first has a GPU slot re-encode it into
the entry's `key` as H.264 with a keyframe every second (kept and reused for
later exports). `POST /transcodes {sourceRoot, source, output}` starts one
ahead of time (e.g. when the editor opens) and `GET /transcodes/:id` reports
it.

## Development

```sh
bun test apps/render-farm
bun run --cwd apps/render-farm typecheck
cargo test -p cap-render-farm
```
