//! Sewing segment WebPs into one animation, and wrapping still WebPs
//! as animation frames — the core M0 spike (see PLAN.md "Key insight").
//!
//! Sewing copies `ANMF` payloads verbatim under the first segment's
//! `VP8X`/`ANIM` header, stripping metadata chunks (ICCP/EXIF/XMP)
//! for WhatsApp-validator hygiene. Frame offsets/durations/sub-rects
//! are per-frame and carry over unchanged.

use crate::riff::{
    build_anmf, still_dimensions, vp8l_has_alpha, Anim, Chunk, FrameHeader, RiffError, WebP,
    Vp8x, ANMF_FLAG_DO_NOT_BLEND, FOURCC_ALPH, FOURCC_ANIM, FOURCC_ANMF, FOURCC_VP8_LOSSY,
    FOURCC_EXIF, FOURCC_VP8L, FOURCC_VP8X, FOURCC_XMP, VP8X_FLAG_ALPHA,
    VP8X_FLAG_ANIMATION, VP8X_FLAG_EXIF,
};
use std::fmt;

type Result<T> = std::result::Result<T, SewError>;

#[derive(Debug)]
pub enum SewError {
    Riff(RiffError),
    NoSegments,
    SegmentMissingVp8x { segment: usize },
    SegmentNotAnimated { segment: usize },
    SegmentMissingAnim { segment: usize },
    CanvasMismatch { segment: usize, expected: (u32, u32), got: (u32, u32) },
    StillIsAnimated,
    MissingVp8x,
    StillMissingBitstream,
    StillDimensionsUnknown,
    StillCanvasMismatch { expected: (u32, u32), got: (u32, u32) },
    CountMismatch { stills: usize, durations: usize },
    NoFrames,
}

impl fmt::Display for SewError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SewError::Riff(e) => write!(f, "{e}"),
            SewError::NoSegments => write!(f, "no segments given"),
            SewError::SegmentMissingVp8x { segment } => {
                write!(f, "segment {segment} has no VP8X chunk")
            }
            SewError::SegmentNotAnimated { segment } => {
                write!(f, "segment {segment} is not animated (no ANIM/ANMF)")
            }
            SewError::SegmentMissingAnim { segment } => {
                write!(f, "segment {segment} has ANMF but no ANIM chunk")
            }
            SewError::CanvasMismatch { segment, expected, got } => write!(
                f,
                "segment {segment} canvas {0}x{1} != first segment {2}x{3}",
                got.0, got.1, expected.0, expected.1
            ),
            SewError::StillIsAnimated => {
                write!(f, "input is an animated WebP; use sew for segments")
            }
            SewError::MissingVp8x => {
                write!(f, "animated WebP without VP8X chunk")
            }
            SewError::StillMissingBitstream => {
                write!(f, "still WebP has no VP8 /VP8L chunk")
            }
            SewError::StillDimensionsUnknown => {
                write!(f, "cannot determine still dimensions")
            }
            SewError::StillCanvasMismatch { expected, got } => write!(
                f,
                "still dimensions {0}x{1} != canvas {2}x{3}",
                got.0, got.1, expected.0, expected.1
            ),
            SewError::CountMismatch { stills, durations } => write!(
                f,
                "{stills} still(s) but {durations} duration(s)"
            ),
            SewError::NoFrames => write!(f, "no frames"),
        }
    }
}

impl std::error::Error for SewError {}

impl From<RiffError> for SewError {
    fn from(e: RiffError) -> Self {
        SewError::Riff(e)
    }
}

/// Sew animated segment WebPs (in timeline order) into one WebP.
///
/// `VP8X` (canvas) and `ANIM` (background/loop) come from segment 1;
/// ICC/EXIF/XMP feature bits are cleared and such chunks dropped.
pub fn sew_segments(segments: &[&[u8]]) -> Result<Vec<u8>> {
    if segments.is_empty() {
        return Err(SewError::NoSegments);
    }
    let mut canvas: Option<(u32, u32)> = None;
    let mut first_vp8x: Option<Vp8x> = None;
    let mut first_anim: Option<Anim> = None;
    let mut out_anmfs: Vec<Vec<u8>> = Vec::new();
    let mut any_alpha = false;

    for (i, seg) in segments.iter().enumerate() {
        let parsed = WebP::parse(seg)?;
        let vp8x = parsed
            .vp8x()?
            .ok_or(SewError::SegmentMissingVp8x { segment: i + 1 })?;
        let seg_canvas = (vp8x.width, vp8x.height);
        match canvas {
            None => {
                canvas = Some(seg_canvas);
                first_vp8x = Some(vp8x);
            }
            Some(expected) if expected != seg_canvas => {
                return Err(SewError::CanvasMismatch {
                    segment: i + 1,
                    expected,
                    got: seg_canvas,
                });
            }
            _ => {}
        }
        if vp8x.flags & VP8X_FLAG_ANIMATION == 0 || !parsed.is_animated() {
            if parsed.chunk(FOURCC_ANIM).is_none() && parsed.chunk(FOURCC_ANMF).is_some() {
                return Err(SewError::SegmentMissingAnim { segment: i + 1 });
            }
            return Err(SewError::SegmentNotAnimated { segment: i + 1 });
        }
        if i == 0 {
            first_anim = parsed.anim()?.or(Some(Anim {
                background: [0, 0, 0, 0],
                loop_count: 0,
            }));
        }
        if vp8x.flags & VP8X_FLAG_ALPHA != 0 {
            any_alpha = true;
        }
        for payload in parsed.anmf_payloads() {
            // Record alpha presence from sub-chunks too: a segment
            // muxer may have left the VP8X alpha bit unset.
            if !any_alpha {
                if let Ok(subs) = FrameHeader::subchunks(payload) {
                    if subs.iter().any(|c| c.fourcc == FOURCC_ALPH) {
                        any_alpha = true;
                    }
                }
            }
            out_anmfs.push(payload.to_vec());
        }
    }

    if out_anmfs.is_empty() {
        return Err(SewError::NoFrames);
    }
    let vp8x0 = first_vp8x.unwrap();
    let mut flags = VP8X_FLAG_ANIMATION;
    if any_alpha {
        flags |= VP8X_FLAG_ALPHA;
    }
    let _ = vp8x0.flags; // ICC/EXIF/XMP intentionally dropped.
    let out = WebP {
        chunks: {
            let mut v = vec![
                Chunk::new(
                    FOURCC_VP8X,
                    Vp8x {
                        flags,
                        width: vp8x0.width,
                        height: vp8x0.height,
                    }
                    .to_chunk_data(),
                ),
                Chunk::new(FOURCC_ANIM, first_anim.unwrap().to_chunk_data()),
            ];
            v.extend(
                out_anmfs
                    .into_iter()
                    .map(|data| Chunk::new(FOURCC_ANMF, data)),
            );
            v
        },
    };
    Ok(out.to_bytes())
}

/// Extract the frame sub-chunk records (`ALPH`? + `VP8 `/`VP8L`) from a
/// still WebP, plus its dimensions. Extended stills contribute their
/// `ALPH` chunk ahead of the image chunk, matching ANMF layout.
fn still_frame_parts(still: &[u8]) -> Result<(u32, u32, Vec<Chunk>, bool)> {
    let parsed = WebP::parse(still)?;
    if parsed.is_animated() {
        return Err(SewError::StillIsAnimated);
    }
    let dims = still_dimensions(&parsed)?.ok_or(SewError::StillDimensionsUnknown)?;
    let mut has_alpha = false;
    let mut subs: Vec<Chunk> = Vec::new();
    if let Some(alph) = parsed.chunk(FOURCC_ALPH) {
        subs.push(alph.clone());
        has_alpha = true;
    }
    if let Some(c) = parsed.chunk(FOURCC_VP8_LOSSY) {
        subs.push(c.clone());
    } else if let Some(c) = parsed.chunk(FOURCC_VP8L) {
        if vp8l_has_alpha(&c.data) {
            has_alpha = true;
        }
        subs.push(c.clone());
    } else {
        return Err(SewError::StillMissingBitstream);
    }
    Ok((dims.0, dims.1, subs, has_alpha))
}

/// Wrap one still WebP as a full-canvas ANMF payload with the given
/// duration. Full frames replace the canvas (`DO_NOT_BLEND`), which
/// is exactly what segment encoders emit for opaque first frames.
pub fn wrap_still(still: &[u8], duration_ms: u32) -> Result<Vec<u8>> {
    wrap_still_with_flags(still, duration_ms, ANMF_FLAG_DO_NOT_BLEND)
}

pub fn wrap_still_with_flags(
    still: &[u8],
    duration_ms: u32,
    flags: u8,
) -> Result<Vec<u8>> {
    let (w, h, subs, _) = still_frame_parts(still)?;
    let header = FrameHeader {
        x_div2: 0,
        y_div2: 0,
        width: w,
        height: h,
        duration_ms,
        flags,
    };
    Ok(build_anmf(&header, &subs))
}

/// Build a complete animated WebP from still WebPs (per-frame mode).
/// All stills must share dimensions. Background is transparent black,
/// loop count 0 (infinite), matching sticker expectations.
pub fn wrap_stills(stills: &[&[u8]], durations_ms: &[u32]) -> Result<Vec<u8>> {
    if stills.len() != durations_ms.len() {
        return Err(SewError::CountMismatch {
            stills: stills.len(),
            durations: durations_ms.len(),
        });
    }
    if stills.is_empty() {
        return Err(SewError::NoFrames);
    }
    let mut canvas: Option<(u32, u32)> = None;
    let mut any_alpha = false;
    let mut anmfs: Vec<Vec<u8>> = Vec::with_capacity(stills.len());
    for (still, dur) in stills.iter().zip(durations_ms) {
        let (w, h, subs, has_alpha) = still_frame_parts(still)?;
        match canvas {
            None => canvas = Some((w, h)),
            Some(expected) if expected != (w, h) => {
                return Err(SewError::StillCanvasMismatch {
                    expected,
                    got: (w, h),
                });
            }
            _ => {}
        }
        any_alpha |= has_alpha;
        let header = FrameHeader {
            x_div2: 0,
            y_div2: 0,
            width: w,
            height: h,
            duration_ms: *dur,
            flags: ANMF_FLAG_DO_NOT_BLEND,
        };
        anmfs.push(build_anmf(&header, &subs));
    }
    let (width, height) = canvas.unwrap();
    let mut flags = VP8X_FLAG_ANIMATION;
    if any_alpha {
        flags |= VP8X_FLAG_ALPHA;
    }
    let out = WebP {
        chunks: {
            let mut v = vec![
                Chunk::new(
                    FOURCC_VP8X,
                    Vp8x { flags, width, height }.to_chunk_data(),
                ),
                Chunk::new(
                    FOURCC_ANIM,
                    Anim { background: [0, 0, 0, 0], loop_count: 0 }.to_chunk_data(),
                ),
            ];
            v.extend(anmfs.into_iter().map(|d| Chunk::new(FOURCC_ANMF, d)));
            v
        },
    };
    Ok(out.to_bytes())
}

/// Extract the EXIF chunk payload, if present.
pub fn get_exif(webp: &[u8]) -> Result<Option<Vec<u8>>> {
    let parsed = WebP::parse(webp)?;
    Ok(parsed.chunk(FOURCC_EXIF).map(|c| c.data.clone()))
}

/// Insert (or replace) the EXIF chunk of a WebP file, losslessly —
/// no pixel data is touched. This is what lets neonize drop its
/// PIL re-encode EXIF fallback (and the webpmux subprocess):
/// `webpmux -set exif` equivalent, ~8+len bytes overhead.
///
/// - Sets the VP8X EXIF feature flag; preserves all other chunks
///   (an existing EXIF is replaced in place, XMP stays last).
/// - A simple-format still (no VP8X) is upgraded to extended
///   format with dims read from its bitstream.
/// - Empty `exif` removes the chunk and clears the flag.
pub fn set_exif(webp: &[u8], exif: &[u8]) -> Result<Vec<u8>> {
    let mut parsed = WebP::parse(webp)?;
    let removing = exif.is_empty();
    if parsed.chunk(FOURCC_VP8X).is_none() {
        if parsed.is_animated() {
            return Err(SewError::MissingVp8x);
        }
        let (w, h) = still_dimensions(&parsed)?.ok_or(SewError::StillDimensionsUnknown)?;
        let alpha = parsed.chunk(FOURCC_ALPH).is_some()
            || parsed
                .chunk(FOURCC_VP8L)
                .map(|c| vp8l_has_alpha(&c.data))
                .unwrap_or(false);
        let mut flags = 0u8;
        if alpha {
            flags |= VP8X_FLAG_ALPHA;
        }
        if !removing {
            flags |= VP8X_FLAG_EXIF;
        }
        parsed.chunks.insert(
            0,
            Chunk::new(FOURCC_VP8X, Vp8x { flags, width: w, height: h }.to_chunk_data()),
        );
    } else {
        let vp8x_chunk = parsed
            .chunks
            .iter_mut()
            .find(|c| c.fourcc == FOURCC_VP8X)
            .unwrap();
        let _ = Vp8x::parse(&vp8x_chunk.data)?; // validate length
        if removing {
            vp8x_chunk.data[0] &= !VP8X_FLAG_EXIF;
        } else {
            vp8x_chunk.data[0] |= VP8X_FLAG_EXIF;
        }
    }
    let mut insert_at: Option<usize> = None;
    let mut new_chunks: Vec<Chunk> = Vec::with_capacity(parsed.chunks.len() + 1);
    for c in parsed.chunks {
        if c.fourcc == FOURCC_EXIF {
            if insert_at.is_none() {
                insert_at = Some(new_chunks.len());
            }
            continue;
        }
        new_chunks.push(c);
    }
    if !removing {
        let rec = Chunk::new(FOURCC_EXIF, exif.to_vec());
        match insert_at {
            Some(i) => new_chunks.insert(i, rec),
            None => match new_chunks.iter().position(|c| c.fourcc == FOURCC_XMP) {
                Some(pos) => new_chunks.insert(pos, rec),
                None => new_chunks.push(rec),
            },
        }
    }
    parsed.chunks = new_chunks;
    Ok(parsed.to_bytes())
}

/// Truncate an animated WebP to the longest frame-aligned prefix
/// that fits `max_bytes` (`enforce_not_broken` semantics). Frames
/// are delta-encoded against their predecessors only, so a prefix
/// always decodes correctly — cleaner than ffmpeg's `-fs`, which
/// can stop mid-frame. At least one frame is always kept, even if
/// it alone exceeds the budget. Non-animated / already-fitting
/// inputs are returned unchanged.
pub fn truncate_to_budget(webp: &[u8], max_bytes: usize) -> Result<Vec<u8>> {
    let parsed = WebP::parse(webp)?;
    if !parsed.is_animated() || webp.len() <= max_bytes {
        return Ok(webp.to_vec());
    }
    let mut out_chunks: Vec<Chunk> = Vec::new();
    let mut size = 12usize; // RIFF header
    for c in &parsed.chunks {
        if c.fourcc != FOURCC_ANMF {
            out_chunks.push(c.clone());
            size += c.total_len();
        }
    }
    let mut kept = 0usize;
    for c in parsed.chunks_of(FOURCC_ANMF) {
        if kept > 0 && size + c.total_len() > max_bytes {
            break;
        }
        out_chunks.push(c.clone());
        size += c.total_len();
        kept += 1;
    }
    Ok(WebP { chunks: out_chunks }.to_bytes())
}

/// Rewrite the duration fields of every ANMF in an animated WebP,
/// preserving all frame payloads bit-for-bit. Used after sewing so
/// the total duration is exact for the target fps (segments lose
/// ~1ms each to per-segment rounding — see M0-NOTES.md). Returns
/// None (input unchanged) if the frame count doesn't match, which
/// happens when the encoder merged consecutive identical frames:
/// then its own durations are the correct ones to keep.
pub fn rewrite_durations(webp: &[u8], durations_ms: &[u32]) -> Result<Vec<u8>> {
    let mut parsed = WebP::parse(webp)?;
    let count = parsed.anmf_payloads().count();
    if count != durations_ms.len() {
        return Ok(webp.to_vec());
    }
    let mut i = 0;
    for chunk in parsed.chunks.iter_mut() {
        if chunk.fourcc == FOURCC_ANMF {
            let d = durations_ms[i];
            chunk.data[12..15].copy_from_slice(&d.to_le_bytes()[0..3]);
            i += 1;
        }
    }
    Ok(parsed.to_bytes())
}

/// Per-frame durations for `count` frames at `fps`, distributed by
/// cumulative rounding so the total is exact (e.g. 60 frames @15fps
/// sums to 4000ms, individual values alternate 67/66). This mirrors
/// what libwebp does internally and avoids drift (PLAN.md risk list).
pub fn distribute_durations(count: usize, fps: u32) -> Vec<u32> {
    assert!(fps > 0, "fps must be > 0");
    let at = |i: u64| -> u64 { (2000 * i + fps as u64) / (2 * fps as u64) };
    (0..count)
        .map(|i| (at(i as u64 + 1) - at(i as u64)) as u32)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::riff::{VP8X_FLAG_EXIF, VP8X_FLAG_ICC};

    fn segment(frames: u32, w: u32, h: u32, first_dur: u32) -> Vec<u8> {
        let mut chunks = vec![
            Chunk::new(
                FOURCC_VP8X,
                Vp8x { flags: 0x12, width: w, height: h }.to_chunk_data(),
            ),
            Chunk::new(
                FOURCC_ANIM,
                Anim { background: [0, 0, 0, 0], loop_count: 0 }.to_chunk_data(),
            ),
        ];
        for i in 0..frames {
            let hdr = FrameHeader {
                x_div2: 0,
                y_div2: 0,
                width: w,
                height: h,
                duration_ms: first_dur + i,
                flags: ANMF_FLAG_DO_NOT_BLEND,
            };
            let anmf = build_anmf(&hdr, &[Chunk::new(FOURCC_VP8_LOSSY, vec![i as u8; 10])]);
            chunks.push(Chunk::new(FOURCC_ANMF, anmf));
        }
        WebP { chunks }.to_bytes()
    }

    fn still_lossy(w: u32, h: u32) -> Vec<u8> {
        // Simple (non-extended) lossy still with a plausible VP8 header.
        let mut vp8 = vec![0u8; 10];
        vp8[3..6].copy_from_slice(&[0x9d, 0x01, 0x2a]);
        vp8[6..8].copy_from_slice(&(w as u16).to_le_bytes());
        vp8[8..10].copy_from_slice(&(h as u16).to_le_bytes());
        WebP { chunks: vec![Chunk::new(FOURCC_VP8_LOSSY, vp8)] }.to_bytes()
    }

    #[test]
    fn sew_two_segments_verbatim() {
        let a = segment(2, 512, 512, 100);
        let b = segment(3, 512, 512, 200);
        let sewn = sew_segments(&[&a, &b]).unwrap();
        let parsed = WebP::parse(&sewn).unwrap();
        let payloads: Vec<&[u8]> = parsed.anmf_payloads().collect();
        assert_eq!(payloads.len(), 5);
        // Durations/bytes copied through untouched, in order.
        let durs: Vec<u32> = payloads
            .iter()
            .map(|p| FrameHeader::parse(p).unwrap().duration_ms)
            .collect();
        assert_eq!(durs, vec![100, 101, 200, 201, 202]);
        assert_eq!(parsed.to_bytes(), sewn);
        // Re-sewing a sewn file is a no-op fixed point.
        assert_eq!(sew_segments(&[&sewn]).unwrap(), sewn);
    }

    #[test]
    fn sew_rejects_canvas_mismatch_and_stills() {
        let a = segment(1, 512, 512, 100);
        let b = segment(1, 256, 512, 100);
        assert!(matches!(
            sew_segments(&[&a, &b]),
            Err(SewError::CanvasMismatch { segment: 2, .. })
        ));
        let s = still_lossy(512, 512);
        // A simple (non-extended) still has no VP8X at all.
        assert!(matches!(
            sew_segments(&[&s]),
            Err(SewError::SegmentMissingVp8x { segment: 1 })
        ));
        assert!(matches!(
            wrap_still(&a, 100),
            Err(SewError::StillIsAnimated)
        ));
    }

    #[test]
    fn sew_strips_metadata_bits() {
        // Stamp ICC bit + an ICCP chunk onto a segment; ensure dropped.
        let mut seg = WebP::parse(&segment(1, 512, 512, 100)).unwrap();
        seg.chunks[0].data[0] |= VP8X_FLAG_ICC | VP8X_FLAG_EXIF;
        seg.chunks
            .insert(2, Chunk::new(*b"ICCP", vec![1, 2, 3, 4]));
        let sewn = sew_segments(&[&seg.to_bytes()]).unwrap();
        let parsed = WebP::parse(&sewn).unwrap();
        assert!(parsed.chunk(*b"ICCP").is_none());
        assert_eq!(parsed.vp8x().unwrap().unwrap().flags & VP8X_FLAG_ICC, 0);
        assert_eq!(parsed.vp8x().unwrap().unwrap().flags & VP8X_FLAG_EXIF, 0);
    }

    #[test]
    fn wrap_stills_builds_animation() {
        let stills: Vec<Vec<u8>> = (0..3).map(|_| still_lossy(512, 288)).collect();
        let refs: Vec<&[u8]> = stills.iter().map(|s| s.as_slice()).collect();
        let durs = distribute_durations(3, 15);
        let out = wrap_stills(&refs, &durs).unwrap();
        let parsed = WebP::parse(&out).unwrap();
        let vp8x = parsed.vp8x().unwrap().unwrap();
        assert_eq!((vp8x.width, vp8x.height), (512, 288));
        assert_eq!(vp8x.flags & VP8X_FLAG_ANIMATION, VP8X_FLAG_ANIMATION);
        let payloads: Vec<&[u8]> = parsed.anmf_payloads().collect();
        assert_eq!(payloads.len(), 3);
        for (p, d) in payloads.iter().zip(&durs) {
            let h = FrameHeader::parse(p).unwrap();
            assert_eq!(h.duration_ms, *d);
            assert_eq!(h.flags, ANMF_FLAG_DO_NOT_BLEND);
            let subs = FrameHeader::subchunks(p).unwrap();
            assert_eq!(subs[0].fourcc, FOURCC_VP8_LOSSY);
        }
    }

    #[test]
    fn rewrite_durations_fixes_total_and_keeps_payloads() {
        let seg = segment(3, 512, 512, 100); // durations 100,101,102 (sum 303)
        let fixed = rewrite_durations(&seg, &[67, 67, 66]).unwrap();
        let parsed = WebP::parse(&fixed).unwrap();
        let payloads: Vec<&[u8]> = parsed.anmf_payloads().collect();
        let durs: Vec<u32> = payloads
            .iter()
            .map(|p| FrameHeader::parse(p).unwrap().duration_ms)
            .collect();
        assert_eq!(durs, vec![67, 67, 66]);
        // Sub-chunk bytes untouched.
        let orig = WebP::parse(&seg).unwrap();
        for (a, b) in parsed.anmf_payloads().zip(orig.anmf_payloads()) {
            assert_eq!(&a[16..], &b[16..]);
        }
        // Count mismatch (encoder merged duplicates) -> unchanged.
        assert_eq!(rewrite_durations(&seg, &[100]).unwrap(), seg);
    }

    #[test]
    fn set_exif_animated_roundtrip() {
        let seg = segment(2, 512, 512, 100);
        let exif = b"ExifData123"; // 11 bytes -> record 8+11+1 pad
        let out = set_exif(&seg, exif).unwrap();
        assert_eq!(out.len(), seg.len() + 20);
        let parsed = WebP::parse(&out).unwrap();
        let vp8x = parsed.vp8x().unwrap().unwrap();
        assert_eq!(vp8x.flags & VP8X_FLAG_EXIF, VP8X_FLAG_EXIF);
        assert_eq!(get_exif(&out).unwrap().unwrap(), exif);
        // Frame payloads untouched.
        let orig = WebP::parse(&seg).unwrap();
        assert_eq!(
            parsed.anmf_payloads().collect::<Vec<_>>(),
            orig.anmf_payloads().collect::<Vec<_>>()
        );
        // Replace with shorter payload: still exactly one EXIF chunk.
        let out2 = set_exif(&out, b"XY").unwrap();
        let parsed2 = WebP::parse(&out2).unwrap();
        assert_eq!(parsed2.chunks_of(FOURCC_EXIF).count(), 1);
        assert_eq!(get_exif(&out2).unwrap().unwrap(), b"XY");
        // Remove: back to the original bytes.
        assert_eq!(set_exif(&out, b"").unwrap(), seg);
    }

    #[test]
    fn set_exif_upgrades_simple_still() {
        let still = still_lossy(64, 48);
        let out = set_exif(&still, b"XX").unwrap();
        let parsed = WebP::parse(&out).unwrap();
        let vp8x = parsed.vp8x().unwrap().unwrap();
        assert_eq!((vp8x.width, vp8x.height), (64, 48));
        assert_eq!(vp8x.flags, VP8X_FLAG_EXIF);
        let order: Vec<[u8; 4]> = parsed.chunks.iter().map(|c| c.fourcc).collect();
        assert_eq!(order, vec![FOURCC_VP8X, FOURCC_VP8_LOSSY, FOURCC_EXIF]);
        assert_eq!(get_exif(&out).unwrap().unwrap(), b"XX");
    }

    #[test]
    fn truncate_keeps_longest_fitting_prefix() {
        let seg = segment(5, 512, 512, 100);
        let parsed = WebP::parse(&seg).unwrap();
        let recs: Vec<usize> = parsed.chunks_of(FOURCC_ANMF).map(|c| c.total_len()).collect();
        // Budget fitting exactly the first 3 frames.
        let header = seg.len() - recs.iter().sum::<usize>();
        let budget = header + recs[..3].iter().sum::<usize>();
        let truncated = truncate_to_budget(&seg, budget).unwrap();
        assert_eq!(truncated.len(), budget);
        let tp = WebP::parse(&truncated).unwrap();
        assert_eq!(tp.anmf_payloads().count(), 3);
        // Prefix payloads unchanged.
        for (a, b) in tp.anmf_payloads().zip(parsed.anmf_payloads()) {
            assert_eq!(a, b);
        }
        // Already fitting -> unchanged; tiny budget -> still 1 frame.
        assert_eq!(truncate_to_budget(&seg, usize::MAX).unwrap(), seg);
        let one = truncate_to_budget(&seg, 10).unwrap();
        assert_eq!(WebP::parse(&one).unwrap().anmf_payloads().count(), 1);
    }

    #[test]
    fn durations_distribute_exactly() {
        let d = distribute_durations(60, 15);
        assert_eq!(d.iter().sum::<u32>(), 4000);
        assert!(d.iter().all(|&x| x == 66 || x == 67));
        let d10 = distribute_durations(100, 10);
        assert!(d10.iter().all(|&x| x == 100));
        let d12 = distribute_durations(120, 12);
        assert_eq!(d12.iter().sum::<u32>(), 10000);
    }
}
