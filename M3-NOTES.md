# webp-rs M3 results — 2026-12-07 (integration code done; live bot acceptance pending)

Exit criterion (PLAN.md): bot `.sticker` end-to-end (normal video +
view-once) and 4-core production timing. The integration code is
implemented and locally verified; the live-bot and prod-box items
remain (see Pending).

## Changes in neonize checkout (branch patch-1, on top of the
## suspended ffmpeg tweaks — ffmpeg.py was already modified)

- `neonize/download.py`: webp-rs asset support mirroring the
  goneonize `.so` mechanism — asset name `webp-rs-{os}-{arch}[.exe]`,
  versioned cache path `webp-rs-0.1.0-{os}-{arch}`, `find_webp_rs()`
  (env `NEONIZE_WEBP_RS_PATH`/`WEBP_RS_PATH` → versioned cache →
  bundled → PATH), `ensure_webp_rs()` (find or download once from
  release tag `webp-rs-v0.1.0`, chmod +x), `download_webp_rs()`.
- `neonize/utils/ffmpeg.py`: both `AFFmpeg.cv_to_webp` and
  `FFmpeg.cv_to_webp` gained `exif: bytes | None` and dispatch to
  webp-rs when `animated_gif` is set (the flag that selects
  libwebp_anim in production; `.sticker -f` goes through here,
  plain `.sticker` keeps the existing still path byte-for-byte).
  Fallback to the untouched ffmpeg pipeline on: binary missing,
  `compression_level != 4` (webpx anim encoder defaults method 4),
  nonzero exit, or non-WebP output. `exif_embedded` instance flag
  reports successful embedding.
- `neonize/utils/sticker.py`: `convert_to_sticker` /
  `aio_convert_to_sticker` pass `add_exif(name, packname)` into
  `cv_to_webp`; when webp-rs embeds it, `saved_exif=True` and both
  the webpmux subprocess and the PIL re-encode EXIF step are
  skipped. Caps unchanged (712,000 with webpmux present in env /
  512,000 otherwise — see M2-NOTES budget layers).
- `neonize/tests/test_webp_rs.py`: unit tests for asset naming,
  versioned paths, env override. (Local venv is incomplete —
  `linkpreview` missing breaks even existing tests' collection;
  run in CI.)
- `neonize/.gitignore`: ignore downloaded `webp-rs-*` binaries.

## Verified locally (`scripts/m3_integration_test.py`, 20 checks)

Shim-logged binary invocations prove dispatch decisions:
sync full-duration ladder (100 fr, 499,366 B incl. EXIF ≤ 512,000),
sync not-broken, async path, still path untouched (shim never
called), `compression_level=6` fallback, missing-binary fallback
(download 404 → ffmpeg), and sticker-level: `convert_to_sticker`
returns `saved_exif=True` with byte-exact EXIF (webpmux
round-trip) at 394,194 B ≤ 712,000 cap.

## Pending (M3 exit remainder)

1. **Publish release assets**: upload webp-rs binaries to the
   neonize GitHub repo under tag `webp-rs-v0.1.0`
   (`webp-rs-linux-amd64`, `webp-rs-linux-arm64`,
   `webp-rs-android-arm64`, …). Until then `ensure_webp_rs()`
   404s and everything safely falls back to ffmpeg. Static/musl
   builds are M4; a glibc-dynamic linux build would already work
   on the bot's Debian-based image.
2. **Live bot acceptance**: deploy neonize change + binary
   (download or `NEONIZE_WEBP_RS_PATH`), run `.sticker -f` on a
   normal video and on a view-once video (download path untouched
   by this change — conversion input is identical), confirm
   animated stickers arrive. Needs the production bot session.
3. **4-core timing**: not measurable on this 8-core Android box
   (full ladder ≈19 s here incl. 10 parallel attempts; single
   encodes ~2 s). Record on the production box at acceptance.

## Next (M4)

Release engineering: musl static builds (x86_64+aarch64) in CI
for both libwebp (via webpx vendored C) and — if/when direct
libav decode replaces the ffmpeg pipe — FFmpeg; checksums;
version sync between webp-rs releases and neonize.

## Head-to-head timing vs ffmpeg path (2026-12-07)

`scripts/bench_prodpath.py` — same neonize `cv_to_webp` call,
production defaults (animated_gif=True, exif embedded on ours
side), fresh process per run, warm caches, this 8-core box:

| case | webp-rs | ffmpeg oracle | speedup |
|---|---|---|---|
| 4s clip, full-duration (1st probe fits) | 1.35 s | 3.52 s | 2.6x |
| 10s clip, not-broken | 3.13 s, 510,240 B | 11.05 s, 1,058,466 B | 3.5x |
| 10s clip, full ladder (~10 attempts) | 15.17 s, 499,366 B, 100 fr | 87.65 s, 502,736 B, 100 fr | 5.8x |

Caveats: single run per cell (gaps are 3-6x, variance won't flip
the conclusion); 8-core box here vs 4-core production — expect
the ladder advantage to compress toward ~3-4x there (attempts are
sequential in both, parallel only within each of ours). Bonus
finding: with animated_gif=True the oracle's not-broken `-fs`
cap does not hold at all (1,058,466 B out vs 512,000 cap,
150 frames untruncated) — ours strictly fits.

## Direct libav decode (2026-12-07, post-M3)

The last ffmpeg subprocess inside webp-rs is gone from the default
path: decode now goes through ffmpeg-next 9.1 (system libav here,
FFmpeg 9.0.2/libavcodec 63) behind `--decode auto|libav|pipe`
(default auto → libav; pipe kept as fallback, also the
`--no-default-features` build). Neonize-side ffprobe for duration
metadata is unchanged (outside webp-rs).

Implementation (`src/decode.rs`): threaded decode (frame threading,
auto count), swscale scale-to-content + transparent pad + RGBA
convert (BICUBIC, matching the pipe chain), and fps conversion
replicating ffmpeg's fps filter exactly — round-to-nearest slot
assignment in exact rational arithmetic on pts ticks (f64 seconds
mis-round .5 boundaries), last frame wins a slot, gap slots repeat
the held frame, EOF flush emits the held slot only when it starts
before stream end (last pts + interval). Only emitted frames are
converted (dropped frames never touch swscale).

Verification:
- Outputs **byte-identical** to the pipe backend on mp4, gif,
  PNG-sequence inputs, and the full 10-attempt ladder (every
  attempt size matches the M2 pipe log; final file hash equal).
  m1_parity.sh and m2_ladder.sh rerun green with libav default
  (identical sizes/PSNR tables).
- Speed: short clips in the M1 harness roughly halved total time
  (testsrc 2.52s -> 1.25s, decode overhead gone). Interleaved A/B
  on the 10s not-broken encode: pipe 3.93/4.10s vs libav
  3.79/3.21s (modest edge). Full-ladder wall times on this box
  vary 15-40s run-to-run with thermal state (sustained 8-core
  load), so no ladder speedup is claimed from the backend swap —
  encode attempts dominate there. The win is dependency removal:
  the shipped binary no longer needs an ffmpeg executable.
- Build note: bindgen needs libclang (`LIBCLANG_PATH=$PREFIX/lib`
  on Termux; standard paths on CI). `--no-default-features`
  builds pipe-only for header-less environments. Release assets
  still need the vendored/musl build (M4) to be self-contained.

## ffprobe elimination on the webp-rs path (2026-12-07)

ffmpeg-next exposes container duration directly
(`Input::duration()` in AV_TIME_BASE units, stream-duration
fallback), so webp-rs grew a `probe` subcommand
(`webp-rs probe --input X [--decode ...]` → JSON
{duration, codec, width, height}; pipe backend uses ffprobe).
Durations match ffprobe format durations exactly on mp4/gif/webm/
PNG-sequence corpora (4.0s/10.0s/2.4s…) — same underlying demuxer
value.

neonize `cv_to_webp` (both classes) now probes via webp-rs when
`animated_gif` is set and only calls `extract_info()` (ffprobe)
lazily if the ffmpeg fallback is actually taken. Verified with an
ffprobe shim on PATH: zero ffprobe invocations on the webp-rs
path (shim log shows `probe` + `encode` instead), ffprobe still
used on the fallback path. M3 integration test extended to 20+
checks, all passing.


## Release v0.1.0 (2026-12-08)

Repo renamed to **Pah-0/wwebp-rs** (crate/binary/assets renamed
webp-rs → wwebp-rs throughout; neonize download URL/tag updated
to match, assets `wwebp-rs-{os}-{arch}` under tag
`wwebp-rs-v0.1.0`).

Published assets (CI: vendored FFmpeg + libwebp, kernel-level
smoke tests per job):

- `wwebp-rs-linux-amd64` (28.8 MB, static-pie musl) — green.
- `wwebp-rs-android-arm64` (20.7 MB, Android 26+, NDK r26 via
  cargo-ndk; vendored ffmpeg-sys-next with a one-line `parent()`
  fix for its android llvm-tool lookup) — green, and verified
  running on a real Android device here (probe + full encode +
  EXIF round-trip). neonize's `ensure_webp_rs()` download path
  verified live against this release.

Pending: `wwebp-rs-linux-arm64` (aarch64-musl). Blockers found:
musl.cc unreachable from GH runners; Ubuntu arm64 musl-gcc links
glibc libgcc (atomics configure test fails identically on GH
ARM runners and on the oracle VPS — same Ubuntu 24.04);
zigbuild hits ffmpeg-sys-next cross-prefix derivation. The VPS
(root ssh works, 4 cores/23 GiB, disk 93% full with no NDK
installed) remains an option once space/NDK are sorted.


## Full platform matrix (2026-12-08)

Supersedes the Pending note above. Release CI was split from a
single 14-job workflow into per-OS workflows
(`release-linux.yml`, `release-macos.yml`, `release-windows.yml`,
`release-android.yml`), each iterating independently; all jobs
green. v0.1.0 assets (13): linux {amd64,arm64,386,riscv64},
darwin {amd64,arm64}, windows {amd64,386,arm64}.exe,
android {arm64,amd64,arm,386} — neonize's full platform set
except linux-s390x, which stays ffmpeg-fallback (rustup ships
no std for s390x-unknown-linux-musl, stable or nightly;
nightly -Zbuild-std static linking lacks crt objects — see
release-linux.yml header).

Toolchain notes (all bit us once; recorded so they don't again):

- Linux musl sysroots are built by Pah-0/binary-builder
  (`musl-v1.2.5-r2`, quic/musl 1.2.5) and pulled as tarballs.
  arm64: native ARM runner + clang `--sysroot` wrapper (Ubuntu
  arm64 musl-gcc links glibc libgcc → `__getauxval@@GLIBC_2.17`;
  musl.cc unreachable from GH runners). 386/riscv64: clang+LLD
  with the cross-GCC libdir supplying crtbegin/libgcc only
  (cross-GCC as driver pulls glibc libm.a ahead of musl);
  `+crt-static` (prebuilt std defaults dynamic there).
  FFmpeg riscv asm needs GNU as (clang IAS rejects its macros):
  `<prefix>-as` routes through the cross-GCC driver.
- Windows: FFmpeg target-os is `mingw32` (gnu/gnullvm), never
  `windows` (vendored ffmpeg-sys-next fix); `--enable-pthreads`
  must not be passed for windows targets (configure dies when
  w32threads probing succeeds). arm64 is
  `aarch64-pc-windows-gnullvm` via llvm-mingw UCRT (imports:
  api-ms-win-crt-* + KERNEL32 only). Workflow pinned to
  ubuntu-24.04: libclang 21 mis-parses xmmintrin.h for
  x86_64-pc-windows-gnu, and libclang-18 bindgen needs the AMX
  tile helpers opaque (`__tile1024i_str`) and the d3d12va
  wrapper gated on `<d3d12video.h>` (absent in 24.04 mingw).
- macOS: clang wrappers use canonical triples
  (arm64/x86_64-apple-macos11.0); Rust triples make clang hunt
  for a prefixed ld. Prefixed binutils are exec scripts, not
  symlinks (macOS shims dispatch on argv0).
- Android: cargo-ndk, NDK r26/API 26, explicit bindgen
  `--target` per ABI (32-bit layout assertions). Smoke is
  ELF-only: qemu-user cannot run Android binaries.

## M4 backlog — notes audit + VP9-alpha finding (2026-12-08)

Full re-read of PLAN/M0–M3/CODEC-EVAL/README against the shipped
code. Historical sections above are superseded where they describe
pre-rename names, the `animated_gif`-only dispatch gate, or the
712,000 B webpmux-era caps; the live status is:

### Priority bug: VP9-WebM alpha is lost in decode

Found by testing on the oracle VPS (aarch64,
4 cores, Ubuntu ffmpeg 6.1 — unlike the Termux build, its
libvpx-vp9 supports `yuva420p`):

- Generated `alpha.webm` (libvpx-vp9 lossless, moving alpha band
  via `geq`, 640×360/3 s). Native vp9 decode drops the alpha
  plane entirely; `-c:v libvpx-vp9` preserves it (whole-frame
  alpha YAVG 58.9 on the source).
- Release binary (vendored FFmpeg): prints `Ignoring unsupported
  WebM alpha channel side data; use the libvpx-vp9 decoder` and
  encodes opaque. Left-region alpha at frame 20: **255.0 (ours)
  vs 0.0 (ffmpeg+libvpx oracle)**; 304,580 B vs 92 KB. Neonize
  end-to-end (`NEONIZE_WWEBP_RS_PATH` → linux-arm64 asset, plain
  `cv_to_webp`) reproduces byte-identical output — production
  path included.
- Root cause: `src/decode.rs` picks the native vp9 decoder by
  codec id in both backends (libav `find(params.id())` /
  `Context::decoder()`; pipe backend runs ffmpeg CLI without
  `-c:v libvpx-vp9`), and the vendored release binaries have **no
  libvpx-vp9 decoder compiled in** (`strings` exact-name count 0;
  `BUILD_LIB_VPX` is gated in `vendor/ffmpeg-sys-next/build.rs`
  and not enabled by the release workflows' `libav,vendored`
  features).
- Fix options: (a) enable libvpx in all vendored builds +
  prefer the `libvpx-vp9` decoder by name for VP9 in both
  backends; (b) interim neonize guard — keep `is_webm` inputs on
  the ffmpeg fallback (which already forces `-c:v libvpx-vp9`)
  until (a) ships. `probe` cannot currently report alpha
  presence. This closes the M1 caveat (transparent corpus was a
  PNG sequence, never VP9-alpha).

### Still pending (milestone exit criteria)

- **Live bot acceptance**: post11 release + bot pin/deploy, then
  `.sticker` on normal + view-once video on the production
  session.
- **4-core timing datapoint (oracle VPS, aarch64)**: 10 s
  testsrc2, full-duration ladder at the 949,602 B budget —
  **4.44 s wall** (945,816 B, ~5 attempts, ~340% CPU) vs a
  single ffmpeg `libwebp_anim` encode at 3.12 s (978 KB, over
  budget): ~3.4× per encode, meets the PLAN ≥3× target there.
  Production bot-box timing still to be recorded at acceptance.

### M4 hardening items

- **Checksums**: generate per-asset checksums in the release
  workflows and verify them in neonize `download.py`.
- **License texts**: ship FFmpeg (LGPL) + libwebp license texts
  with the static release assets (PLAN decision 2); no license
  files accompany the 13 binaries today.
- **Version sync**: `__WEBPRS_VERSION__` in neonize
  `download.py` is manual; add a check against wwebp-rs releases.
- **CI bench gate** (PLAN Testing): release workflows smoke-test
  only; no wall-time regression gate.
- **Concurrent ladder probes in the binary** (M2 candidate):
  attempts are sequential; only neonize's ffmpeg fallback
  parallelizes probes.
- **Decode cache bound**: `PipeSource.cache` retains frames for
  every (fps,size) tried — ~0.5 GiB worst-case full ladder.
  Evict or stream (M1 future work).
- **PIL EXIF fallback post-check** (M2 action remainder): when
  the binary is unavailable (linux-s390x, download failure) the
  client PIL re-encode EXIF path still has uncontrolled output
  size; passthrough add-exif returns None there.
- **Bot image cleanup** (optional, at deploy): neon_bot's
  Dockerfile installs `webpmux`/`img2webp`, now unused by both
  neonize and the bot.
- Minor: single-mode `loop=0` here vs ffmpeg oracle `loop=1`
  (M2 footnote; sticker paths always enforce); m3 integration's
  missing-binary case is skipped whenever the package binary is
  present (covered by neonize unit tests with a fake binary).

### VP9-alpha fix shipped (v0.1.1)

Both decode backends now detect alpha via the `alpha_mode`
stream tag and preserve it: libav opens `libvpx-vp9`/`libvpx`
by name when alpha is present; the pipe backend forces
`-c:v libvpx-vp9`/`libvpx` for alpha streams. Vendored release
builds compile no libvpx (ffmpeg-sys-next's `build-lib-vpx`
only passes `--enable-libvpx`, needing a target libvpx), so
there the binary exits non-zero on alpha WebM instead of
silently encoding opaque — neonize's ffmpeg fallback (which
forces libvpx) then handles it correctly. `probe` JSON gained
`has_alpha`. Verified: local libav+pipe encodes keep a
0.0-alpha band (was 255.0); vendored linux-arm64 binary
rejects alpha WebM and encodes opaque WebM normally.

### Vendored libvpx shipped (v0.1.2)

Release binaries now cross-build static libvpx 1.16.0
(decoder-only: encoders pull C++ RTC that libc-less sysroots
cannot build, and this binary never encodes VP8/VP9) via
`scripts/build-libvpx.sh` per target, linked into the
vendored FFmpeg through `LIBVPX_PREFIX` in our patched
ffmpeg-sys-next build.rs (`--disable-encoders` alongside).
VP8/VP9 WebM alpha therefore decodes natively in the release
binaries; the v0.1.1 refuse-and-fallback guard remains for
builds without libvpx. Per-target notes: riscv64 uses libvpx
`generic-gnu` (no riscv target upstream); armeabi-v7a builds
generic C (`--disable-neon{,-asm}` — clang IAS rejects
libvpx's `-march=armv7-a` asm flags); libvpx configure needs
`LD=$CC` or its link test uses the host gcc. Cargo cache
bumped to v4 in the release workflows (stale FFmpeg archives
would otherwise skip the libvpx reconfigure).

### M4 backlog completed (v0.1.3)

- Checksums: per-asset `.sha256` sidecars in every release
  workflow; neonize `download.py` verifies the download
  against the sidecar (mismatch deletes + raises → ffmpeg
  fallback). Missing sidecar (pre-0.1.3 releases) accepted for
  compatibility; mismatch is always fatal.
- License texts: `licenses/` (LGPL-2.1, libwebp, libvpx)
  assembled by `scripts/make-license-bundle.sh` into the
  `wwebp-rs-LICENSES.txt` release asset (uploaded by the
  linux workflow only, avoiding same-name upload races).
- Version sync: `neonize/tools/check_webp_rs_version.py`
  compares `__WEBPRS_VERSION__` against the latest wwebp-rs
  release (exit 1 on drift/missing pin, `--allow-stale` to
  warn only).
- CI bench gate: linux/macOS smoke times the fixed encode
  and fails at >=60s wall (loose on purpose: catches
  catastrophic regressions without runner-variance flakes).
- Concurrent ladder probes: evaluated, intentionally not
  done. Each attempt already saturates all cores (rayon
  segment workers; ~340% CPU measured on 4 cores) and the
  quality binary search is inherently sequential; concurrent
  attempts would oversubscribe cores for no wall-time gain.
  Decode results are shared across attempts via the frame
  cache, which is where the redundant work was.
- Decode cache bound: PipeSource cache capped at 4 entries /
  512 MiB, oldest-first eviction. The ladder revisits one
  (fps,size) rung during its quality search and never returns
  to earlier rungs, so the bound keeps every hit.
- PIL EXIF fallback post-check (neonize sticker.py): PIL
  re-encode now tries qualities 80→20 and then truncates
  frames until the output fits the 950,000 B final limit;
  raises ConvertStickerError if even one low-quality frame
  does not fit.
- Bot image cleanup: neon_bot Dockerfile no longer installs
  libwebp's img2webp/webpmux (unused since the set-exif
  refactor); left uncommitted in neon_bot for the bot owner.
- Loop minor, resolved: WebP ANIM loop_count=0 means infinite.
  Bare ffmpeg CLI defaults to loop=1 (verified); neonize's
  ffmpeg sticker path passes `-loop 0` explicitly and its
  wwebp-rs path relied on our CLI default 0, so production
  parity already held. neonize now passes `--loop 0`
  explicitly; our CLI default stays 0 (correct for stickers).
- m3 integration: missing-binary case no longer skips when a
  package binary exists; it forces ensure to tried-and-None
  in-process (deterministic, no network).

### v0.1.4 — alpha binarization (transparent-edge artifacts)

Regression reported after the gate widening: transparent GIF
stickers showed edge artifacts, identically for `.sticker` and
`.sticker -f`. Root cause: neonize's old ffmpeg pipeline always
ran the palettegen/paletteuse filter chain, which quantizes
alpha to a hard 0/255 edge. Our decode kept scaled
semi-transparent edge pixels, whose blended RGB bleeds into
the lossy encode — measured on the oracle-VPS alpha corpus
(frame 20, transparent band): wwebp-rs white-composite MSE
1838 vs oracle 0, with 205 semi-transparent pixels in the band
where the palette oracle has none. (M1's PSNR metric compared
only GT-opaque pixels, so this was invisible to parity tests.)

Fix: `Decoder::frames()` now binarizes alpha for both backends
(a < 128 → (0,0,0,0), else a = 255; opaque content untouched),
matching palette semantics. Unit test
`decode::tests::binarize_alpha_threshold`; local dynamic-build
encode of the alpha corpus: 0 semi-transparent pixels, size
within 3% of the palette oracle. Vendored-build validation on
the oracle VPS (linux-arm64 asset): semi-transparent pixels
456 -> 0 on the GIF corpus, size 113,360 -> 97,512 B (oracle
123,616 B). Residual, pre-existing in 0.1.3 and unchanged here:
on synthetic moving-alpha corpora the alpha mask position
drifts vs both the ffmpeg-palette oracle and ffmpeg-CLI ground
truth (both our backends agree with each other; opaque-content
MSE stays tiny). Suspected GIF-disposal / VP9-alpha pairing in
libav decode; tracked separately, not introduced by this fix.
Also fixed in passing: the linux release workflow's license
bundle upload now runs only on the amd64 job (intra-matrix
same-name upload race failed the riscv64 job in v0.1.4).

### v0.1.5 — ghosting fix (delta subrects vs vacating alpha)

The residual above was misdiagnosed: it is encoder-side
ghosting, not decode pairing. libwebp's animation encoder
writes delta subrects with blending (ANMF flags 0x01); pixels
that vacate (opaque -> transparent) outside the current
subrect are never overwritten, so a moving transparent object
leaves a stale trail (measured: band left edge stuck at x=137
vs ground-truth 188 on the GIF corpus; oracle full-canvas
frames 512x512 flags=0x00 have none — FFmpeg's palette frames
differ everywhere, incidentally forcing full frames).

Fix: chunks containing a vacating-alpha transition
(`has_vacating_alpha`) encode as per-frame stills wrapped via
`wrap_stills` (full-canvas DO_NOT_BLEND frames); opaque chunks
keep the delta path. Validation: GIF corpus frame20 band edge
137 -> 190 (GT 188), semi-pixels 0, size 124,862 B vs oracle
123,616 B; opaque testsrc encode byte-size unchanged
(393,788 B); VP9-alpha webm band edge likewise 190. Cost is
confined to alpha-vacating chunks (~6-8% size there, per M0).
Note: stills chunks always loop infinitely (wrap_stills ANIM
loop=0), matching sticker use (--loop 0); library callers
wanting a finite loop on vacating-alpha content get loop=0.
