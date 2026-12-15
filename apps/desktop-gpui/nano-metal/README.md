# Native Nano transcription

The Swift engine and Metal shaders in `vendor/` come from [cohere-metal at 57f856f](https://github.com/BradleyFarquharson/cohere-metal/tree/57f856fe755ed1e3d35d3cf88006f57107d93221), under the [MIT license](vendor/LICENSE). This copy includes [the timing fix for short clips](https://github.com/BradleyFarquharson/cohere-metal/commit/d53830eb63b615d3ce56c560de8148625f04a013). It uses the GPU for both transcription and word alignment. The separate Neural Engine encoder and profiling tools are omitted.

Cap builds the Swift code into a static library and embeds both shaders. No model or additional executable goes into the app bundle. At runtime the caller supplies a verified directory containing the compact Q8 encoder, Q4 decoder, vocabulary and alignment data from [Cohere Transcribe 2.0 Nano](https://huggingface.co/CohereLabs/cohere-transcribe-2.0-nano). The engine takes mono 16 kHz PCM. It reports word start and end times in seconds. The caller needs to handle a failed load or transcription by selecting another engine.

## Streaming partial inference

`Model::transcribe_streaming` keeps per-key encoder and decoder state for live
partial captions whose audio window only grows. Each tick re-encodes a short tail
(60 encoder frames, about 4.8 s) and reuses the frozen prefix KV/cross-attention
state; the decoder resumes from its cached token prefix. Every 12 s of audio the
session performs a full refresh, and non-extension windows, silent windows,
recovery/loop/token-timing cases and windows outside 4–30 s fall back to the
existing full `Model::transcribe` path. Final and legacy transcriptions always
call the unchanged full path.

Initialize the submodule-free vendored Swift/Metal sources as before. The
ignore-gated streaming tests and benchmark require macOS 26 Metal and a locally
installed verified model under the standard Cap application-support model
directory (override with `CAP_NANO_MODEL_DIR`):

```sh
CAP_NANO_TEST_AUDIO=/path/to/raw-16k-mono.f32 cargo test --release -p cap-nano-metal -- --include-ignored
cargo run --release -p cap-nano-metal --example streaming_bench -- /path/to/raw-16k-mono.f32 en 30
```

The benchmark file is a raw little-endian f32 16 kHz mono stream; decode the
committed `.ogg` fixtures with `ffmpeg -i clip.ogg -ac 1 -ar 16000 -f f32le clip.f32`
or feed any longer 10–30 s recording.
