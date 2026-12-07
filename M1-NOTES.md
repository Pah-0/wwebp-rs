# webp-rs M1 results — 2026-12-07

Exit criterion (PLAN.md): CLI single encode with PSNR/SSIM/size
parity vs ffmpeg `libwebp_anim`. **Met** on this box (Termux
aarch64, 8 cores); timings are indicative only — the 4-core
production timing is M3's exit gate.

## Implementation

- `webp-rs encode --input <in> --output <out.webp|-> [--fps 15]
  [--quality 75] [--method 4] [--size 512] [--max-seconds 10]
  [--workers N] [--loop 0]` (`src/main.rs`).
- Decode: ffmpeg subprocess pipe with the `cv_to_webp` scale/fps/pad
  chain (`src/decode.rs`), frames held in RAM (~1 MB per 512² frame;
  ~150 MB worst case at 10 s/15 fps — streaming dispatch is future
  work). Direct-libav decode swaps in behind this module later.
- Encode: frames split into balanced chunks (`split_ranges`, never
  size-1 chunks for n ≥ 2 since a 1-frame `AnimationEncoder` finish
  yields a still), each chunk encoded by its own webpx
  `WebPAnimEncoder` (preset picture) on rayon threads, sewn with the
  M0 sewer, then ANMF durations redistributed for an exact total
  (`rewrite_durations`; no-op if libwebp merged duplicate frames).
- 13 unit tests pass, including end-to-end synthetic encodes
  (multi-frame animated + single-frame still).

## Parity results (`scripts/m1_parity.sh`, 4 s clips, 15 fps, q75)

| corpus | ours | vs ref-plain | vs ref-cv (production) | PSNR ours-vs-plain | SSIM |
|---|---|---|---|---|---|
| testsrc (mp4) | 393,788 B | −0.12% | −4.83% | 53.4 dB | 0.998 |
| gradients (mp4) | 46,030 B | +2.45% | −6.60% | 39.8 dB | 0.980 |
| transparent (PNG seq) | 145,766 B | −2.66% | −5.28% | 52.9 dB | 0.997 |
| gif | 434,910 B | −0.62% | −0.63% | 50.9 dB | 0.996 |

ref-plain = same RGBA frames into ffmpeg `libwebp_anim`
(preset picture/q75/m4). ref-cv = neonize's current palettegen chain
(no `-fs` cap). PSNR vs ground-truth decoded frames: ours ≥ both
references on all four corpora (e.g. gradients 40.3 dB vs 28.6/28.5 dB;
others within ~0.6 dB, ours highest). Wall times (this box, encode
incl. decode on our side): ours 1.9–3.0 s vs ref-plain 2.0–7.0 s,
ref-cv 3.1–5.4 s.

## Findings / caveats

- Chunk count cost is small here: gradients 44,930 B at workers=1
  vs 46,030 B at workers=8 (+2.4%); segment-boundary losses are
  minor vs the parallelism win. Default workers = available cores.
- Dropping the palettegen pre-pass (PLAN.md design) makes output
  *smaller* than today's production pipeline on every corpus while
  staying closer to ground truth — palette quantization was costing
  both size and quality on this corpus set.
- Transparent corpus is an RGBA PNG sequence, not VP9-webm: this
  FFmpeg/libvpx cannot encode VP9 alpha (output pix_fmt stays
  yuv420p even with `-lossless 1`). The image2 demuxer's default
  25 fps rate makes it a 36-frame clip; all encoders saw identical
  input. Alpha handling itself is exercised (transparent pad and
  content match production semantics: decoded pad is (0,0,0,0)).
- `--method != 4` currently warns and is ignored: webpx's
  `AnimationEncoder` exposes quality+preset only (libwebp defaults
  are method 4, which matches `compression_level=4`; payloads were
  verified identical to ffmpeg at those settings in CODEC-EVAL.md).
- GT-metric note: WebP discards RGB under alpha=0, so
  `scripts/frame_psnr.py` compares only GT-opaque pixels.

## Next (M2)

Size control: retry ladder (quality binary search → fps → scale)
for `enforce_full_duration`, frame-aligned truncation for
`enforce_not_broken`, static-image path, loop/background parity —
i.e. full `cv_to_webp` semantics over the parallel encoder.
