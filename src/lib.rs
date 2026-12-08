//! wwebp-rs: parallel animated WebP encoding for neonize stickers.
//!
//! M0: RIFF parsing, segment sewing, still wrapping.
//! M1: parallel segment encoder (`encode`, via webpx/libwebp), and
//! M2 size control (ladder search + frame-aligned truncation in
//! `encode`/`sew`). Decoding (`decode`) is direct libav via
//! ffmpeg-next by default, with the ffmpeg-pipe implementation kept
//! as `--decode pipe` fallback / `--no-default-features` build.

pub mod decode;
pub mod encode;
pub mod riff;
pub mod sew;
