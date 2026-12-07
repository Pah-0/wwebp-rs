//! Minimal RIFF/WebP container parsing and writing.
//!
//! Std-only by design (M0): we only ever need to *find* chunks, copy
//! `ANMF` payloads verbatim, and emit a clean `VP8X`/`ANIM`/`ANMF`
//! file. No bitstream decoding happens here.

use std::fmt;

#[derive(Debug)]
pub enum RiffError {
    TooShort(usize),
    BadMagic { what: &'static str, got: Vec<u8> },
    Truncated { context: String, needed: usize, available: usize },
    TrailingBytes(usize),
    BadVp8x(usize),
    BadAnim(usize),
    BadAnmfHeader(usize),
}

impl fmt::Display for RiffError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RiffError::TooShort(n) => write!(f, "file too short: {n} bytes (need at least 12)"),
            RiffError::BadMagic { what, got } => {
                write!(f, "bad {what} magic: {:?}", String::from_utf8_lossy(got))
            }
            RiffError::Truncated { context, needed, available } => {
                write!(f, "{context}: need {needed} bytes, only {available} left")
            }
            RiffError::TrailingBytes(n) => write!(f, "{n} trailing byte(s) after last chunk"),
            RiffError::BadVp8x(n) => write!(f, "VP8X chunk must be 10 bytes, got {n}"),
            RiffError::BadAnim(n) => write!(f, "ANIM chunk must be 6 bytes, got {n}"),
            RiffError::BadAnmfHeader(n) => {
                write!(f, "ANMF chunk must be at least 16 bytes, got {n}")
            }
        }
    }
}

impl std::error::Error for RiffError {}

pub type Result<T> = std::result::Result<T, RiffError>;

pub const FOURCC_VP8X: [u8; 4] = *b"VP8X";
pub const FOURCC_ANIM: [u8; 4] = *b"ANIM";
pub const FOURCC_ANMF: [u8; 4] = *b"ANMF";
pub const FOURCC_ALPH: [u8; 4] = *b"ALPH";
pub const FOURCC_VP8_LOSSY: [u8; 4] = *b"VP8 ";
pub const FOURCC_VP8L: [u8; 4] = *b"VP8L";
pub const FOURCC_EXIF: [u8; 4] = *b"EXIF";
pub const FOURCC_XMP: [u8; 4] = *b"XMP ";

/// VP8X feature-flag bits (single byte, MSB-first layout in the spec).
pub const VP8X_FLAG_ICC: u8 = 0x20;
pub const VP8X_FLAG_ALPHA: u8 = 0x10;
pub const VP8X_FLAG_EXIF: u8 = 0x08;
pub const VP8X_FLAG_XMP: u8 = 0x04;
pub const VP8X_FLAG_ANIMATION: u8 = 0x02;

/// ANMF frame-flag bits.
pub const ANMF_FLAG_DO_NOT_DISPOSE: u8 = 0x00;
pub const ANMF_FLAG_DISPOSE: u8 = 0x01;
/// Bit 1 set means "do not blend": the frame replaces the canvas area.
pub const ANMF_FLAG_DO_NOT_BLEND: u8 = 0x02;

fn le24(b: &[u8]) -> u32 {
    b[0] as u32 | (b[1] as u32) << 8 | (b[2] as u32) << 16
}

fn put_le24(out: &mut Vec<u8>, v: u32) {
    out.push((v & 0xff) as u8);
    out.push(((v >> 8) & 0xff) as u8);
    out.push(((v >> 16) & 0xff) as u8);
}

fn le16(b: &[u8]) -> u16 {
    u16::from_le_bytes([b[0], b[1]])
}

/// One RIFF chunk: fourcc + payload (padding byte is *not* stored).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chunk {
    pub fourcc: [u8; 4],
    pub data: Vec<u8>,
}

impl Chunk {
    pub fn new(fourcc: [u8; 4], data: Vec<u8>) -> Self {
        Chunk { fourcc, data }
    }

    pub fn total_len(&self) -> usize {
        8 + self.data.len() + (self.data.len() & 1)
    }

    pub fn write_to(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.fourcc);
        out.extend_from_slice(&(self.data.len() as u32).to_le_bytes());
        out.extend_from_slice(&self.data);
        if self.data.len() & 1 == 1 {
            out.push(0);
        }
    }

    pub fn fourcc_str(&self) -> String {
        String::from_utf8_lossy(&self.fourcc).into_owned()
    }
}

/// Parse a sequence of chunk records (fourcc + le32 size + data + pad)
/// occupying `bytes` exactly.
pub fn parse_chunk_records(bytes: &[u8], context: &str) -> Result<Vec<Chunk>> {
    let mut chunks = Vec::new();
    let mut pos = 0usize;
    while pos < bytes.len() {
        if bytes.len() - pos < 8 {
            return Err(RiffError::TrailingBytes(bytes.len() - pos));
        }
        let mut fourcc = [0u8; 4];
        fourcc.copy_from_slice(&bytes[pos..pos + 4]);
        let size = u32::from_le_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]) as usize;
        let start = pos + 8;
        let end = start.checked_add(size).ok_or_else(|| RiffError::Truncated {
            context: context.to_owned(),
            needed: usize::MAX,
            available: bytes.len() - start,
        })?;
        if end > bytes.len() {
            return Err(RiffError::Truncated {
                context: context.to_owned(),
                needed: size,
                available: bytes.len() - start,
            });
        }
        chunks.push(Chunk {
            fourcc,
            data: bytes[start..end].to_vec(),
        });
        pos = end + (size & 1);
    }
    Ok(chunks)
}

/// A parsed WebP file: ordered top-level chunks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebP {
    pub chunks: Vec<Chunk>,
}

impl WebP {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < 12 {
            return Err(RiffError::TooShort(bytes.len()));
        }
        if &bytes[0..4] != b"RIFF" {
            return Err(RiffError::BadMagic {
                what: "RIFF",
                got: bytes[0..4].to_vec(),
            });
        }
        if &bytes[8..12] != b"WEBP" {
            return Err(RiffError::BadMagic {
                what: "WEBP",
                got: bytes[8..12].to_vec(),
            });
        }
        let riff_size =
            u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
        let end = riff_size.checked_add(8).ok_or(RiffError::TooShort(bytes.len()))?;
        if end > bytes.len() {
            return Err(RiffError::Truncated {
                context: "RIFF header".to_owned(),
                needed: end,
                available: bytes.len(),
            });
        }
        if end < bytes.len() {
            // Strict: the RIFF size must cover the whole file. Trailing
            // junk is exactly what strict sticker validators reject.
            return Err(RiffError::TrailingBytes(bytes.len() - end));
        }
        let chunks = parse_chunk_records(&bytes[12..end], "WebP chunk")?;
        Ok(WebP { chunks })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(b"WEBP");
        for c in &self.chunks {
            c.write_to(&mut body);
        }
        let mut out = Vec::with_capacity(8 + body.len());
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&body);
        out
    }

    pub fn chunk(&self, fourcc: [u8; 4]) -> Option<&Chunk> {
        self.chunks.iter().find(|c| c.fourcc == fourcc)
    }

    pub fn chunks_of(&self, fourcc: [u8; 4]) -> impl Iterator<Item = &Chunk> {
        self.chunks.iter().filter(move |c| c.fourcc == fourcc)
    }

    pub fn vp8x(&self) -> Result<Option<Vp8x>> {
        match self.chunk(FOURCC_VP8X) {
            Some(c) => Ok(Some(Vp8x::parse(&c.data)?)),
            None => Ok(None),
        }
    }

    pub fn anim(&self) -> Result<Option<Anim>> {
        match self.chunk(FOURCC_ANIM) {
            Some(c) => Ok(Some(Anim::parse(&c.data)?)),
            None => Ok(None),
        }
    }

    /// Raw `ANMF` payloads (16-byte frame header + sub-chunk records),
    /// in file order. These are copied verbatim when sewing.
    pub fn anmf_payloads(&self) -> impl Iterator<Item = &[u8]> {
        self.chunks_of(FOURCC_ANMF).map(|c| c.data.as_slice())
    }

    pub fn is_animated(&self) -> bool {
        self.chunk(FOURCC_ANIM).is_some() && self.chunk(FOURCC_ANMF).is_some()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Vp8x {
    pub flags: u8,
    pub width: u32,
    pub height: u32,
}

impl Vp8x {
    pub fn parse(data: &[u8]) -> Result<Self> {
        if data.len() != 10 {
            return Err(RiffError::BadVp8x(data.len()));
        }
        Ok(Vp8x {
            flags: data[0],
            width: le24(&data[4..7]) + 1,
            height: le24(&data[7..10]) + 1,
        })
    }

    pub fn to_chunk_data(&self) -> Vec<u8> {
        let mut v = Vec::with_capacity(10);
        v.push(self.flags);
        v.extend_from_slice(&[0, 0, 0]);
        put_le24(&mut v, self.width - 1);
        put_le24(&mut v, self.height - 1);
        v
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Anim {
    /// Background colour, RGBA byte order as stored.
    pub background: [u8; 4],
    pub loop_count: u16,
}

impl Anim {
    pub fn parse(data: &[u8]) -> Result<Self> {
        if data.len() != 6 {
            return Err(RiffError::BadAnim(data.len()));
        }
        Ok(Anim {
            background: [data[0], data[1], data[2], data[3]],
            loop_count: le16(&data[4..6]),
        })
    }

    pub fn to_chunk_data(&self) -> Vec<u8> {
        let mut v = Vec::with_capacity(6);
        v.extend_from_slice(&self.background);
        v.extend_from_slice(&self.loop_count.to_le_bytes());
        v
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameHeader {
    pub x_div2: u32,
    pub y_div2: u32,
    pub width: u32,
    pub height: u32,
    pub duration_ms: u32,
    pub flags: u8,
}

impl FrameHeader {
    pub fn parse(data: &[u8]) -> Result<Self> {
        if data.len() < 16 {
            return Err(RiffError::BadAnmfHeader(data.len()));
        }
        Ok(FrameHeader {
            x_div2: le24(&data[0..3]),
            y_div2: le24(&data[3..6]),
            width: le24(&data[6..9]) + 1,
            height: le24(&data[9..12]) + 1,
            duration_ms: le24(&data[12..15]),
            flags: data[15],
        })
    }

    pub fn to_bytes(&self) -> [u8; 16] {
        let mut b = [0u8; 16];
        b[0..3].copy_from_slice(&self.x_div2.to_le_bytes()[0..3]);
        b[3..6].copy_from_slice(&self.y_div2.to_le_bytes()[0..3]);
        b[6..9].copy_from_slice(&(self.width - 1).to_le_bytes()[0..3]);
        b[9..12].copy_from_slice(&(self.height - 1).to_le_bytes()[0..3]);
        b[12..15].copy_from_slice(&self.duration_ms.to_le_bytes()[0..3]);
        b[15] = self.flags;
        b
    }

    /// Parse the sub-chunk records (`ALPH`/`VP8 `/`VP8L`) of an ANMF payload.
    pub fn subchunks(anmf_data: &[u8]) -> Result<Vec<Chunk>> {
        if anmf_data.len() < 16 {
            return Err(RiffError::BadAnmfHeader(anmf_data.len()));
        }
        parse_chunk_records(&anmf_data[16..], "ANMF sub-chunk")
    }
}

/// Build an ANMF payload from a frame header + sub-chunk records.
pub fn build_anmf(header: &FrameHeader, subchunks: &[Chunk]) -> Vec<u8> {
    let mut v = header.to_bytes().to_vec();
    for c in subchunks {
        c.write_to(&mut v);
    }
    v
}

/// Dimensions of a lossy VP8 keyframe bitstream (actual width/height).
pub fn vp8_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 10 || data[3..6] != [0x9d, 0x01, 0x2a] {
        return None;
    }
    let frame_tag = le24(&data[0..3]);
    if frame_tag & 1 != 0 {
        return None; // not a keyframe
    }
    let w = le16(&data[6..8]) as u32 & 0x3fff;
    let h = le16(&data[8..10]) as u32 & 0x3fff;
    Some((w, h))
}

/// Dimensions of a lossless VP8L bitstream (actual width/height).
pub fn vp8l_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 5 || data[0] != 0x2f {
        return None;
    }
    let v = u32::from_le_bytes([data[1], data[2], data[3], data[4]]);
    Some(((v & 0x3fff) + 1, ((v >> 14) & 0x3fff) + 1))
}

/// Whether a VP8L bitstream declares an alpha channel.
pub fn vp8l_has_alpha(data: &[u8]) -> bool {
    if data.len() < 5 || data[0] != 0x2f {
        return false;
    }
    let v = u32::from_le_bytes([data[1], data[2], data[3], data[4]]);
    (v >> 28) & 1 == 1
}

/// Pixel dimensions of a still WebP: VP8X canvas if present, else the
/// frame dimensions parsed out of the `VP8 `/`VP8L` bitstream.
pub fn still_dimensions(webp: &WebP) -> Result<Option<(u32, u32)>> {
    if let Some(vp8x) = webp.vp8x()? {
        return Ok(Some((vp8x.width, vp8x.height)));
    }
    if let Some(c) = webp.chunk(FOURCC_VP8_LOSSY) {
        return Ok(vp8_dimensions(&c.data));
    }
    if let Some(c) = webp.chunk(FOURCC_VP8L) {
        return Ok(vp8l_dimensions(&c.data));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_anim() -> Vec<u8> {
        let mut chunks = vec![
            Chunk::new(
                FOURCC_VP8X,
                Vp8x { flags: 0x12, width: 4, height: 2 }.to_chunk_data(),
            ),
            Chunk::new(
                FOURCC_ANIM,
                Anim { background: [0, 0, 0, 0], loop_count: 0 }.to_chunk_data(),
            ),
        ];
        // Frame 1: odd payload (9 bytes) + VP8 sub-chunk.
        let hdr = FrameHeader {
            x_div2: 0,
            y_div2: 0,
            width: 4,
            height: 2,
            duration_ms: 100,
            flags: ANMF_FLAG_DO_NOT_BLEND,
        };
        let anmf = build_anmf(
            &hdr,
            &[Chunk::new(FOURCC_VP8_LOSSY, vec![1, 2, 3, 4, 5, 6, 7, 8, 9])],
        );
        chunks.push(Chunk::new(FOURCC_ANMF, anmf));
        // Frame 2: ALPH + VP8, even payloads.
        let hdr2 = FrameHeader { duration_ms: 67, width: 4, height: 1, y_div2: 0, ..hdr };
        let anmf2 = build_anmf(
            &hdr2,
            &[
                Chunk::new(FOURCC_ALPH, vec![9; 10]),
                Chunk::new(FOURCC_VP8_LOSSY, vec![7; 8]),
            ],
        );
        chunks.push(Chunk::new(FOURCC_ANMF, anmf2));
        WebP { chunks }.to_bytes()
    }

    #[test]
    fn roundtrip_parse_and_write() {
        let bytes = sample_anim();
        let parsed = WebP::parse(&bytes).unwrap();
        assert_eq!(parsed.to_bytes(), bytes);
        let vp8x = parsed.vp8x().unwrap().unwrap();
        assert_eq!((vp8x.width, vp8x.height, vp8x.flags), (4, 2, 0x12));
        let anim = parsed.anim().unwrap().unwrap();
        assert_eq!(anim.loop_count, 0);
        let frames: Vec<_> = parsed.anmf_payloads().collect();
        assert_eq!(frames.len(), 2);
        let h0 = FrameHeader::parse(frames[0]).unwrap();
        assert_eq!((h0.width, h0.height, h0.duration_ms), (4, 2, 100));
        let subs = FrameHeader::subchunks(frames[1]).unwrap();
        assert_eq!(subs.len(), 2);
        assert_eq!(subs[0].fourcc, FOURCC_ALPH);
    }

    #[test]
    fn rejects_garbage() {
        assert!(WebP::parse(b"nope").is_err());
        assert!(WebP::parse(b"RIFF\x04\x00\x00\x00WEBPextra").is_err());
    }

    #[test]
    fn vp8_and_vp8l_dimensions() {
        // VP8 keyframe header: tag(3) magic(3) w(2) h(2), scale bits 0.
        let mut vp8 = vec![0u8; 10];
        vp8[3..6].copy_from_slice(&[0x9d, 0x01, 0x2a]);
        vp8[6..8].copy_from_slice(&512u16.to_le_bytes());
        vp8[8..10].copy_from_slice(&288u16.to_le_bytes());
        assert_eq!(vp8_dimensions(&vp8), Some((512, 288)));
        // VP8L: 0x2f then (h-1)<<14 | (w-1), alpha bit at 28.
        let v: u32 = (511) | (287 << 14) | (1 << 28);
        let mut vp8l = vec![0x2f];
        vp8l.extend_from_slice(&v.to_le_bytes());
        assert_eq!(vp8l_dimensions(&vp8l), Some((512, 288)));
        assert!(vp8l_has_alpha(&vp8l));
    }
}
