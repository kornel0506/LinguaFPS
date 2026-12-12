# PushFPS translation module update

Start the private build with
[`start-pushfps-translation-dev.cmd`](../../scripts/start-pushfps-translation-dev.cmd).
The [source patch](pushfps-v4.5.9-video-translation-v2.patch) is cumulative
against PushFPS 4.5.9. The Rust worker is built from the LinguaPlay checkout
as described in the [build and licensing notes](VIDEO-TRANSLATION.md).

## What changed

- One automatically saved translation configuration. The module migrates the
  old global settings and drops its profile collection. PushFPS's own game
  and video profiles are independent.
- Automatic mode samples a bounded lower-screen region up to eight times
  per second and reuses LinguaPlay's dialogue and HUD tracking. Manual mode
  uses a user rectangle. The worker preserves recognized speaker prefixes,
  checks OCR similarity, keeps recent translations and discards obsolete
  results. Exact and similarity-based memory still use SQLite.
- Ollama, OpenAI and DeepL share one worker interface. Ollama lists installed
  models and can download, cancel, delete after confirmation, and warm the
  selected model. The panel links to the searchable Ollama model library and
  also accepts an arbitrary model ID. OpenAI has a model ID field. DeepL has
  Free and Pro endpoints. API keys pass through a private pipe and are
  encrypted with Windows DPAPI before storage in the worker database.
- The final GPU pass supports no cover, weighted blur, translucent black,
  and solid black, with adjustable strength, padding and soft edges. Cover
  appears with the translation. Text options include detected size, manual
  font, size, color, outline and shadow. The style sample previews the text
  and the dark/solid background. Frame generation still runs before the pass.

## Measurements

Short tests on RTX 4070 SUPER, 2560×1440 SDR at 60 source FPS.
Rates are submission counts, rather than monitor scanout.

| Test | Result |
|---|---:|
| Static subtitle OCR, before → after | 112.2 → 13.8 ms |
| First qwen3:4b translation | 2276 ms |
| First qwen3:4b translation, previous build | 2550 ms |
| New subtitle with a warm model | 361 ms |
| Translation memory hit, after OCR | 0.1 ms |
| Static source, translation off or on | 60–61 |
| Static source, translation and 2× DLSS | 120–121 |
| Changing source, translation and NVENC recording | 60–61, no recorder drops |

The changing fixture includes two speaker lines, three vertical positions,
a one-second cue, and pauses. Its warm uncached translations took 554 and
625 ms. Across the first three logged translation completions (one cold,
two warm), the end-to-end worker translation mean was 1158 ms and the
nearest-rank p95 was 2295 ms. The queue time rounded to 0.0 ms in these
samples. Reply-to-GPU-submission times ranged from 7.5 to 38.5 ms. The
recorder logged 414 frames in 6.90 s and zero drops. Visual inspection
showed both speakers present but also found a context-related mistranslation
of an idiom. A formal OCR or translation-accuracy score needs labelled
gameplay.

The final blur retest is in `20261212-003331876`. It recorded 415 frames
with zero reported drops and maintained 60–61 submissions. OCR took
12.2–14.6 ms, new translations took 302 ms for one line and 1603 ms for
two speakers on the warm model, and GPU submission followed the reply in
5–18 ms. The two speaker names remained distinct. Context carryover was
reduced, but the idiom still lost meaning in the final Hungarian output.

```powershell
./scripts/test-pushfps-video-translation.ps1 -PushFpsExe ./src-tauri/target/pushfps-dev-deps/build-v143/PushFPS.exe -FrameGeneration -ResultRoot src-tauri/target/pushfps-translation-v2-benchmark
./scripts/test-pushfps-video-translation.ps1 -PushFpsExe ./src-tauri/target/pushfps-dev-deps/build-v143/PushFPS.exe -Only record -ChangingSubtitles -CoverMode 1 -ResultRoot src-tauri/target/pushfps-translation-v2-benchmark
```

The existing OpenAI mock HTTP test was run separately with
`cargo test --release handles_online_translation_with_mock_providers -- --ignored`.
The DeepL contract test covers the Hungarian language code, context and
mock response parsing. No paid keys were used.

## Remaining work

The independent delayed stream path is still open. Holding already encoded
RTMP packets would delay synchronized sound and picture, but would leave the
original subtitle burned into those packets. A suitable design needs a
bounded GPU encode/decode buffer before stream-specific subtitle composition,
with audio packet timestamps and subtitle events on the same timeline.

The automatic search covers the lower picture rather than arbitrary desktop
text. Font/color inference and background reconstruction are also open.
A full CPU/GPU/RAM/VRAM load profile and labelled gameplay accuracy
benchmark are still needed.
