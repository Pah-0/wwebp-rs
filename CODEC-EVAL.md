# Codec evaluation: zenwebp vs webpx — 2026-12-07

Question: can an off-the-shelf Rust WebP crate replace hand-rolled
libwebp FFI (`webp-sys`/`WebPAnimEncoder`) in the M1 encoder?

Method: spikes in `spikes/zenwebp-spike` and `spikes/webpx-spike`,
encoding the M0 corpora (60 RGBA frames, 512×512, q75, method 4,
preset picture) on this 8-core aarch64 box. All outputs validated
with `webpmux -info` (60 frames each).

Baselines (single-threaded ffmpeg `libwebp_anim`):
testsrc2 412,356 B (9.13 s incl. PNG decode),
gradients 534,090 B (11.35 s).

## zenwebp 0.4.6 (Imazen, pure Rust)

| mode | testsrc2 | gradients |
|---|---|---|
| AnimationEncoder sequential | 426,176 B (+3.3%, 4.3 s) | 1,302,232 B (**+143.8%**, 3.5 s) |
| … minimize_size off | 453,134 B (+9.9%, 5.0 s) | 1,356,288 B (+153.9%, 5.9 s) |
| … Preset::Picture | 403,416 B (−2.2%, 3.8 s) | 1,301,574 B (**+143.8%**, 7.1 s) |
| parallel stills + wrap | 453,134 B (2.6 s) | 1,356,288 B (2.4 s) |
| parallel 4×15 segs + sew | 427,438 B (+3.6%, 1.8 s) | 1,304,984 B (+144.3%, 2.2 s) |

Verdict: **rejected.**
- License `AGPL-3.0-only OR LicenseRef-Imazen-Commercial` vs
  neonize's Apache-2.0 — adopting it would force AGPL (or a paid
  commercial licence) on the distributed binary.
- Unacceptable size blow-up (+144%) on the smooth-gradients corpus
  under every preset/mode tested. On real-world sticker inputs that
  would force the size ladder into fps/scale reductions. Quality
  behaviour is too unpredictable to ship without extensive further
  validation.
- (Its per-frame `AnimationEncoder` + delta sub-rects and NEON claims
  are real, and testsrc2/Picture is genuinely good — but neither
  offsets the above.)

## webpx 0.4.1 (Imazen, safe libwebp bindings)

| mode | testsrc2 | gradients |
|---|---|---|
| AnimationEncoder sequential | 412,356 B (0.00%, 5.4 s) | 534,090 B (0.00%, 10.4 s) |
| parallel 4×15 segs + our sew | 411,074 B (−0.31%, 2.0 s) | 534,156 B (+0.01%, 4.3 s) |

Verdict: **adopt for M1.**
- License MIT/Apache-2.0 — compatible with neonize.
- Sequential output size is *exactly* FFmpeg's, and per-frame
  sub-chunk payloads are **identical** to FFmpeg's `libwebp_anim`
  (preset picture, q75, method 4 defaults); only per-frame duration
  rounding differs by 1 ms on some frames (we distribute cumulative
  rounding; FFmpeg rounds differently). This is drop-in parity.
- `AnimationEncoder` is `Send`, so rayon segment workers each own
  one — exactly PLAN.md's segment architecture. Our `sew_segments`
  works unchanged on its segments (sizes match the M0 ffmpeg-segment
  results to the byte).
- Wall-clock (encode only, 8 cores, 4 chunks): testsrc2 9.13 s →
  2.0 s, gradients 11.35 s → 4.3 s vs the ffmpeg CLI baseline
  (which also includes PNG decode). More chunks (M1 tuning) should
  improve gradients utilisation further.
- Caveats: `AnimationEncoder` exposes quality + preset but no
  explicit method/compression_level (libwebp defaults match the
  `compression_level=4` we pass today, hence the identical
  payloads); stills `EncoderConfig` does expose method if ever
  needed. Build pulls `libwebp-sys` (cc-compiled vendored C):
  full spike build took ~4m20s here — CI caching (M4) applies.
  0.x API, may evolve.

## Decision

M1 uses **webpx** for segment encoding (replacing PLAN.md decision
3's hand-rolled `webp-sys` FFI), rayon workers owning one
`AnimationEncoder` per chunk, our sewer + post-sew duration
redistribution on top. Libav decode (decision 2, ffmpeg-next) is
unchanged — webpx does not solve decoding. zenwebp rejected on
license + gradients size.
