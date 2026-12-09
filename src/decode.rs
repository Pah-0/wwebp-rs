//! Frame decoding for the encoder.
//!
//! Two backends behind one interface:
//! - **libav** (default when built with the `libav` feature):
//!   direct ffmpeg-next decode — probe, threaded decode, swscale
//!   scale/pad/convert in-process, fps conversion by sample-and-hold
//!   on frame timestamps. No subprocess.
//! - **pipe**: ffmpeg CLI subprocess with the scale/fps/pad filter
//!   chain (the M1 implementation), kept as fallback for builds/dev
//!   boxes without libav headers (`--no-default-features`).
//!
//! Both produce identical frames for constant-frame-rate sources
//! (verified in scripts/m1_parity.sh runs); the pipe remains the
//! reference implementation.

use std::fmt;
use std::process::Command;

#[derive(Debug)]
pub enum DecodeError {
    Spawn(String),
    FfmpegFailed { status: String, stderr: String },
    NoFrames { input: String },
    BadFrameData { bytes: usize, frame_size: usize },
    Libav(String),
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DecodeError::Spawn(e) => write!(f, "cannot run ffmpeg: {e}"),
            DecodeError::FfmpegFailed { status, stderr } => {
                write!(f, "ffmpeg failed ({status}): {}", stderr.trim())
            }
            DecodeError::NoFrames { input } => {
                write!(f, "no frames decoded from {input}")
            }
            DecodeError::BadFrameData { bytes, frame_size } => write!(
                f,
                "decoded {bytes} bytes is not a multiple of frame size {frame_size}"
            ),
            DecodeError::Libav(e) => write!(f, "libav decode: {e}"),
        }
    }
}

impl std::error::Error for DecodeError {}

pub type Result<T> = std::result::Result<T, DecodeError>;

#[derive(Debug, Clone)]
pub struct DecodedFrames {
    pub width: u32,
    pub height: u32,
    pub frames: Vec<Vec<u8>>, // RGBA8, tightly packed, canvas-sized
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodeBackend {
    Auto,
    Libav,
    Pipe,
}

impl DecodeBackend {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "auto" => Some(DecodeBackend::Auto),
            "libav" => Some(DecodeBackend::Libav),
            "pipe" => Some(DecodeBackend::Pipe),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)] // Libav variant unused without the feature
enum Resolved {
    Pipe,
    Libav,
}

/// Stateful decoder: resolves the backend once, then serves
/// (fps, content-size) frame variants. The pipe backend decodes per
/// variant via subprocess; the libav backend re-opens in-process per
/// variant (still no subprocess, and decode is threaded).
pub struct Decoder {
    input: String,
    canvas: u32,
    max_seconds: f64,
    resolved: Resolved,
}

impl Decoder {
    pub fn new(
        input: &str,
        canvas: u32,
        max_seconds: f64,
        backend: DecodeBackend,
    ) -> Result<Self> {
        let resolved = match backend {
            DecodeBackend::Pipe => Resolved::Pipe,
            DecodeBackend::Libav => {
                #[cfg(feature = "libav")]
                {
                    libav_probe(input)?;
                    Resolved::Libav
                }
                #[cfg(not(feature = "libav"))]
                {
                    return Err(DecodeError::Libav(
                        "built without the `libav` feature; rebuild with default features or use --decode pipe"
                            .into(),
                    ));
                }
            }
            DecodeBackend::Auto => {
                #[cfg(feature = "libav")]
                {
                    match libav_probe(input) {
                        Ok(()) => Resolved::Libav,
                        Err(e) => {
                            eprintln!("warning: libav unavailable ({e}); falling back to ffmpeg pipe");
                            Resolved::Pipe
                        }
                    }
                }
                #[cfg(not(feature = "libav"))]
                {
                    Resolved::Pipe
                }
            }
        };
        Ok(Decoder {
            input: input.to_string(),
            canvas,
            max_seconds,
            resolved,
        })
    }

    pub fn frames(&mut self, fps: u32, content_size: u32) -> Result<DecodedFrames> {
        let mut decoded = match self.resolved {
            Resolved::Pipe => decode_via_ffmpeg_pipe(
                &self.input,
                fps,
                content_size,
                self.canvas,
                self.max_seconds,
            ),
            Resolved::Libav => {
                #[cfg(feature = "libav")]
                {
                    decode_libav_frames(&self.input, fps, content_size, self.canvas, self.max_seconds)
                }
                #[cfg(not(feature = "libav"))]
                {
                    unreachable!("resolved Libav only with feature")
                }
            }
        }?;
        binarize_alpha(&mut decoded.frames);
        Ok(decoded)
    }

    pub fn backend_name(&self) -> &'static str {
        match self.resolved {
            Resolved::Pipe => "pipe",
            Resolved::Libav => "libav",
        }
    }
}

/// Decode `input` (any ffmpeg-readable file/pattern) to RGBA frames on
/// a `canvas`×`canvas` transparent pad, content scaled so its long
/// edge is `content_size`, at constant `fps`, first `max_seconds`.
/// This is the reference (pipe) implementation.
pub fn decode_via_ffmpeg_pipe(
    input: &str,
    fps: u32,
    content_size: u32,
    canvas: u32,
    max_seconds: f64,
) -> Result<DecodedFrames> {
    let vf = format!(
        "scale='if(gt(iw,ih),{content_size},-1)':'if(gt(iw,ih),-1,{content_size})',\
         fps={fps},pad={canvas}:{canvas}:-1:-1:color=white@0.0,format=rgba"
    );
    // Same alpha rule as the libav backend: force the libvpx
    // decoder when the stream carries alpha, so the ffmpeg CLI
    // does not silently drop the alpha plane (native vp8/vp9
    // decode ignores it). Best-effort probe: failure just means
    // no forcing, i.e. previous behavior.
    let mut decoder_args: Vec<String> = Vec::new();
    if let Ok(info) = probe_pipe(input) {
        if info.has_alpha {
            match info.codec.as_deref() {
                Some("vp9") => decoder_args = vec!["-c:v".into(), "libvpx-vp9".into()],
                Some("vp8") => decoder_args = vec!["-c:v".into(), "libvpx".into()],
                _ => {}
            }
        }
    }
    let t = format!("{max_seconds}");
    let mut args: Vec<&str> = vec!["-v", "error"];
    args.extend(decoder_args.iter().map(String::as_str));
    args.extend([
        "-i", input, "-vf", &vf, "-t", &t, "-f", "rawvideo", "-pix_fmt", "rgba", "-",
    ]);
    let output = Command::new("ffmpeg")
        .args(&args)
        .output()
        .map_err(|e| DecodeError::Spawn(e.to_string()))?;
    if !output.status.success() {
        return Err(DecodeError::FfmpegFailed {
            status: output.status.to_string(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        });
    }
    let frame_size = (canvas * canvas * 4) as usize;
    let raw = output.stdout;
    if raw.len() % frame_size != 0 {
        return Err(DecodeError::BadFrameData {
            bytes: raw.len(),
            frame_size,
        });
    }
    if raw.is_empty() {
        return Err(DecodeError::NoFrames {
            input: input.to_string(),
        });
    }
    let frames = raw.chunks(frame_size).map(|c| c.to_vec()).collect();
    Ok(DecodedFrames {
        width: canvas,
        height: canvas,
        frames,
    })
}

#[derive(Debug, Clone)]
pub struct ProbeInfo {
    pub duration_seconds: f64,
    pub codec: Option<String>,
    pub width: u32,
    pub height: u32,
    pub has_alpha: bool,
}

/// Probe media metadata (duration/codec/dimensions) without decoding
/// frames. Mirrors what neonize's ffprobe `extract_info` provides
/// for the sticker path, via libav when available.
pub fn probe(input: &str, backend: DecodeBackend) -> Result<ProbeInfo> {
    match backend {
        DecodeBackend::Pipe => probe_pipe(input),
        DecodeBackend::Libav => {
            #[cfg(feature = "libav")]
            {
                probe_libav(input)
            }
            #[cfg(not(feature = "libav"))]
            {
                Err(DecodeError::Libav(
                    "built without the `libav` feature".into(),
                ))
            }
        }
        DecodeBackend::Auto => {
            #[cfg(feature = "libav")]
            {
                match probe_libav(input) {
                    Ok(info) => Ok(info),
                    Err(_) => probe_pipe(input),
                }
            }
            #[cfg(not(feature = "libav"))]
            {
                probe_pipe(input)
            }
        }
    }
}

fn parse_probe_kv(text: &str) -> ProbeInfo {
    let mut info = ProbeInfo {
        duration_seconds: 0.0,
        codec: None,
        width: 0,
        height: 0,
        has_alpha: false,
    };
    for line in text.lines() {
        if let Some((k, v)) = line.split_once('=') {
            match k.trim() {
                "duration" => info.duration_seconds = v.trim().parse().unwrap_or(0.0),
                "codec_name" => info.codec = Some(v.trim().to_string()),
                "alpha_mode" | "TAG:alpha_mode" => info.has_alpha = v.trim() == "1",
                "width" => info.width = v.trim().parse().unwrap_or(0),
                "height" => info.height = v.trim().parse().unwrap_or(0),
                _ => {}
            }
        }
    }
    info
}

fn probe_pipe(input: &str) -> Result<ProbeInfo> {
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=codec_name,width,height:stream_tags=alpha_mode",
            "-show_entries",
            "format=duration",
            "-of",
            "default=noprint_wrappers=1",
            input,
        ])
        .output()
        .map_err(|e| DecodeError::Spawn(e.to_string()))?;
    if !output.status.success() {
        return Err(DecodeError::FfmpegFailed {
            status: output.status.to_string(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        });
    }
    Ok(parse_probe_kv(&String::from_utf8_lossy(&output.stdout)))
}

/// WebM alpha lives in a separate alpha plane that only the
/// libvpx decoders surface; FFmpeg's native vp8/vp9 decoders
/// silently drop it (whole frame becomes opaque). Name of the
/// decoder that preserves alpha for a codec id, if any.
#[cfg(feature = "libav")]
fn alpha_decoder_name(id: ffmpeg_next::codec::Id) -> Option<&'static str> {
    match id {
        ffmpeg_next::codec::Id::VP8 => Some("libvpx"),
        ffmpeg_next::codec::Id::VP9 => Some("libvpx-vp9"),
        _ => None,
    }
}

/// Whether the stream carries an alpha channel. Matroska/WebM
/// exposes it as the `alpha_mode` stream tag (TrackEntry
/// AlphaMode element; ffmpeg's muxer writes it whenever the
/// encoded stream has alpha).
#[cfg(feature = "libav")]
fn stream_has_alpha(stream: &ffmpeg_next::format::stream::Stream) -> bool {
    stream.metadata().get("alpha_mode").as_deref() == Some("1")
}

#[cfg(feature = "libav")]
fn probe_libav(input: &str) -> Result<ProbeInfo> {
    use ffmpeg_next as ff;
    libav_init();
    let err = |e: String| DecodeError::Libav(e);
    let ictx = ff::format::input(input).map_err(|e| err(e.to_string()))?;
    let stream = ictx
        .streams()
        .best(ff::media::Type::Video)
        .ok_or_else(|| err(format!("no video stream in {input}")))?;
    // Container duration (microseconds), falling back to stream
    // duration in stream time_base. Same source ffprobe reports.
    let tb = stream.time_base();
    let duration_seconds = {
        let d = ictx.duration();
        if d != ff::ffi::AV_NOPTS_VALUE {
            d as f64 / ff::ffi::AV_TIME_BASE as f64
        } else if stream.duration() != ff::ffi::AV_NOPTS_VALUE {
            let sd = stream.duration();
            if tb.denominator() != 0 {
                sd as f64 * tb.numerator() as f64 / tb.denominator() as f64
            } else {
                0.0
            }
        } else {
            0.0
        }
    };
    let params = stream.parameters();
    let codec = ff::codec::decoder::find(params.id()).map(|c| c.name().to_string());
    let ctx = ff::codec::context::Context::from_parameters(params)
        .map_err(|e| err(e.to_string()))?;
    let dec = ctx
        .decoder()
        .video()
        .map_err(|e| err(e.to_string()))?;
    Ok(ProbeInfo {
        duration_seconds,
        codec,
        width: dec.width(),
        height: dec.height(),
        has_alpha: stream_has_alpha(&stream),
    })
}

/// Content dimensions after scaling the long edge to `size`
/// (nearest-integer rounding, matching ffmpeg's scale `-1`).
pub fn content_dims(src_w: u32, src_h: u32, size: u32) -> (u32, u32) {
    let round = |a: u32, b: u32, c: u32| -> u32 { ((a as u64 * b as u64 + c as u64 / 2) / c as u64) as u32 };
    if src_w >= src_h {
        (size, round(size, src_h, src_w).max(1))
    } else {
        (round(size, src_w, src_h).max(1), size)
    }
}

#[cfg(feature = "libav")]
fn libav_init() {
    use std::sync::Once;
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        let _ = ffmpeg_next::init();
    });
}

#[cfg(feature = "libav")]
fn libav_probe(input: &str) -> Result<()> {
    use ffmpeg_next as ff;
    libav_init();
    let ictx = ff::format::input(input).map_err(|e| DecodeError::Libav(e.to_string()))?;
    let stream = ictx
        .streams()
        .best(ff::media::Type::Video)
        .ok_or_else(|| DecodeError::Libav(format!("no video stream in {input}")))?;
    let ctx = ff::codec::context::Context::from_parameters(stream.parameters())
        .map_err(|e| DecodeError::Libav(e.to_string()))?;
    let _dec = ctx
        .decoder()
        .video()
        .map_err(|e| DecodeError::Libav(e.to_string()))?;
    Ok(())
}

#[cfg(feature = "libav")]
struct FpsMixer {
    fps: u32,
    content_size: u32,
    canvas: u32,
    max_seconds: f64,
    tb_num: i64,
    tb_den: i64,
    first_ticks: Option<i64>,
    last_rel_ticks: Option<i64>,
    last_interval_ticks: i64,
    src_index: u64,
    next_slot: i64,
    held: Option<ffmpeg_next::frame::Video>,
    held_slot: i64,
    held_converted: Option<Vec<u8>>,
    scaler: Option<ffmpeg_next::software::scaling::Context>,
    scaler_key: Option<(i32, u32, u32, u32, u32)>,
    out: Vec<Vec<u8>>,
}

#[cfg(feature = "libav")]
impl FpsMixer {
    fn new(fps: u32, content_size: u32, canvas: u32, max_seconds: f64, tb_num: i64, tb_den: i64) -> Self {
        FpsMixer {
            fps,
            content_size,
            canvas,
            max_seconds,
            tb_num,
            tb_den,
            first_ticks: None,
            last_rel_ticks: None,
            last_interval_ticks: 0,
            src_index: 0,
            next_slot: 0,
            held: None,
            held_slot: 0,
            held_converted: None,
            scaler: None,
            scaler_key: None,
            out: Vec::new(),
        }
    }

    fn slot_time(&self, slot: i64) -> f64 {
        slot as f64 / self.fps.max(1) as f64
    }

    fn held_canvas(&mut self) -> Result<Vec<u8>> {
        if self.held_converted.is_none() {
            let frame = self.held.take().expect("held");
            let conv = convert_frame(
                &frame,
                self.content_size,
                self.canvas,
                &mut self.scaler,
                &mut self.scaler_key,
            );
            self.held = Some(frame);
            self.held_converted = Some(conv?);
        }
        Ok(self.held_converted.as_ref().unwrap().clone())
    }

    /// Feed one decoded frame. Slot semantics mirror ffmpeg's fps
    /// filter: slot = round-half-up(pts * fps); output slot k is the
    /// last source frame rounding to k, or the previous frame when
    /// no source frame rounds to k (duplication), emitted once a
    /// later slot arrives.
    fn on_frame(
        &mut self,
        frame: &ffmpeg_next::frame::Video,
        fallback_step: f64,
    ) -> Result<()> {
        // Slot arithmetic is exact rational integer math on pts
        // ticks: float seconds mis-round .5 boundaries (e.g.
        // 31/30s * 15 = 15.499999999999998 in f64, slot 16 in exact).
        let tb_secs = if self.tb_den > 0 {
            self.tb_num as f64 / self.tb_den as f64
        } else {
            0.0
        };
        let ticks: i64 = match frame.pts() {
            Some(p) => p,
            None if tb_secs > 0.0 => {
                (self.src_index as f64 * fallback_step / tb_secs).round() as i64
            }
            None => self.src_index as i64,
        };
        self.src_index += 1;
        let first = *self.first_ticks.get_or_insert(ticks);
        let rel = (ticks - first).max(0);
        self.last_interval_ticks = match self.last_rel_ticks {
            Some(prev) if rel > prev => rel - prev,
            _ if tb_secs > 0.0 => (fallback_step / tb_secs).round() as i64,
            _ => 0,
        };
        self.last_rel_ticks = Some(rel);
        let slot = if self.tb_den > 0 && self.tb_num > 0 {
            ((2 * rel as i128 * self.tb_num as i128 * self.fps.max(1) as i128
                + self.tb_den as i128)
                / (2 * self.tb_den as i128)) as i64
        } else {
            (rel as f64 * tb_secs * self.fps.max(1) as f64 + 0.5).floor() as i64
        };
        if self.held.is_none() {
            self.held = Some(frame.clone());
            self.held_slot = slot;
            return Ok(());
        }
        if slot <= self.held_slot {
            // Same slot (or defensive out-of-order): last frame wins.
            self.held = Some(frame.clone());
            self.held_converted = None;
            return Ok(());
        }
        while self.next_slot < slot && self.slot_time(self.next_slot) < self.max_seconds {
            let c = self.held_canvas()?;
            self.out.push(c);
            self.next_slot += 1;
        }
        self.held = Some(frame.clone());
        self.held_slot = slot;
        self.held_converted = None;
        Ok(())
    }

    /// EOF: emit the final held frame for its slot, unless that
    /// slot starts at/after the stream end (last pts + interval) —
    /// matching the fps filter's flush (e.g. 30->15 fps drops the
    /// frame rounding to slot 60 at exactly t=duration).
    fn finish(&mut self) -> Result<()> {
        if self.held.is_none() {
            return Ok(());
        }
        let eof_ticks = self.last_rel_ticks.unwrap_or(0) + self.last_interval_ticks;
        let (tb_num, tb_den, fps) = (self.tb_num, self.tb_den, self.fps.max(1));
        while self.next_slot <= self.held_slot
            && self.slot_time(self.next_slot) < self.max_seconds
        {
            // slot/fps < eof_ticks * tb_num/tb_den, in integers
            let lhs = self.next_slot as i128 * tb_den as i128;
            let rhs = fps as i128 * eof_ticks as i128 * tb_num as i128;
            if tb_den > 0 && lhs >= rhs {
                break;
            }
            let c = self.held_canvas()?;
            self.out.push(c);
            self.next_slot += 1;
        }
        Ok(())
    }

    fn beyond_budget(&self) -> bool {
        self.slot_time(self.next_slot) >= self.max_seconds
    }
}

#[cfg(feature = "libav")]
fn decode_libav_frames(
    input: &str,
    fps: u32,
    content_size: u32,
    canvas: u32,
    max_seconds: f64,
) -> Result<DecodedFrames> {
    use ffmpeg_next as ff;
    libav_init();
    let err = |e: String| DecodeError::Libav(e);

    let mut ictx = ff::format::input(input).map_err(|e| err(e.to_string()))?;
    let stream = ictx
        .streams()
        .best(ff::media::Type::Video)
        .ok_or_else(|| err(format!("no video stream in {input}")))?;
    let vindex = stream.index();
    let tb = stream.time_base();
    let avg_fps = stream.avg_frame_rate();
    let fallback_step = if avg_fps.denominator() != 0 && avg_fps.numerator() != 0 {
        avg_fps.denominator() as f64 / avg_fps.numerator() as f64
    } else {
        1.0 / 25.0
    };
    // VP8/VP9 WebM alpha: only the libvpx decoders surface the
    // alpha plane; the native decoders silently encode opaque.
    // Prefer libvpx when alpha is present, and fail loudly
    // (callers fall back, e.g. neonize's ffmpeg path, which
    // forces libvpx) when it is unavailable instead of
    // dropping alpha. Vendored release builds have no libvpx,
    // so alpha WebM takes the fallback path there.
    let params = stream.parameters();
    let alpha_decoder = if stream_has_alpha(&stream) {
        match alpha_decoder_name(params.id()) {
            Some(name) => Some(ff::codec::decoder::find_by_name(name).ok_or_else(|| {
                err(format!(
                    "{name} alpha channel present but the {name} decoder is not \
                     available in this build; refusing to drop alpha"
                ))
            })?),
            None => None,
        }
    } else {
        None
    };
    let mut ctx = ff::codec::context::Context::from_parameters(params)
        .map_err(|e| err(e.to_string()))?;
    let mut tcfg = ff::codec::threading::Config::default();
    tcfg.count = 0; // auto
    tcfg.kind = ff::codec::threading::Type::Frame;
    ctx.set_threading(tcfg);
    let mut decoder = match alpha_decoder {
        Some(codec) => ctx
            .decoder()
            .open_as(codec)
            .map_err(|e| err(e.to_string()))?
            .video()
            .map_err(|e| err(e.to_string()))?,
        None => ctx.decoder().video().map_err(|e| err(e.to_string()))?,
    };

    let mut mixer = FpsMixer::new(fps, content_size, canvas, max_seconds, tb.numerator() as i64, tb.denominator() as i64);
    let mut frame = ff::frame::Video::empty();
    let drain = |decoder: &mut ff::codec::decoder::Video,
                     mixer: &mut FpsMixer,
                     frame: &mut ff::frame::Video|
     -> Result<()> {
        while decoder.receive_frame(frame).is_ok() {
            mixer.on_frame(frame, fallback_step)?;
            *frame = ff::frame::Video::empty();
        }
        Ok(())
    };

    let mut done = false;
    for (stream, packet) in ictx.packets() {
        if done {
            break;
        }
        if stream.index() != vindex {
            continue;
        }
        match decoder.send_packet(&packet) {
            Ok(()) => {}
            Err(_) => {
                drain(&mut decoder, &mut mixer, &mut frame)?;
                decoder
                    .send_packet(&packet)
                    .map_err(|e| err(e.to_string()))?;
            }
        }
        drain(&mut decoder, &mut mixer, &mut frame)?;
        if mixer.beyond_budget() {
            done = true;
        }
    }
    if !done {
        decoder.send_eof().map_err(|e| err(e.to_string()))?;
        drain(&mut decoder, &mut mixer, &mut frame)?;
        mixer.finish()?;
    }
    if mixer.out.is_empty() {
        return Err(DecodeError::NoFrames {
            input: input.to_string(),
        });
    }
    Ok(DecodedFrames {
        width: canvas,
        height: canvas,
        frames: mixer.out,
    })
}

#[cfg(feature = "libav")]
fn convert_frame(
    frame: &ffmpeg_next::frame::Video,
    content_size: u32,
    canvas: u32,
    scaler: &mut Option<ffmpeg_next::software::scaling::Context>,
    scaler_key: &mut Option<(i32, u32, u32, u32, u32)>,
) -> Result<Vec<u8>> {
    use ffmpeg_next as ff;
    let (sw, sh) = (frame.width(), frame.height());
    let (cw, ch) = content_dims(sw, sh, content_size);
    let key = (frame.format() as i32, sw, sh, cw, ch);
    if *scaler_key != Some(key) {
        *scaler = Some(
            ff::software::scaling::Context::get(
                frame.format(),
                sw,
                sh,
                ff::format::Pixel::RGBA,
                cw,
                ch,
                ff::software::scaling::flag::Flags::BICUBIC,
            )
            .map_err(|e| DecodeError::Libav(e.to_string()))?,
        );
        *scaler_key = Some(key);
    }
    let mut scaled = ff::frame::Video::empty();
    scaler
        .as_mut()
        .unwrap()
        .run(frame, &mut scaled)
        .map_err(|e| DecodeError::Libav(e.to_string()))?;
    let mut out = vec![0u8; (canvas * canvas * 4) as usize];
    let ox = ((canvas - cw) / 2) as usize;
    let oy = ((canvas - ch) / 2) as usize;
    let src = scaled.data(0);
    let stride = scaled.stride(0);
    let row_bytes = (cw * 4) as usize;
    for y in 0..ch as usize {
        let s = y * stride;
        let d = ((oy + y) * canvas as usize + ox) * 4;
        out[d..d + row_bytes].copy_from_slice(&src[s..s + row_bytes]);
    }
    Ok(out)
}

/// Binarize alpha to {0, 255} (transparent pixels become
/// (0, 0, 0, 0)), matching neonize's ffmpeg palette pipeline
/// (`palettegen=reserve_transparent` + `paletteuse`), which
/// quantizes alpha to a hard edge. Without this, scaled
/// semi-transparent edge pixels carry blended RGB into the
/// lossy libwebp encode and bleed dark halos around
/// transparent shapes on light backgrounds (visible on
/// transparent GIF/WebM stickers). Opaque pixels are untouched.
fn binarize_alpha(frames: &mut [Vec<u8>]) {
    for frame in frames.iter_mut() {
        for px in frame.chunks_exact_mut(4) {
            if px[3] < 128 {
                px.copy_from_slice(&[0, 0, 0, 0]);
            } else {
                px[3] = 255;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_dims_rounding() {
        assert_eq!(content_dims(640, 360, 512), (512, 288));
        assert_eq!(content_dims(360, 640, 512), (288, 512));
        assert_eq!(content_dims(100, 33, 512), (512, 169)); // 168.96 -> 169
        assert_eq!(content_dims(512, 512, 512), (512, 512));
        assert_eq!(content_dims(640, 360, 448), (448, 252));
    }

    #[test]
    fn binarize_alpha_threshold() {
        let mut frames = vec![vec![
            10, 20, 30, 0, // fully transparent -> cleared
            10, 20, 30, 127, // below threshold -> cleared
            10, 20, 30, 128, // at threshold -> opaque, RGB kept
            10, 20, 30, 255, // opaque -> unchanged
        ]];
        binarize_alpha(&mut frames);
        assert_eq!(
            frames[0],
            vec![
                0, 0, 0, 0,
                0, 0, 0, 0,
                10, 20, 30, 255,
                10, 20, 30, 255,
            ]
        );
    }

    #[test]
    fn parse_probe_kv_fields() {
        let info = parse_probe_kv("codec_name=h264\nwidth=640\nheight=360\nduration=4.004000\n");
        assert_eq!(info.duration_seconds, 4.004);
        assert_eq!(info.codec.as_deref(), Some("h264"));
        assert_eq!((info.width, info.height), (640, 360));
        assert!(!info.has_alpha);
    }

    #[test]
    fn parse_probe_kv_alpha_mode() {
        let info = parse_probe_kv("codec_name=vp9\nwidth=640\nheight=360\nalpha_mode=1\nduration=3.000000\n");
        assert_eq!(info.codec.as_deref(), Some("vp9"));
        assert!(info.has_alpha);
        let info = parse_probe_kv("codec_name=vp9\nalpha_mode=0\n");
        assert!(!info.has_alpha);
        // ffprobe prints stream tags as TAG:<key>=<value>
        let info = parse_probe_kv("codec_name=vp9\nTAG:alpha_mode=1\n");
        assert!(info.has_alpha);
    }

    #[test]
    fn backend_parse() {
        assert_eq!(DecodeBackend::parse("auto"), Some(DecodeBackend::Auto));
        assert_eq!(DecodeBackend::parse("libav"), Some(DecodeBackend::Libav));
        assert_eq!(DecodeBackend::parse("pipe"), Some(DecodeBackend::Pipe));
        assert_eq!(DecodeBackend::parse("nope"), None);
    }
}
