//! Evaluation spike: webpx AnimationEncoder (libwebp) on raw RGBA frames.
//! Usage: webpx-spike <frames.rgba> <w> <h> <fps> <out_prefix>

use rayon::prelude::*;
use std::time::Instant;
use webpx::{AnimationEncoder, Preset};

fn encode_anim(frames: &[&[u8]], w: u32, h: u32, fps: u32) -> Vec<u8> {
    let durs = wwebp_rs::sew::distribute_durations(frames.len(), fps);
    let mut ts: i32 = 0;
    let mut enc = AnimationEncoder::new(w, h).expect("AnimationEncoder::new");
    enc.set_quality(75.0);
    enc.set_preset(Preset::Picture);
    for (f, d) in frames.iter().zip(&durs) {
        enc.add_frame_rgba(f, ts).expect("add_frame_rgba");
        ts += *d as i32;
    }
    enc.finish(ts).expect("finish")
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 6 {
        eprintln!("usage: webpx-spike <frames.rgba> <w> <h> <fps> <out_prefix>");
        std::process::exit(2);
    }
    let w: u32 = args[2].parse().unwrap();
    let h: u32 = args[3].parse().unwrap();
    let fps: u32 = args[4].parse().unwrap();
    let prefix = &args[5];
    let raw = std::fs::read(&args[1]).expect("read frames");
    let stride = (w * h * 4) as usize;
    let frames: Vec<&[u8]> = raw.chunks(stride).collect();
    println!("{} frames {}x{} @{}fps", frames.len(), w, h, fps);

    let report = |name: &str, bytes: Vec<u8>, t: Instant| {
        std::fs::write(format!("{prefix}-{name}.webp"), &bytes).unwrap();
        println!("{name:<22} {:>8} bytes  in {:?}", bytes.len(), t.elapsed());
    };

    let t = Instant::now();
    report("anim-seq", encode_anim(&frames, w, h, fps), t);

    let t = Instant::now();
    let segs: Vec<Vec<u8>> = frames
        .chunks(15)
        .collect::<Vec<_>>()
        .par_iter()
        .map(|chunk| encode_anim(chunk, w, h, fps))
        .collect();
    let segrefs: Vec<&[u8]> = segs.iter().map(|s| s.as_slice()).collect();
    let sewn = wwebp_rs::sew::sew_segments(&segrefs).expect("sew_segments");
    report("segs4-par", sewn, t);
}
