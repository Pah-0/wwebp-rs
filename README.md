# wwebp-rs

Parallel animated WebP encoding for WhatsApp stickers, in Rust.

Sticker conversion spends nearly all its time in ffmpeg's
single-threaded `libwebp_anim` encode. wwebp-rs splits one animation
into timeline chunks, encodes them concurrently (one libwebp
`WebPAnimEncoder` per chunk, via the `webpx` crate), and sews the
chunks back into a single animated WebP by copying `ANMF` frame
chunks verbatim under a fresh header — all cores for a *single*
conversion, with output payload-identical to the ffmpeg pipeline at
the same settings. Decoding is direct libav (ffmpeg-next) in-process;
an ffmpeg-subprocess pipe remains as `--decode pipe` fallback.

Measured on 8-core ARM: ~2.6× faster than the ffmpeg route on short
clips, ~5.8× on the 10 s full-duration ladder (87.7s → 15.2s), with
output sizes within a few tenths of a percent of the reference
encoders. See `M1-NOTES.md` / `M2-NOTES.md` / `M3-NOTES.md` for the
parity and timing records, `PLAN.md` for the design, and
`CODEC-EVAL.md` for the zenwebp/webpx evaluation.

## Usage

```sh
# Animated sticker, size-capped (bot defaults):
wwebp-rs encode --input in.mp4 --output out.webp \
  --enforce-full-duration --max-bytes 512000 --quality 75 --exif exif.bin

# Modes mirroring neonize's cv_to_webp: single (default),
# --enforce-not-broken (frame-aligned truncation to --max-bytes),
# --enforce-full-duration (quality -> fps -> scale ladder).
# --exif <file> embeds raw EXIF bytes losslessly, reserving their
# record size from --max-bytes.

wwebp-rs probe --input in.mp4        # {"duration":10,"codec":"h264",...}
wwebp-rs set-exif --input in.webp --exif-file exif.bin --output out.webp
wwebp-rs encode --input in.mp4 --decode pipe --output out.webp  # fallback decode
```

Library API: `wwebp_rs::decode` (Decoder/probe), `wwebp_rs::encode`
(`encode_frames`, `ladder_search`), `wwebp_rs::sew` (segment sewing,
EXIF embedding, budget truncation), `wwebp_rs::riff` (RIFF parsing).

## Building

Requires a Rust toolchain and libav development libraries
(`libavformat`, `libavcodec`, `libavutil`, `libswscale` — via
pkg-config) for the default `libav` feature; bindgen needs libclang
(set `LIBCLANG_PATH` if your platform needs it).

```sh
cargo build --release                      # libav decode (default)
cargo build --release --no-default-features # ffmpeg-pipe decode only
cargo test
```

## Status

- M0 sewing spike, M1 CLI parity, M2 size-control ladder: done
  (verified against neonize's own `cv_to_webp`).
- M3 neonize integration: done in the neonize repo (binary asset
  download + dispatch with ffmpeg fallback); release assets
  published (v0.1.5, see below). Live bot acceptance done
  2026-12-09 on the production neon_bot (normal and transparent
  GIF stickers via both `.sticker` modes; timing recorded on the
  oracle VPS and in prod smoke tests) — see `M3-NOTES.md`
  (VP9-alpha bug fixed in v0.1.1, vendored libvpx in v0.1.2,
  M4 hardening backlog completed in v0.1.3, alpha-ghosting
  fix in v0.1.5).
- M4: reproducible release builds via GitHub Actions
  (per-OS workflows `release-linux.yml`, `release-macos.yml`,
  `release-windows.yml`, `release-android.yml`; vendored
  FFmpeg/libwebp). v0.1.5 ships 13 assets (each with a
  `.sha256` sidecar, plus `wwebp-rs-LICENSES.txt`)
  `wwebp-rs-{os}-{arch}`: linux {amd64,arm64,386,riscv64},
  darwin {amd64,arm64}, windows {amd64,386,arm64}.exe,
  android {arm64,amd64,arm,386}. Static musl on Linux (sysroots
  from Pah-0/binary-builder), Mach-O on macOS, MinGW/gnu/
  gnullvm on Windows, NDK r26/API 26 on Android.
  `linux-s390x` is the one neonize platform without an asset
  (no rustup std for s390x-musl); neonize falls back to ffmpeg
  there, as for any missing asset (see M3-NOTES.md).

## License

Apache-2.0 (see `LICENSE`). The `spikes/` directory contains
evaluation harnesses from the design phase; `zenwebp-spike`
depends on the AGPL-licensed zenwebp crate for benchmarking only
and is not part of the shipped binary.
