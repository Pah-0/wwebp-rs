//! Evaluation spike: zenwebp encode modes on raw RGBA sticker frames.
//! Usage: zenwebp-spike <frames.rgba> <w> <h> <fps> <out_prefix>

use rayon::prelude::*;
use std::time::Instant;
use zenwebp::mux::{AnimationConfig, AnimationEncoder};
use zenwebp::{EncodeRequest, EncoderConfig, LossyConfig, PixelLayout, Preset};

fn cumul(durs: &[u32]) -> Vec<u32> {
    let mut v = Vec::with_capacity(durs.len());
    let mut acc = 0u32;
    for d in durs {
        v.push(acc);
        acc += d;
    }
    v
}

fn encode_anim(frames: &[&[u8]], w: u32, h: u32, fps: u32, minimize: bool) -> Vec<u8> {
    encode_anim_cfg(frames, w, h, fps, minimize, None)
}
fn encode_anim_cfg(frames: &[&[u8]], w: u32, h: u32, fps: u32, minimize: bool, preset: Option<Preset>) -> Vec<u8> {
    let durs = wwebp_rs::sew::distribute_durations(frames.len(), fps);
    let stamps = cumul(&durs);
    let cfg = AnimationConfig { minimize_size: minimize, ..AnimationConfig::default() };
    let mut anim = AnimationEncoder::new(w, h, cfg).expect("AnimationEncoder::new");
    let ecfg = match preset {
        Some(p) => EncoderConfig::with_preset(p, 75.0).with_method(4),
        None => EncoderConfig::new_lossy().with_quality(75.0).with_method(4),
    };
    for (f, ts) in frames.iter().zip(&stamps) {
        anim.add_frame(f, PixelLayout::Rgba8, *ts, &ecfg).expect("add_frame");
    }
    anim.finalize(*durs.last().unwrap()).expect("finalize")
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 6 {
        eprintln!("usage: zenwebp-spike <frames.rgba> <w> <h> <fps> <out_prefix>");
        std::process::exit(2);
    }
    let w: u32 = args[2].parse().unwrap();
    let h: u32 = args[3].parse().unwrap();
    let fps: u32 = args[4].parse().unwrap();
    let prefix = &args[5];
    let raw = std::fs::read(&args[1]).expect("read frames");
    let stride = (w * h * 4) as usize;
    assert!(raw.len() % stride == 0, "raw size not multiple of frame");
    let frames: Vec<&[u8]> = raw.chunks(stride).collect();
    println!("{} frames {}x{} @{}fps", frames.len(), w, h, fps);
    let durs = wwebp_rs::sew::distribute_durations(frames.len(), fps);

    let mut report = |name: &str, bytes: Vec<u8>, t: Instant| {
        std::fs::write(format!("{prefix}-{name}.webp"), &bytes).unwrap();
        println!("{name:<22} {:>8} bytes  in {:?}", bytes.len(), t.elapsed());
    };

    // 1. AnimationEncoder sequential, minimize_size on/off.
    let t = Instant::now();
    report("anim-seq", encode_anim(&frames, w, h, fps, true), t);
    let t = Instant::now();
    report("anim-seq-nomin", encode_anim(&frames, w, h, fps, false), t);

    let t = Instant::now();
    report("anim-seq-picture", encode_anim_cfg(&frames, w, h, fps, true, Some(Preset::Picture)), t);

    // 2. Parallel stills -> our wrap_stills.
    let t = Instant::now();
    let config = LossyConfig::new().with_quality(75.0).with_method(4);
    let stills: Vec<Vec<u8>> = frames
        .par_iter()
        .map(|f| EncodeRequest::lossy(&config, f, PixelLayout::Rgba8, w, h).encode().expect("lossy still"))
        .collect();
    let refs: Vec<&[u8]> = stills.iter().map(|s| s.as_slice()).collect();
    let wrapped = wwebp_rs::sew::wrap_stills(&refs, &durs).expect("wrap_stills");
    report("stills-par", wrapped, t);

    // 3. Parallel 15-frame AnimationEncoder segments -> our sew.
    let t = Instant::now();
    let segs: Vec<Vec<u8>> = frames
        .chunks(15)
        .collect::<Vec<_>>()
        .par_iter()
        .map(|chunk| encode_anim(chunk, w, h, fps, true))
        .collect();
    let segrefs: Vec<&[u8]> = segs.iter().map(|s| s.as_slice()).collect();
    let sewn = wwebp_rs::sew::sew_segments(&segrefs).expect("sew_segments");
    report("segs4-par", sewn, t);
}
