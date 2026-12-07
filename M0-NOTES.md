# webp-rs M0 results — 2026-12-07

Environment: Termux/Android aarch64, 8 cores, rustc 1.99.1,
FFmpeg 9.0.2 (system libav + libwebp 1.6.0, `webpmux`/`img2webp`/`cwebp`
present). Confirms PLAN.md: `libwebp_anim` threading = none.

## What was built

- `src/riff.rs` — std-only RIFF/WebP chunk parser/writer, VP8X/ANIM/ANMF
  header codecs, VP8/VP8L dimension parsing. Strict RIFF-size check.
- `src/sew.rs` — `sew_segments()` (verbatim ANMF copy under segment-1
  VP8X/ANIM, ICC/EXIF/XMP stripped), `wrap_still(s)` (per-frame mode),
  `distribute_durations()` (cumulative rounding, exact totals).
- `src/main.rs` — CLI: `info`, `sew`, `wrap-stills --fps N`.
- `scripts/m0_measure.sh` + `scripts/check_anmf.py` — measurement harness
  and an independent (Python) ANMF payload checker.
- `spikes/decode-spike/` — raw-FFI libav decode spike (see below).
- 8 unit tests, all passing (`cargo test`). Zero external crates:
  the M0 core builds hermetically/offline.

## Sewing validation (scripts/m0_measure.sh)

Corpora: testsrc2 and gradients, 640×360 → sticker chain (scale 512,
fps=15, transparent pad 512×512, RGBA), 4s/60 frames, q75 m4 picture.

| corpus | single | sewn2 | sewn4 | per-frame stills |
|---|---|---|---|---|
| testsrc2 | 412,356 B | −0.12% | −0.31% | +5.56% |
| gradients | 534,090 B | +0.00% | +0.01% | +8.48% |

- Every variant validated independently: `webpmux -info` frame count,
  `ffprobe -count_frames` (512×512, 60 frames decoded),
  Python payload-identity check (sewn ANMFs == concatenated segment
  ANMFs, byte for byte; stills sub-chunks == cwebp output).
- **Decision: segment mode.** Sewing is size-neutral vs a single
  encode; per-frame stills cost +6–8% here (plan guessed 10–20%).
- Seam check (gradients, single vs sewn4 decoded): frames are
  pixel-identical (PSNR ∞) except at a segment boundary (frame 15,
  PSNR ≈70.7 dB average — sub-perceptual). No visible-seam risk
  observed on this corpus.
- Duration drift quantified: each segment loses ~1ms to per-segment
  cumulative rounding (sewn2 total 3998ms, sewn4 3996ms vs 4000ms
  ideal). Harmless at <1 frame, but M1 should re-distribute ANMF
  durations after sewing (`distribute_durations` already exists).
- Finding: neither ffmpeg `libwebp_anim` nor `img2webp` emits a
  1-frame *animation* (both collapse to a still), so per-frame mode
  in practice = stills-wrapping, which is what was measured.

## Decode spike (spikes/decode-spike)

Hand-written FFI to system libavformat/libavcodec/libswscale
(`avformat_open_input` → `av_find_best_stream` → threaded
`avcodec_open2` with `threads=0` → `sws_scale` → RGBA; struct offsets
from a C `offsetof` probe against the installed headers).

Result: 10/10 frames from an h264 640×360 clip are **bit-identical**
to `ffmpeg -vf format=rgba` raw output. Direct-libav decode gives
CLI-identical frames by construction, as PLAN.md argues.

Caveats (do not merge the spike as-is):
- Offsets are hardcoded for FFmpeg 9.0.2/aarch64. Production must use
  ffmpeg-next (generated bindings), per PLAN.md decision 2.
- This validates the *dynamic system libav* path only. The vendored
  static musl build (ffmpeg-sys-next `build`, nasm) is **not**
  validated — it needs an x86_64/aarch64 Linux build box (M4).
- Only h264/yuv420p exercised; vp9-alpha/hevc use the same APIs.

## M0 exit criteria

- [x] Sewn WebP valid per `webpmux -info` and `ffprobe`
- [x] Segment-vs-per-frame decided by measurement (segment)
- [x] Libav decode spike: frame parity vs ffmpeg CLI
- [x] Real WhatsApp sticker send of a sewn file — **confirmed
      accepted by WhatsApp on 2026-12-07** (`m0-out/testsrc2/sewn4.webp`,
      411,074 B, 512×512, 60 frames, loop 0, sent as-is). M0 exit met.

## Next (M1)

CLI single encode: libav decode → rayon segment workers
(`WebPAnimEncoder`, picture/q75/m4) → sew (+ duration redistribution),
PSNR/SSIM/size parity vs ffmpeg on the wider corpus (camera-like,
transparent webm, gif). Performance target: ≥3× on 4 cores.
