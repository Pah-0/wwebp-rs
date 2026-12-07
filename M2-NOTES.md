# webp-rs M2 results — 2026-12-07

Exit criterion (PLAN.md): ladder parity — retry ladder (quality
search → fps → scale), `enforce_not_broken` truncation, static
path, loop/background parity. **Met**, verified against neonize's
own `cv_to_webp` as oracle (`scripts/neonize_oracle.py` stub-loads
`neonize/utils/ffmpeg.py`; harness: `scripts/m2_ladder.sh`).

## Implementation

- CLI modes mirroring `cv_to_webp`: `--enforce-not-broken`,
  `--enforce-full-duration` (takes precedence), `--max-bytes`
  (default 512000), `--min-quality` (default 30), plus M1 flags.
- `ladder_search()` (`src/encode.rs`): faithful port of the
  reference algorithm — steps (fps,size) = (15,512) (12,512)
  (10,512) (10,448) (8,384) generalised to requested fps/size;
  quality probe, floor probe, then binary search while `hi-lo>4`.
  Generic over an attempt function; unit-tested with fake attempts
  (binary-search selection, step advancement, NoFit).
- Decode cache per (fps,size) so quality retries don't re-decode;
  each attempt is a fully-parallel webpx segment encode (per
  PLAN.md). NoFit falls back to not-broken truncation, as in
  `cv_to_webp`.
- `truncate_to_budget()` (`src/sew.rs`): longest frame-aligned
  ANMF prefix within budget (≥1 frame always kept). Cleaner than
  ffmpeg `-fs` — see oracle comparison below.
- Static path: 1-frame inputs encode to a still WebP (webpx
  downgrades single-frame animations); ladder steps still apply
  by size if over budget.
- Loop count via `--loop` (webpmux-verified). Background: libwebp
  emits ANIM bg=0xFFFFFFFF in both pipelines (parity by
  construction, as in M0/M1).
- 17 unit tests pass.

## Results (10 s testsrc clip, budget 512,000 B, q75 start)

| mode | ours | neonize oracle |
|---|---|---|
| single | 1,009,600 B, 150 fr | 1,147,324 B, 150 fr, loop=1* |
| not-broken | **509,842 B**, 77 fr, 5,133 ms | 533,716 B, 76 fr, 5,067 ms |
| full-duration | **498,968 B, 100 fr @10 fps, 10,000 ms** | **501,678 B, 100 fr, 10,000 ms** |

\* Oracle single mode passes no `-loop` flag (only the enforced
modes do), so libwebp defaults to loop=1 there; not relevant to
sticker paths, which always enforce.

- **Same ladder selection as production**: both descend
  15→12→10 fps (floors at 15/12 fps exceed budget), then binary
  search at 10 fps/512 to q≈41. Outputs differ by 0.5% in size;
  cross-PSNR 41.2 dB (chain differences only: palette/YUV vs
  RGBA-direct, per M1).
- Oracle `enforce_not_broken` *overshoots* the budget
  (533,716 B > 512,000 B) because ffmpeg `-fs` stops writing
  mid-stream and finalisation adds bytes. Ours strictly fits
  (509,842 B) — frame-aligned truncation is both cleaner and
  safer for WhatsApp's validator.
- Timing on this 8-core box: full-duration worst case ≈19 s
  (10 attempts; decode cached per step). Optimisation candidate
  if M3 timing needs it: run ladder probes concurrently
  (workers=1 per probe, as in neonize's suspended patch) —
  selection semantics unchanged.

## Next (M3)

neonize integration: binary asset download via
`neonize/download.py` mechanism, `cv_to_webp` prefers webp-rs with
ffmpeg fallback, bot `.sticker` end-to-end (incl. view-once via
the .16 Android path), 4-core production timing recorded.

## Budget layers (clarified 2026-12-07)

The 512,000 B used above is `cv_to_webp`'s internal default, not
the final WhatsApp limit. Production layers (neonize
`utils/sticker.py`):

- Final limit as treated by neon_bot: 950,000 B ("just under 1 MB",
  `bot/workers/handlers/quote.py` MAX_STICKER_BYTES).
- `convert_to_sticker` passes `MAX_STICKER_SIZE` = **712,000** when
  `webpmux` is installed, else **512,000**.
- With webpmux, EXIF is inserted losslessly afterwards
  (`webpmux -set exif`): the `add_exif()` payload is 390 B
  (368 B JSON + 22 B TIFF header), ~398 B as a chunk record. So a
  webpmux-path cap of final_limit − 398 B would be safe — the
  current 712,000 cap leaves ~240–290 KB unused.
- Without webpmux, EXIF is added by PIL (`stk.save(...,
  exif=..., save_all=True)` in `convert_to_webp`), which
  **re-encodes every frame** at Pillow defaults; final size is
  then uncontrolled in both directions. The 512,000 cap (half of
  ~1 MB) is a conservative hope for that path, not a guarantee.
- Our M2 harness compared both encoders at the same 512,000 cap,
  so unit parity stands; the oracle's 533,716 B `-fs` overshoot is
  relative to that internal cap and harmless against a ~950 KB
  final limit. webp-rs keeps its 512,000 default only to mirror
  `cv_to_webp`'s signature default — callers pass the real budget.
  Because our truncation strictly fits the cap, the M3 integration
  can safely budget `final_limit − 398` on the webpmux path.

Action for M3/neonize: unify on one final limit, subtract the
~398 B EXIF record when webpmux is used, and either drop the PIL
EXIF path or post-check its output size.

### EXIF support (added 2026-12-07)

Removing the need for PIL/webpmux in the EXIF step:

- `sew::set_exif()` / `get_exif()`: lossless EXIF chunk
  insert/replace/remove with VP8X flag handling; simple stills are
  upgraded to extended format. No pixel data touched.
- CLI: `webp-rs set-exif --input --exif-file --output`, and
  `encode --exif <bytes-file>` which reserves the EXIF record size
  (8 + len + pad) from `--max-bytes` before ladder/truncation, so
  the final file *including* EXIF fits the budget.
- Verified end-to-end with a real neonize `add_exif()` payload
  (390 B): standalone set-exif grows the file by exactly 398 B,
  `webpmux -get exif` extracts byte-identical data, features show
  `animation EXIF metadata transparency`; encode+exif
  not-broken run: 510,240 B ≤ 512,000 B including EXIF.
- For M3: neonize can drop both the webpmux EXIF subprocess and
  the PIL re-encode EXIF fallback on the animated path by passing
  `--exif` to webp-rs (budget = final_limit − 398 on that path).
  (PIL is still used elsewhere in neonize sticker.py, e.g.
  `auto_sticker`/`original_sticker` still-image handling in
  calc.py — separate from EXIF embedding.)
