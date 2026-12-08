# webp-rs — parallel animated WebP encoding for neonize stickers

Status: **planning** (2026-12-07). The in-tree ffmpeg tweaks in neonize
(`neonize/utils/ffmpeg.py`: `-threads` flags + concurrent ladder probes)
are **suspended uncommitted** on branch `patch-1` — they help only the
`enforce_full_duration` search, not a single encode. This project is the
real fix.

## Goal

Replace the single-threaded `libwebp_anim` encode inside neonize's
`cv_to_webp()` with a Rust encoder that splits one animation into
concurrently-encoded chunks and sews the chunks back into a single
animated WebP — using all cores for a *single* conversion, with output
equivalent to (and WhatsApp-accepted like) today's ffmpeg pipeline.

## Problem statement

Measured/verified 2026-12-07:

- `ffmpeg -h encoder=libwebp_anim` → **"Threading capabilities: none"**
  (same for still `libwebp`). FFmpeg's `libwebpenc.c` is
  `FF_CODEC_CAP_NOT_INIT_THREADSAFE`. One encode pins ~0.9 core on a
  4-core box.
- neonize `cv_to_webp()` therefore spends nearly all its time in one
  sequential libwebp pass at `-preset picture -compression_level 4`.
- `-threads`/`-filter_threads` only parallelize decode/filter stages;
  they cannot parallelize the encoder.
- The `enforce_full_duration` ladder multiplies the pain: up to ~15
  sequential full encodes per sticker.

## Key insight

Animated WebP is a RIFF container: a `VP8X` header, an `ANIM` chunk
(loop count, background), and one `ANMF` chunk per frame (its own
VP8/VP8L bitstream + duration + blend/dispose flags). Frames are
**independent bitstreams** — `ANMF` chunks copied verbatim (even-byte
padded) under a new `ANIM` header sew into a valid animation with no
re-encoding. So: encode chunks of the timeline concurrently as
segment WebPs (or per-frame stills), extract their `ANMF` chunks, and
concatenate. No seam artifacts beyond encoder determinism; timestamps
are per-frame durations and carry over unchanged.

## Design

### Pipeline

```
input file ──► libavcodec decode (direct FFI, threaded)
                 │  swscale: scale/pad to 512x512, fps=N (same chain as today)
                 │  RGBA frames handed to workers in-process
                 │  (pure-Rust fast path for png/jpeg/gif/webp stills)
                 ▼
        frame dispatcher (bounded channel, preserves indices)
                 │
        rayon pool, min(cpu_count, chunks) workers
                 │  each worker: WebPAnimEncoder over its frame range
                 │  (or per-frame WebPEncodeRGBA), config preset=picture,
                 │  quality=q, method=compression_level
                 ▼
        segment WebPs (in-memory or temp files)
                 │
        sew: parse RIFF, lift ANMF chunks in order, emit
             VP8X (canvas from segment 1) + ANIM (loop/bg from
             segment 1) + concatenated ANMFs  ──►  final .webp bytes
```

### Decisions to validate in M0

1. **Segment encode vs per-frame stills.** Segment `WebPAnimEncoder`
   preserves libwebp's animation-level palette optimization (closest
   parity with ffmpeg's `libwebp_anim`, best compression), at the cost
   of palette seams at chunk boundaries. Per-frame `WebPEncodeRGBA`
   is simpler and embarrassingly parallel within a chunk, but likely
   10–20% larger (no cross-frame palette). Measure both in M0; ship
   segment mode unless sewing proves brittle.
2. **Decode via libavcodec directly (no ffmpeg CLI dependency).**
   The ffmpeg binary is only a frontend over libavformat/libavcodec/
   libswscale; `ffmpeg-next` (ffmpeg-sys-next) exposes the same
   demux/decode/scale APIs to Rust, so webp-rs calls the underlying
   libraries directly: probe container, threaded decode (h264, vp9/
   webm alpha, hevc), swscale to RGBA at sticker size. No subprocess,
   no pipe serialization, frames stay in-process. Pure-Rust decoders
   (`image` crate) cover png/jpeg/gif/webp stills as a fast path;
   video codecs have no viable pure-Rust decoders yet, so libav is
   required for mp4/webm/mov inputs. Costs: native build complexity
   (vendored FFmpeg build via ffmpeg-sys-next `build` feature for
   static musl assets; large build times, needs nasm) and licensing
   hygiene (build FFmpeg LGPL-clean — decode-only needs no GPL
   encoders such as libx264; keep license texts and offer relinkable
   objects if statically linked). An ffmpeg-subprocess decode path
   remains only as a development fallback, not a release dependency.
3. **libwebp FFI:** ~~`webp-sys` hand FFI~~ — **resolved 2026-12-07:
   use the `webpx` crate** (safe libwebp bindings, MIT/Apache-2.0,
   real `WebPAnimEncoder`, vendored C build via `libwebp-sys`).
   Benchmarked payload-identical to ffmpeg's `libwebp_anim` at
   preset=picture/q75/m4; rayon segment workers each own one
   `AnimationEncoder`. Pure-Rust `zenwebp` was evaluated and rejected
   (AGPL/commercial licence; +144% size on gradients). See
   `CODEC-EVAL.md`.

### Semantics parity with `cv_to_webp`

Must reproduce today's modes (neonize `utils/ffmpeg.py`):

- animated: trim to first 10s (`-t`), fps ladder 15→12→10→8,
  content scale 512→448→384 on a fixed 512×512 transparent pad;
- default single encode; `enforce_not_broken` (≈ stop sewing at the
  byte budget, frame-aligned — cleaner than ffmpeg `-fs`);
  `enforce_full_duration` ladder (quality binary search, then fps,
  then scale) — each attempt is one fully-parallel encode;
- static/short sources: single-frame still WebP;
- `animated_gif`/transparency: RGBA frames throughout; no palettegen
  pre-pass (libwebp alpha handling replaces it — validate size on
  transparent webm torture clips vs current palette pipeline);
- size limit 512000 bytes default.

### Interface

CLI (subprocess-friendly, mirroring how neonize calls ffmpeg):

```
webp-rs encode --input in.mp4 --fps 15 --size 512 --quality 75 \
               --method 4 --max-seconds 10 --max-bytes 512000 \
               --loop 0 --output out.webp   # or stdout with -
```

Library API sketches the same options as a struct for tests/embedding.

neonize integration: ship static binaries (musl x86_64 + aarch64) as
GitHub release assets next to the `.so`, downloaded/cached by the same
`neonize/download.py` versioned-filename mechanism; `cv_to_webp` prefers
the binary and falls back to the ffmpeg path if unavailable.

## Milestones

- **M0 — Sewing + decode spike (exit: valid sewn WebP).** Hand-sew two
  `img2webp`/ffmpeg-produced segments with a throwaway Rust RIFF
  parser; validate with `webpmux -info`, `ffprobe` frame count/
  durations, and a real WhatsApp sticker send. Decide segment vs
  per-frame encoding by size overhead measurement. In parallel,
  spike direct libav decode via ffmpeg-next (probe + threaded decode
  + swscale to RGBA) against the current ffmpeg-CLI output for frame
  parity, and confirm the vendored static build links and runs.
- **M1 — CLI single encode (exit: parity).** ffmpeg-decode pipe →
  rayon chunk workers → sew, at fixed fps/size/quality. Compare vs
  ffmpeg `libwebp_anim` output: PSNR/SSIM and size within tolerance
  on a clip corpus (testsrc, camera-like, transparent webm, gif).
- **M2 — Size control (exit: ladder parity).** Retry ladder
  (quality search → fps → scale), `enforce_not_broken` frame-budget
  truncation, static-image path, loop/background parity.
- **M3 — neonize integration (exit: bot acceptance).** Binary asset
  download in neonize, `cv_to_webp` uses it; bot `.sticker` on a
  normal video and on a view-once (via the `.16` Android path) works
  end-to-end; timing on the 4-core production box recorded.
- **M4 — Release engineering (exit: reproducible assets).** musl
  static builds in CI (done: 13 assets in v0.1.0), checksums,
  version sync with neonize releases. Backlog from the
  2026-12-08 notes audit — including the VP9-alpha decode bug
  found on the oracle VPS — is recorded in M3-NOTES.md
  "M4 backlog".

## Performance targets

- 10s 512×512 animated encode, preset picture/method 4: **≥3× faster
  wall-clock than ffmpeg `libwebp_anim` on 4 cores**, >300% CPU
  utilization during encode stages.
- No regression >10% output size vs ffmpeg at same settings
  (segment mode); per-frame mode only if within that bound.

## Risks / open questions

- Chunk-boundary palette seams visible on gradients (mitigate:
  segment mode from M0; uneven chunk sizes weighted by frame cost).
- Alpha premultiplication / color-range differences vs ffmpeg's
  swscale path (mitigate: libavcodec+libswscale are the same
  libraries the ffmpeg CLI uses — identical conversion by
  construction; verify in the M0 parity spike).
- WhatsApp sticker validator strictness on sewn RIFF (unknown chunks,
  ANIM flags). Mitigate: strict RIFF hygiene — emit only
  VP8X/ANIM/ANMF (+ALPH inside ANMF), even-padding, no ANALOG output
  from segment muxers leaks (ICCP/EXIF/XMP stripped).
- Duration rounding: ANMF durations are integer ms; distributing fps
  remainder across frames must match ffmpeg's cumulative rounding or
  animations drift by a frame over 10s.
- Memory: retaining all ANMF payloads until sew. ~150 frames ×
  ~200 KB worst ≈ 30 MB — acceptable; spill segment files to temp
 dir as an option.
- Native build matrix: vendored FFmpeg + libwebp static builds for
  x86_64/aarch64 musl are slow and toolchain-sensitive (nasm,
  clang). Mitigate: CI caching of the vendored builds; dynamic-link
  fallback build for the bot's Debian-based image where system
  libav* already exist alongside the ffmpeg package.

## Testing

- Unit: RIFF chunk parser/writer round-trip; sew of synthetic
  segments vs `webpmux` reference mux.
- Golden corpus: decode sewn output with ffmpeg, compare frame
  count, durations, per-frame PSNR vs single-encode reference.
- Integration: neonize test stickers (image, video, gif, webm-alpha,
  view-once via Android bot) sent through WhatsApp.
- Bench: `time -v` wall + %CPU on 4-core target for the corpus;
  regression gate in CI (allowed variance).

## Suspended prior art

- neonize `utils/ffmpeg.py` (uncommitted, 2026-12-07): `-threads`/
  `-filter_threads` flags + concurrent ladder probes (fast-path first
  step, parallel remainder). Helps only the ladder search; keep as
  fallback/interim if webp-rs stalls, or drop once M3 lands.
- Baileys `-h` evidence and the VO fanout findings that got us here
  are recorded in the neonize `.10` release notes (ANDROID UA +
  canonical `Chrome (Mac OS)` pair display).

## M0 results (2026-12-07)

Sewing spike done — see `M0-NOTES.md`. Segment sewing is size-neutral
vs a single encode on testsrc2/gradients corpora (sewn4: −0.31%/+0.01%);
per-frame stills cost +6–8%, so **segment mode is confirmed**.
Direct-libav decode spike produces bit-identical frames to the
ffmpeg CLI (dynamic system libav only; vendored static musl build
still unvalidated). WhatsApp accepted the sewn file
`m0-out/testsrc2/sewn4.webp` on 2026-12-07 — **M0 exit met**. Noted for M1: re-distribute ANMF
durations after sewing (~1ms/segment rounding loss), and neither
ffmpeg nor img2webp emits 1-frame animations, so per-frame mode
would be stills-wrapping anyway.

## M1 results (2026-12-07)

CLI single encode done — see `M1-NOTES.md`. `webp-rs encode` runs
the ffmpeg-decode pipe → rayon webpx segment workers → sew →
duration redistribution pipeline end to end. On the parity corpus
(testsrc, gradients, transparent PNG-sequence, gif): output sizes
within ±2.7% of the plain `libwebp_anim` reference and 0.6–6.6%
*smaller* than neonize's current palette pipeline on every corpus;
PSNR vs ground-truth decoded frames is >= both references on all
four. **M1 exit (parity) met.** Known leftovers: decode is still
the ffmpeg pipe (direct libav swap-in pending, decision 2),
`--method` other than 4 is warned-and-ignored (webpx anim encoder
exposes quality+preset only), frames are held in RAM (~1 MB/frame).

## M2 results (2026-12-07)

Size control done — see `M2-NOTES.md`. `--enforce-full-duration`
ladder selects the same step as neonize's own `cv_to_webp` oracle
(100 frames @10fps/10s, q≈41, 498,968 B vs oracle 501,678 B, cross
PSNR 41.2 dB). `--enforce-not-broken` truncation is frame-aligned
and strictly within budget (509,842 B) where the oracle's `-fs`
overshoots to 533,716 B. Static-image path and `--loop` parity
verified. **M2 exit (ladder parity) met.** Worst-case full-duration
ladder ≈19 s on this 8-core box (10 attempts) — parallel probes
remain an optimisation candidate for M3 timing.

## M3 results (2026-12-07, integration code complete)

neonize integration implemented — see `M3-NOTES.md`. `cv_to_webp`
dispatches animated_gif encodes to webp-rs (downloaded release
asset or NEONIZE_WEBP_RS_PATH) with full ffmpeg fallback;
convert_to_sticker embeds EXIF via webp-rs, skipping webpmux/PIL.
All 20 local integration checks pass (sync/async, ladder,
fallbacks, sticker-level). **Pending live acceptance**: publishing
the `webp-rs-v0.1.0` release assets, bot `.sticker` (normal +
view-once) on the production session, and 4-core timing — none
measurable from this box. Until assets are published, production
behavior is unchanged (safe fallback).

## Direct libav decode (2026-12-07)

Decode moved in-process via ffmpeg-next 9.1 (`--decode libav`
default, pipe fallback retained): probe + threaded decode + swscale
scale/pad, fps conversion replicating ffmpeg's fps filter in exact
rational slot arithmetic. Outputs byte-identical to the pipe
backend on mp4/gif/PNG/ladder corpora; m1_parity + m2_ladder
rerun green. webp-rs no longer needs an ffmpeg executable (modulo
dynamic libav until the M4 vendored/musl build). See M3-NOTES.md.


## Release v0.1.0 (2026-12-08)

Renamed to wwebp-rs and published as its own public repo
(github.com/Pah-0/wwebp-rs). GitHub Actions release workflows
(vendored static FFmpeg/libwebp, split per-OS in
release-{linux,macos,windows,android}.yml) publish 13 assets
under tag wwebp-rs-v0.1.0: linux {amd64,arm64,386,riscv64},
darwin {amd64,arm64}, windows {amd64,386,arm64}.exe,
android {arm64,amd64,arm,386} (see M3-NOTES.md "Full platform
matrix" for toolchain details; musl sysroots come from
Pah-0/binary-builder musl-v1.2.5-r2). linux-s390x remains
ffmpeg-fallback only: no rustup std for s390x-musl exists
(stable/nightly), and nightly -Zbuild-std cannot static-link.
Remaining M3 exit items: live bot .sticker acceptance (normal
+ view-once) and 4-core production timing.
