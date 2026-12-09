//! wwebp-rs CLI (M0 spike commands).
//!
//! - `info <file.webp>...`            dump RIFF/VP8X/ANIM/ANMF structure
//! - `sew <out.webp> <seg.webp>...`   sew animated segments into one file
//! - `wrap-stills --fps N <out.webp> <still.webp>...`
//!                                    build an animation from still frames

use std::io::Write;
use std::process::ExitCode;
use std::time::Instant;

use wwebp_rs::decode;
use wwebp_rs::encode::{encode_frames, EncodeOptions};
use wwebp_rs::riff::*;
use wwebp_rs::sew;

fn usage() -> ! {
    eprintln!(
        "usage:\n  \
         wwebp-rs info <file.webp>...\n  \
         wwebp-rs sew <out.webp> <seg.webp>...\n  \
         wwebp-rs wrap-stills --fps <n> <out.webp> <still.webp>...\n  \
         wwebp-rs probe --input <in> [--decode auto|libav|pipe]\n  \
         wwebp-rs encode --input <in> --output <out.webp|-> [--fps 15] [--quality 75] \
         [--method 4] [--size 512] [--max-seconds 10] [--workers N] [--loop 0] [--max-bytes 512000] [--min-quality 30] [--enforce-not-broken|--enforce-full-duration] [--exif <bytes-file>] [--decode auto|libav|pipe]\n  \
         wwebp-rs set-exif --input <in.webp> --exif-file <bytes> --output <out.webp]"
    );
    std::process::exit(2);
}

fn read(path: &str) -> Vec<u8> {
    std::fs::read(path).unwrap_or_else(|e| {
        eprintln!("error: cannot read {path}: {e}");
        std::process::exit(1);
    })
}

fn write_out(path: &str, bytes: &[u8]) {
    std::fs::write(path, bytes).unwrap_or_else(|e| {
        eprintln!("error: cannot write {path}: {e}");
        std::process::exit(1);
    });
    println!("wrote {path} ({} bytes)", bytes.len());
}

fn cmd_info(files: &[String]) {
    for path in files {
        let bytes = read(path);
        let webp = match WebP::parse(&bytes) {
            Ok(w) => w,
            Err(e) => {
                eprintln!("{path}: parse error: {e}");
                continue;
            }
        };
        println!("== {path} ({} bytes)", bytes.len());
        match webp.vp8x() {
            Ok(Some(v)) => println!(
                "VP8X flags=0x{:02x} canvas={}x{}",
                v.flags, v.width, v.height
            ),
            Ok(None) => println!("(simple format, no VP8X)"),
            Err(e) => println!("VP8X error: {e}"),
        }
        match webp.anim() {
            Ok(Some(a)) => println!(
                "ANIM background={:02x}{:02x}{:02x}{:02x} loop={}",
                a.background[0], a.background[1], a.background[2], a.background[3], a.loop_count
            ),
            Ok(None) => {}
            Err(e) => println!("ANIM error: {e}"),
        }
        let mut total_ms: u64 = 0;
        for (i, payload) in webp.anmf_payloads().enumerate() {
            match FrameHeader::parse(payload) {
                Ok(h) => {
                    total_ms += h.duration_ms as u64;
                    let subs = FrameHeader::subchunks(payload)
                        .map(|cs| {
                            cs.iter()
                                .map(|c| format!("{}({})", c.fourcc_str(), c.data.len()))
                                .collect::<Vec<_>>()
                                .join("+")
                        })
                        .unwrap_or_default();
                    println!(
                        "ANMF[{}] {}x{} @ ({},{}) dur={}ms flags=0x{:02x} {}",
                        i, h.width, h.height, h.x_div2 * 2, h.y_div2 * 2, h.duration_ms,
                        h.flags, subs
                    );
                }
                Err(e) => println!("ANMF[{i}] error: {e}"),
            }
        }
        if matches!(webp.anim(), Ok(Some(_))) {
            println!("frames={} total_duration={}ms", webp.anmf_payloads().count(), total_ms);
        }
        for c in &webp.chunks {
            if ![FOURCC_VP8X, FOURCC_ANIM, FOURCC_ANMF].contains(&c.fourcc) {
                println!("chunk {} ({} bytes)", c.fourcc_str(), c.data.len());
            }
        }
    }
}

fn flag_value<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.windows(2).find(|w| w[0] == name).map(|w| w[1].as_str())
}

/// Bound on the decoded-frame cache: the ladder revisits one
/// (fps, size) rung during its quality search and never returns
/// to earlier rungs, so a small recent-entries cache captures
/// every hit while capping worst-case memory (an unbounded
/// cache held ~0.5 GiB over a full ladder).
const MAX_CACHE_ENTRIES: usize = 4;
const MAX_CACHE_BYTES: usize = 512 * 1024 * 1024;

struct PipeSource {
    input: String,
    decoder: decode::Decoder,
    cache: std::collections::HashMap<(u32, u32), decode::DecodedFrames>,
    order: std::collections::VecDeque<(u32, u32)>,
    cached_bytes: usize,
}

fn decoded_bytes(d: &decode::DecodedFrames) -> usize {
    d.frames.len() * d.width as usize * d.height as usize * 4
}

impl PipeSource {
    fn frames(&mut self, fps: u32, size: u32) -> std::result::Result<&decode::DecodedFrames, String> {
        if !self.cache.contains_key(&(fps, size)) {
            let decoded = self
                .decoder
                .frames(fps, size)
                .map_err(|e| e.to_string())?;
            eprintln!(
                "decoded {} frame(s) at fps={fps} content={size} from {} via {}",
                decoded.frames.len(),
                self.input,
                self.decoder.backend_name()
            );
            self.cached_bytes += decoded_bytes(&decoded);
            self.cache.insert((fps, size), decoded);
            self.order.push_back((fps, size));
            // Evict least-recently-inserted entries until within
            // bounds. The just-inserted entry is kept even if it
            // alone exceeds the byte cap (callers need it now);
            // it becomes evictable on the next insert.
            while self.cache.len() > MAX_CACHE_ENTRIES
                || (self.cached_bytes > MAX_CACHE_BYTES && self.cache.len() > 1)
            {
                let Some(oldest) = self.order.pop_front() else { break };
                if let Some(evicted) = self.cache.remove(&oldest) {
                    self.cached_bytes -= decoded_bytes(&evicted);
                }
            }
        }
        Ok(&self.cache[&(fps, size)])
    }
}

fn cmd_encode(args: &[String]) -> std::result::Result<(), String> {
    let input = flag_value(args, "--input").ok_or("encode: --input <file> required")?;
    let output = flag_value(args, "--output").ok_or("encode: --output <file|-> required")?;
    let parse = |name: &str, default: f64| -> f64 {
        flag_value(args, name)
            .map(|v| {
                v.parse()
                    .unwrap_or_else(|_| panic!("encode: {name} value {v:?} is not a number"))
            })
            .unwrap_or(default)
    };
    let fps = parse("--fps", 15.0) as u32;
    let quality = parse("--quality", 75.0) as u32;
    let method = parse("--method", 4.0) as u32;
    let size = parse("--size", 512.0) as u32;
    let max_seconds = parse("--max-seconds", 10.0);
    let loop_count = parse("--loop", 0.0) as u32;
    let min_quality = parse("--min-quality", 30.0) as u32;
    let max_bytes_raw = parse("--max-bytes", 512000.0) as usize;
    let max_bytes = if max_bytes_raw == 0 { 512000 } else { max_bytes_raw };
    let exif_bytes: Option<Vec<u8>> = match flag_value(args, "--exif") {
        Some(path) => Some(
            std::fs::read(path).map_err(|e| format!("cannot read exif file {path}: {e}"))?,
        ),
        None => None,
    };
    // Budget for the encode itself: reserve the EXIF chunk record
    // (header + payload + pad) the caller asked us to embed, so the
    // final file including EXIF still fits max_bytes.
    let exif_reserve = exif_bytes
        .as_ref()
        .map(|b| 8 + b.len() + (b.len() & 1))
        .unwrap_or(0);
    let budget = max_bytes.saturating_sub(exif_reserve);
    let enforce_not_broken = args.iter().any(|a| a == "--enforce-not-broken");
    let enforce_full_duration = args.iter().any(|a| a == "--enforce-full-duration");
    let workers = flag_value(args, "--workers")
        .map(|v| {
            v.parse::<usize>()
                .unwrap_or_else(|_| panic!("encode: --workers value {v:?} is not a number"))
        })
        .unwrap_or_else(|| {
            std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4)
        });
    if method != 4 {
        eprintln!(
            "warning: webpx AnimationEncoder always uses libwebp's default method (4); \
             --method {method} is ignored"
        );
    }
    let mode = if enforce_full_duration {
        "full-duration"
    } else if enforce_not_broken {
        "not-broken"
    } else {
        "single"
    };
    let t0 = Instant::now();
    let backend = decode::DecodeBackend::parse(
        flag_value(args, "--decode").unwrap_or("auto"),
    )
    .unwrap_or_else(|| panic!("encode: --decode must be auto, libav, or pipe"));
    let decoder = decode::Decoder::new(input, 512, max_seconds, backend)
        .map_err(|e| e.to_string())?;
    let mut source = PipeSource {
        input: input.to_string(),
        decoder,
        cache: Default::default(),
        order: Default::default(),
        cached_bytes: 0,
    };
    let base_opts = EncodeOptions {
        fps,
        quality: quality as f32,
        workers,
        loop_count,
    };
    let encode_at = |source: &mut PipeSource,
                       q: u32,
                       at_fps: u32,
                       at_size: u32|
     -> std::result::Result<Vec<u8>, wwebp_rs::encode::EncodeError> {
        let decoded = source
            .frames(at_fps, at_size)
            .map_err(wwebp_rs::encode::EncodeError::Decode)?;
        let opts = EncodeOptions { fps: at_fps, quality: q as f32, ..base_opts.clone() };
        encode_frames(&decoded.frames, decoded.width, decoded.height, &opts)
    };

    let bytes = if enforce_full_duration {
        let mut attempt = |q: u32, at_fps: u32, at_size: u32| {
            let enc = encode_at(&mut source, q, at_fps, at_size)?;
            eprintln!("  attempt q={q} fps={at_fps} size={at_size}: {} bytes", enc.len());
            Ok(enc)
        };
        match wwebp_rs::encode::ladder_search(&mut attempt, quality, min_quality, budget, fps, size) {
            Ok(enc) => enc,
            Err(wwebp_rs::encode::EncodeError::NoFit) => {
                eprintln!("ladder exhausted without fitting {budget} bytes; falling back to not-broken truncation");
                let enc = encode_at(&mut source, quality, fps, size).map_err(|e| e.to_string())?;
                sew::truncate_to_budget(&enc, budget).map_err(|e| e.to_string())?
            }
            Err(e) => return Err(e.to_string()),
        }
    } else if enforce_not_broken {
        let enc = encode_at(&mut source, quality, fps, size).map_err(|e| e.to_string())?;
        sew::truncate_to_budget(&enc, budget).map_err(|e| e.to_string())?
    } else {
        encode_at(&mut source, quality, fps, size).map_err(|e| e.to_string())?
    };

    let bytes = match &exif_bytes {
        Some(ex) => sew::set_exif(&bytes, ex).map_err(|e| e.to_string())?,
        None => bytes,
    };

    if output == "-" {
        std::io::stdout().lock().write_all(&bytes).map_err(|e| e.to_string())?;
    } else {
        std::fs::write(output, &bytes).map_err(|e| format!("cannot write {output}: {e}"))?;
    }
    eprintln!(
        "encoded {} bytes (mode={mode}, workers={workers}) to {output} in {:?}",
        bytes.len(),
        t0.elapsed()
    );
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        usage();
    }
    match args[0].as_str() {
        "info" => {
            if args.len() < 2 {
                usage();
            }
            cmd_info(&args[1..]);
        }
        "sew" => {
            if args.len() < 3 {
                usage();
            }
            let out = &args[1];
            let segs: Vec<Vec<u8>> = args[2..].iter().map(|p| read(p)).collect();
            let refs: Vec<&[u8]> = segs.iter().map(|b| b.as_slice()).collect();
            match sew::sew_segments(&refs) {
                Ok(bytes) => write_out(out, &bytes),
                Err(e) => {
                    eprintln!("error: sew failed: {e}");
                    return ExitCode::from(1);
                }
            }
        }
        "wrap-stills" => {
            // wrap-stills --fps <n> <out.webp> <still.webp>...
            if args.len() < 6 || args[1] != "--fps" {
                usage();
            }
            let fps: u32 = args[2].parse().unwrap_or_else(|_| {
                eprintln!("error: --fps value {:?} is not a number", args[2]);
                std::process::exit(2);
            });
            let out = &args[3];
            let stills: Vec<Vec<u8>> = args[4..].iter().map(|p| read(p)).collect();
            let durs = sew::distribute_durations(stills.len(), fps);
            let refs: Vec<&[u8]> = stills.iter().map(|b| b.as_slice()).collect();
            match sew::wrap_stills(&refs, &durs) {
                Ok(bytes) => write_out(out, &bytes),
                Err(e) => {
                    eprintln!("error: wrap-stills failed: {e}");
                    return ExitCode::from(1);
                }
            }
        }
        "set-exif" => {
            let a = &args[1..];
            let (input, output, exif_file) = (
                flag_value(a, "--input"),
                flag_value(a, "--output"),
                flag_value(a, "--exif-file"),
            );
            let (input, output, exif_file) = match (input, output, exif_file) {
                (Some(i), Some(o), Some(e)) => (i, o, e),
                _ => usage(),
            };
            let webp = read(input);
            let exif = read(exif_file);
            match sew::set_exif(&webp, &exif) {
                Ok(out) => write_out(output, &out),
                Err(e) => {
                    eprintln!("error: set-exif failed: {e}");
                    return ExitCode::from(1);
                }
            }
        }
        "probe" => {
            let a = &args[1..];
            let input = flag_value(a, "--input").unwrap_or_else(|| panic!("probe: --input <file> required"));
            let backend = decode::DecodeBackend::parse(flag_value(a, "--decode").unwrap_or("auto"))
                .unwrap_or_else(|| panic!("probe: --decode must be auto, libav, or pipe"));
            match decode::probe(input, backend) {
                Ok(info) => {
                    let codec = info
                        .codec
                        .map(|c| format!("\"{c}\""))
                        .unwrap_or_else(|| "null".to_string());
                    println!(
                        "{{\"duration\":{},\"codec\":{},\"width\":{},\"height\":{},\"has_alpha\":{}}}",
                        info.duration_seconds, codec, info.width, info.height, info.has_alpha
                    );
                }
                Err(e) => {
                    eprintln!("error: probe failed: {e}");
                    return ExitCode::from(1);
                }
            }
        }
        "encode" => {
            if let Err(e) = cmd_encode(&args[1..]) {
                eprintln!("error: {e}");
                return ExitCode::from(1);
            }
        }
        _ => usage(),
    }
    ExitCode::SUCCESS
}
