# Render-farm chunk cache benchmark

Reproducible CPU-only benchmark of the persistent chunk cache stage using a
real 24 s, 320×180, 24 fps H.264/AAC fixture encoded into six 4 s chunks with
`ffmpeg@7` (`libx264 -preset veryfast -crf 28`, 2 threads) and the production
`RenderCache` (`apps/render-farm/src/render-cache.ts`). It measures chunk
encode/transcode, cache lookup/verification, cache population and stitching,
not the GPU `cap-render-farm` engine.

```sh
cd apps/render-farm
npx --yes bun bench/render-cache-bench.ts
```

Latest run on the loaded 2026-12-16 host (FFmpeg 7.1.6, Bun 1.4.5):

| Phase | Rendered | Reused | Stitched | Bytes encoded | Cache bytes read | Bytes written | Wall ms | CPU ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| BEFORE uncached | 6 | 0 | 6 | 529,171 | 0 | 529,171 | 1779.6 | 1245.6 |
| Cold cache populate | 6 | 0 | 6 | 529,171 | 0 | 1,058,342 | 1822.3 | 1206.4 |
| AFTER repeat, no changes | 0 | 6 | 6 | 0 | 529,171 | 529,171 | 3.1 | 3.7 |
| AFTER partial edit (last chunk 96→72 frames) | 1 | 5 | 6 | 65,347 | 444,873 | 575,567 | 261.9 | 190.3 |

Checks: cold/repeat output SHA-256 equals the uncached output, the five
untouched chunk hashes in the partial edit match the uncached run and only the
edited chunk hash changes. CPU is parent process plus FFmpeg subprocess CPU
from `Bun.spawnSync` `resourceUsage.cpuTime`; wall time is sensitive to host
load. The speedup ratio is fixture-specific: 320×180 CPU x264 is ~1.2 s of
encoder CPU for six chunks here, while the production GPU engine spends seconds
per 1080p/4K chunk and also skips source download, upload and (when the shared
object cache is enabled) worker dispatch entirely.
