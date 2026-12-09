//! Parallel segment encoder (M1): split RGBA frames into chunks,
//! encode chunks concurrently with one libwebp `WebPAnimEncoder`
//! (via the `webpx` crate) per chunk, then sew and re-distribute
//! durations. See PLAN.md / CODEC-EVAL.md.

use rayon::prelude::*;
use std::fmt;
use std::ops::Range;

use crate::sew::{distribute_durations, rewrite_durations, sew_segments, wrap_stills, SewError};
use webpx::{AnimationEncoder, EncoderConfig, Preset, Unstoppable};

#[derive(Debug)]
pub enum EncodeError {
    NoFrames,
    BadFrameSize { expected: usize, got: usize },
    Webpx(String),
    Decode(String),
    Sew(SewError),
    /// No (quality, fps, content-size) ladder combination fits the
    /// byte budget even at minimum quality. Caller falls back to
    /// `enforce_not_broken` truncation, mirroring `cv_to_webp`.
    NoFit,
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EncodeError::NoFrames => write!(f, "no frames to encode"),
            EncodeError::BadFrameSize { expected, got } => {
                write!(f, "frame is {got} bytes, expected {expected} (RGBA {expected})")
            }
            EncodeError::Webpx(e) => write!(f, "libwebp encode: {e}"),
            EncodeError::Decode(e) => write!(f, "decode: {e}"),
            EncodeError::Sew(e) => write!(f, "sew: {e}"),
            EncodeError::NoFit => write!(f, "no ladder combination fits the byte budget"),
        }
    }
}

impl std::error::Error for EncodeError {}

impl From<SewError> for EncodeError {
    fn from(e: SewError) -> Self {
        EncodeError::Sew(e)
    }
}

pub type Result<T> = std::result::Result<T, EncodeError>;

#[derive(Debug, Clone)]
pub struct EncodeOptions {
    pub fps: u32,
    pub quality: f32,
    /// Parallel chunk count (also bounds rayon tasks). Ignored
    /// beyond frame-count limits; see `split_ranges`.
    pub workers: usize,
    pub loop_count: u32,
}

impl Default for EncodeOptions {
    fn default() -> Self {
        EncodeOptions {
            fps: 15,
            quality: 75.0,
            workers: 4,
            loop_count: 0,
        }
    }
}

/// Split `n` frames into balanced chunk ranges for `workers`
/// parallel segment encoders. Chunks are never of size 1 when
/// n >= 2 (a 1-frame AnimationEncoder finish() produces a still,
/// which the sewer rejects); a would-be size-1 tail chunk is
/// merged into its predecessor, and workers are capped at n/2.
pub fn split_ranges(n: usize, workers: usize) -> Vec<Range<usize>> {
    if n == 0 {
        return Vec::new();
    }
    let workers = workers.max(1).min(if n >= 2 { n / 2 } else { 1 });
    let chunk = n.div_ceil(workers.max(1));
    let mut ranges = Vec::new();
    let mut start = 0;
    while start < n {
        let end = (start + chunk).min(n);
        ranges.push(start..end);
        start = end;
    }
    if ranges.len() > 1 {
        if let Some(last) = ranges.last() {
            if last.end - last.start == 1 {
                let tail = ranges.pop().unwrap();
                ranges.last_mut().unwrap().end = tail.end;
            }
        }
    }
    ranges
}

fn encode_chunk(frames: &[Vec<u8>], width: u32, height: u32, opts: &EncodeOptions) -> Result<Vec<u8>> {
    let durs = distribute_durations(frames.len(), opts.fps);
    let mut enc = AnimationEncoder::with_options(width, height, false, opts.loop_count)
        .map_err(|e| EncodeError::Webpx(e.to_string()))?;
    enc.set_quality(opts.quality);
    enc.set_preset(Preset::Picture);
    let mut ts: i32 = 0;
    for (frame, d) in frames.iter().zip(&durs) {
        enc.add_frame_rgba(frame, ts)
            .map_err(|e| EncodeError::Webpx(e.to_string()))?;
        ts += *d as i32;
    }
    enc.finish(ts).map_err(|e| EncodeError::Webpx(e.to_string()))
}

/// Whether any pixel in the chunk goes from visible (a > 0) to
/// fully transparent (a == 0) between consecutive frames — the
/// transition libwebp's delta/blend encoding ghosts (see
/// encode_frames). Early-exits on the first hit.
fn has_vacating_alpha(frames: &[Vec<u8>]) -> bool {
    frames
        .windows(2)
        .any(|w| {
            w[0].chunks_exact(4)
                .zip(w[1].chunks_exact(4))
                .any(|(a, b)| a[3] > 0 && b[3] == 0)
        })
}

/// Per-frame stills wrapped into one animation: every ANMF is a
/// full-canvas overwrite frame, so vacated pixels cannot ghost.
/// Used for chunks with vacating alpha (see encode_frames).
fn encode_chunk_stills(
    frames: &[Vec<u8>],
    width: u32,
    height: u32,
    opts: &EncodeOptions,
) -> Result<Vec<u8>> {
    let config = EncoderConfig::new()
        .quality(opts.quality)
        .preset(Preset::Picture)
        .method(4);
    let mut stills = Vec::with_capacity(frames.len());
    for frame in frames {
        stills.push(
            config
                .encode_rgba(frame, width, height, Unstoppable)
                .map_err(|e| EncodeError::Webpx(e.to_string()))?,
        );
    }
    let durs = distribute_durations(frames.len(), opts.fps);
    let refs: Vec<&[u8]> = stills.iter().map(|s| s.as_slice()).collect();
    wrap_stills(&refs, &durs).map_err(EncodeError::Sew)
}

/// Encode RGBA frames (each `width*height*4` bytes) into one
/// animated WebP. A single frame encodes to a still WebP.
pub fn encode_frames(
    frames: &[Vec<u8>],
    width: u32,
    height: u32,
    opts: &EncodeOptions,
) -> Result<Vec<u8>> {
    if frames.is_empty() {
        return Err(EncodeError::NoFrames);
    }
    let expected = (width * height * 4) as usize;
    for f in frames {
        if f.len() != expected {
            return Err(EncodeError::BadFrameSize {
                expected,
                got: f.len(),
            });
        }
    }
    if opts.fps == 0 {
        return Err(EncodeError::Webpx("fps must be > 0".into()));
    }
    // One frame: AnimationEncoder::finish downgrades to a still,
    // which is exactly the right output.
    if frames.len() == 1 {
        return encode_chunk(frames, width, height, opts);
    }
    let ranges = split_ranges(frames.len(), opts.workers);
    let segments: Vec<Vec<u8>> = ranges
        .par_iter()
        .map(|r| {
            let chunk = &frames[r.clone()];
            // libwebp's animation encoder writes delta subrects
            // with blending; pixels that vacate (opaque ->
            // transparent) outside the subrect keep the previous
            // frame's content — visible ghost trails behind
            // moving transparent objects. The old ffmpeg pipeline
            // incidentally avoided this because its palette
            // frames differ everywhere (full-canvas frames).
            // Chunks with vacating alpha therefore encode as
            // per-frame stills (full-canvas overwrite), at a
            // ~6-8% size cost (M0 measurement); opaque chunks
            // keep the delta path.
            if has_vacating_alpha(chunk) {
                encode_chunk_stills(chunk, width, height, opts)
            } else {
                encode_chunk(chunk, width, height, opts)
            }
        })
        .collect::<Result<Vec<_>>>()?;
    let refs: Vec<&[u8]> = segments.iter().map(|s| s.as_slice()).collect();
    let sewn = sew_segments(&refs)?;
    // Exact total duration for uniform-fps input (no-op if the
    // encoder merged duplicate frames — see rewrite_durations).
    let durs = distribute_durations(frames.len(), opts.fps);
    Ok(rewrite_durations(&sewn, &durs)?)
}

/// The `enforce_full_duration` ladder from neonize's `cv_to_webp`:
/// try `quality` at each (fps, content-size) step, then a binary
/// search down toward `min_quality` within the first step whose
/// floor fits. The first fitting result in ladder order wins —
/// identical selection to the sequential reference algorithm.
/// Returns `NoFit` when nothing fits (caller falls back to
/// not-broken truncation).
///
/// `attempt(quality, fps, content_size)` encodes once (in production
/// a fully-parallel segment encode; the search itself is sequential).
pub fn ladder_search<F>(
    mut attempt: F,
    quality: u32,
    min_quality: u32,
    max_bytes: usize,
    base_fps: u32,
    base_size: u32,
) -> Result<Vec<u8>>
where
    F: FnMut(u32, u32, u32) -> Result<Vec<u8>>,
{
    let fits = |b: &[u8]| b.len() <= max_bytes;
    // Neonize ladder: [(15,512),(12,512),(10,512),(10,448),(8,384)],
    // generalised to the requested starting fps/content size.
    let mut steps: Vec<(u32, u32)> = vec![(base_fps, base_size)];
    for (fps, size) in [
        (12, base_size),
        (10, base_size),
        (10, 448.min(base_size)),
        (8, 384.min(base_size)),
    ] {
        if fps <= base_fps && steps.last() != Some(&(fps, size)) {
            steps.push((fps, size));
        }
    }
    let min_q = min_quality.min(quality);

    let first = attempt(quality, steps[0].0, steps[0].1)?;
    if fits(&first) {
        return Ok(first);
    }
    for (i, (fps, size)) in steps.iter().enumerate() {
        let buf = if i == 0 {
            first.clone()
        } else {
            attempt(quality, *fps, *size)?
        };
        if fits(&buf) {
            return Ok(buf);
        }
        if min_q == quality {
            continue;
        }
        let floor = attempt(min_q, *fps, *size)?;
        if !fits(&floor) {
            continue; // next fps/scale step
        }
        // Highest quality that fits, within the reference's >4 tolerance.
        let (mut best, mut lo, mut hi) = (floor, min_q, quality);
        while hi - lo > 4 {
            let mid = (lo + hi) / 2;
            let buf = attempt(mid, *fps, *size)?;
            if fits(&buf) {
                best = buf;
                lo = mid;
            } else {
                hi = mid;
            }
        }
        return Ok(best);
    }
    Err(EncodeError::NoFit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::riff::WebP;

    #[test]
    fn split_ranges_balanced_and_no_singletons() {
        assert_eq!(split_ranges(0, 4), vec![]);
        assert_eq!(split_ranges(1, 4), vec![0..1]);
        assert_eq!(split_ranges(2, 4), vec![0..2]);
        assert_eq!(split_ranges(60, 4), vec![0..15, 15..30, 30..45, 45..60]);
        assert_eq!(split_ranges(10, 4), vec![0..3, 3..6, 6..10]); // tail 1 merged
        assert_eq!(split_ranges(3, 8), vec![0..3]); // workers capped at n/2
        assert_eq!(split_ranges(61, 4).len(), 4);
        for r in split_ranges(7, 3) {
            assert!(r.end - r.start >= 2);
        }
    }

    fn solid(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
        let mut v = Vec::new();
        for _ in 0..(w * h) {
            v.extend_from_slice(&rgba);
        }
        v
    }

    #[test]
    fn encode_frames_roundtrip() {
        let frames: Vec<Vec<u8>> = (0..6u8)
            .map(|i| solid(16, 16, [i * 40, 128, 255 - i * 40, 255]))
            .collect();
        let opts = EncodeOptions { workers: 2, ..Default::default() };
        let out = encode_frames(&frames, 16, 16, &opts).unwrap();
        let parsed = WebP::parse(&out).unwrap();
        assert!(parsed.is_animated());
        assert_eq!(parsed.anmf_payloads().count(), 6);
        let total: u32 = parsed
            .anmf_payloads()
            .map(|p| crate::riff::FrameHeader::parse(p).unwrap().duration_ms)
            .sum();
        assert_eq!(total, 400); // 6 frames @15fps, exact after redistribution
    }

    #[test]
    fn vacating_alpha_detection() {
        // Opaque -> transparent vacating is detected.
        let a = solid(4, 1, [255, 0, 0, 255]);
        let b = solid(4, 1, [0, 0, 0, 0]);
        assert!(has_vacating_alpha(&[a.clone(), b.clone()]));
        // Reverse (appearing) is not vacating.
        assert!(!has_vacating_alpha(&[b.clone(), a.clone()]));
        // Identical opaque frames: no alpha change.
        assert!(!has_vacating_alpha(&[a.clone(), a]));
        // Semi -> transparent counts as vacating.
        let c = solid(4, 1, [9, 9, 9, 7]);
        assert!(has_vacating_alpha(&[c, b]));
    }

    #[test]
    fn vacating_alpha_chunk_uses_full_canvas_frames() {
        // A band moving right vacates its left columns — the
        // ghost-trail trigger. The chunk must encode as
        // full-canvas overwrite frames, never delta subrects.
        let (w, h) = (32u32, 16u32);
        let mut frames = Vec::new();
        for f in 0..6u32 {
            let mut img = vec![0u8; (w * h * 4) as usize];
            for y in 0..h {
                for x in (f * 2)..(f * 2 + 8) {
                    let i = ((y * w + x) * 4) as usize;
                    img[i] = 200;
                    img[i + 3] = 255;
                }
            }
            frames.push(img);
        }
        assert!(has_vacating_alpha(&frames));
        let opts = EncodeOptions { workers: 1, ..Default::default() };
        let out = encode_frames(&frames, w, h, &opts).unwrap();
        let parsed = WebP::parse(&out).unwrap();
        assert!(parsed.is_animated());
        for payload in parsed.anmf_payloads() {
            let hdr = crate::riff::FrameHeader::parse(payload).unwrap();
            assert_eq!((hdr.width, hdr.height), (w, h), "delta subrect in vacating chunk");
        }
    }

    #[test]
    fn encode_single_frame_is_still() {
        let frames = vec![solid(16, 16, [10, 20, 30, 255])];
        let out = encode_frames(&frames, 16, 16, &EncodeOptions::default()).unwrap();
        let parsed = WebP::parse(&out).unwrap();
        assert!(!parsed.is_animated());
    }

    #[test]
    fn ladder_binary_searches_quality_at_first_fitting_step() {
        use std::cell::RefCell;
        // len = q * fps * size; budget admits q<=52 at 15fps/512.
        let calls = RefCell::new(Vec::new());
        let attempt = |q: u32, fps: u32, size: u32| {
            calls.borrow_mut().push((q, fps, size));
            Ok(vec![0u8; (q * fps * size) as usize])
        };
        let out = ladder_search(attempt, 75, 30, 400_000, 15, 512).unwrap();
        assert!(out.len() <= 400_000);
        let recovered_q = out.len() / (15 * 512);
        assert!((48..=52).contains(&recovered_q), "q~{recovered_q}");
        // Every attempt stayed at the first ladder step.
        assert!(calls.borrow().iter().all(|&(_, f, s)| (f, s) == (15, 512)));
    }

    #[test]
    fn ladder_advances_fps_when_floor_does_not_fit() {
        use std::cell::RefCell;
        // len = 3 * q * fps * size: floor(30)@15fps = 691,200 > 400k,
        // floor(30)@12fps = 552,960 > 400k, floor@10fps fits.
        let calls = RefCell::new(Vec::new());
        let attempt = |q: u32, fps: u32, size: u32| {
            calls.borrow_mut().push((q, fps, size));
            Ok(vec![0u8; (3 * q * fps * size) as usize])
        };
        let out = ladder_search(attempt, 75, 30, 400_000, 15, 512).unwrap();
        assert!(out.len() <= 400_000);
        let fps_seen: Vec<u32> = calls.borrow().iter().map(|c| c.1).collect();
        assert!(fps_seen.contains(&15) && fps_seen.contains(&12) && fps_seen.contains(&10));
        // Steps visited in ladder order (non-decreasing step index).
        let mut last = 15;
        for f in fps_seen {
            assert!(f <= last);
            last = f;
        }
    }

    #[test]
    fn ladder_no_fit_and_first_try_fit() {
        // Impossible budget -> NoFit after exhausting the ladder.
        let attempt = |q: u32, fps: u32, size: u32| Ok(vec![0u8; (q * fps * size) as usize]);
        assert!(matches!(
            ladder_search(attempt, 75, 30, 1_000, 15, 512),
            Err(EncodeError::NoFit)
        ));
        // Fits immediately at requested quality.
        let attempt = |q: u32, fps: u32, size: u32| Ok(vec![0u8; (q * fps * size) as usize]);
        let out = ladder_search(attempt, 75, 30, 10_000_000, 15, 512).unwrap();
        assert_eq!(out.len(), (75 * 15 * 512) as usize);
    }

    #[test]
    fn encode_rejects_bad_input() {
        let opts = EncodeOptions::default();
        assert!(matches!(encode_frames(&[], 16, 16, &opts), Err(EncodeError::NoFrames)));
        let bad = vec![vec![0u8; 10]];
        assert!(matches!(
            encode_frames(&bad, 16, 16, &opts),
            Err(EncodeError::BadFrameSize { .. })
        ));
    }
}
