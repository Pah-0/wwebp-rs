//! M0 decode spike: raw FFI against system libav (FFmpeg 9.0.2,
//! Termux aarch64) — probe, threaded decode, swscale to RGBA.
//!
//! Struct field access uses byte offsets dumped from the installed
//! headers by a C probe (offsetof), since bindgen/libclang and the
//! ffmpeg-next crate are not assumed available on this box. This is
//! spike scaffolding only; production code (PLAN.md) uses
//! ffmpeg-next, which generates correct bindings per build.
//!
//! Field offsets (FFmpeg 9.0.2 / aarch64):
//!   AVFrame:   data=0 linesize=64 width=104 height=108 format=116
//!   AVPacket:  stream_index=36
//!   AVFormatContext: streams=48
//!   AVStream:  codecpar=16

use std::ffi::{c_char, c_int, c_void, CString};
use std::io::{BufWriter, Write};

type AVFormatContext = c_void;
type AVCodecContext = c_void;
type AVCodec = c_void;
type AVPacket = c_void;
type AVFrame = c_void;
type SwsContext = c_void;
type AVDictionary = c_void;

const AV_MEDIA_TYPE_VIDEO: c_int = 0;
const AV_PIX_FMT_RGBA: c_int = 26;
const SWS_BICUBIC: c_int = 4;
const AVERROR_EOF: c_int = -541478725;

extern "C" {
    fn avformat_open_input(
        ps: *mut *mut AVFormatContext,
        url: *const c_char,
        fmt: *mut c_void,
        options: *mut *mut AVDictionary,
    ) -> c_int;
    fn avformat_find_stream_info(
        ic: *mut AVFormatContext,
        options: *mut *mut AVDictionary,
    ) -> c_int;
    fn av_find_best_stream(
        ic: *mut AVFormatContext,
        media_type: c_int,
        wanted_stream_nb: c_int,
        wanted_program: c_int,
        decoder: *mut *mut AVCodec,
        flags: c_int,
    ) -> c_int;
    fn avcodec_alloc_context3(codec: *const AVCodec) -> *mut AVCodecContext;
    fn avcodec_parameters_to_context(
        codec: *mut AVCodecContext,
        par: *const c_void,
    ) -> c_int;
    fn avcodec_open2(
        avctx: *mut AVCodecContext,
        codec: *const AVCodec,
        options: *mut *mut AVDictionary,
    ) -> c_int;
    fn av_opt_set_int(obj: *mut c_void, name: *const c_char, val: i64, flags: i64) -> c_int;
    fn av_packet_alloc() -> *mut AVPacket;
    fn av_packet_free(pkt: *mut *mut AVPacket);
    fn av_packet_unref(pkt: *mut AVPacket);
    fn av_frame_alloc() -> *mut AVFrame;
    fn av_frame_free(frame: *mut *mut AVFrame);
    fn av_frame_unref(frame: *mut AVFrame);
    fn av_read_frame(ic: *mut AVFormatContext, pkt: *mut AVPacket) -> c_int;
    fn avcodec_send_packet(avctx: *mut AVCodecContext, pkt: *const AVPacket) -> c_int;
    fn avcodec_receive_frame(avctx: *mut AVCodecContext, frame: *mut AVFrame) -> c_int;
    fn sws_getContext(
        src_w: c_int,
        src_h: c_int,
        src_fmt: c_int,
        dst_w: c_int,
        dst_h: c_int,
        dst_fmt: c_int,
        flags: c_int,
        src_filter: *mut c_void,
        dst_filter: *mut c_void,
        param: *const c_void,
    ) -> *mut SwsContext;
    fn sws_scale(
        c: *const SwsContext,
        src_slice: *const *const u8,
        src_stride: *const c_int,
        src_y: c_int,
        src_h: c_int,
        dst: *mut *mut u8,
        dst_stride: *const c_int,
    ) -> c_int;
    fn sws_freeContext(c: *mut SwsContext);
    fn avformat_close_input(s: *mut *mut AVFormatContext);
    fn avcodec_free_context(s: *mut *mut AVCodecContext);
    fn av_strerror(errnum: c_int, buf: *mut c_char, size: usize) -> c_int;
}

fn err_str(code: c_int) -> String {
    let mut buf = vec![0u8; 256];
    unsafe {
        if av_strerror(code, buf.as_mut_ptr() as *mut c_char, buf.len()) == 0 {
            buf.retain(|&b| b != 0);
            return String::from_utf8_lossy(&buf).into_owned();
        }
    }
    format!("error {code}")
}

unsafe fn field<T: Copy>(base: *const c_void, offset: usize) -> T {
    (base as *const u8).add(offset).cast::<T>().read_unaligned()
}

fn fnv1a(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 4 {
        eprintln!("usage: decode-spike <input> <max_frames> <out.raw>");
        std::process::exit(2);
    }
    let input = CString::new(args[1].clone()).unwrap();
    let max_frames: usize = args[2].parse().expect("max_frames must be a number");
    let mut out = BufWriter::new(
        std::fs::File::create(&args[3]).expect("cannot create output"),
    );

    unsafe {
        let mut fmt_ctx: *mut AVFormatContext = std::ptr::null_mut();
        let r = avformat_open_input(
            &mut fmt_ctx,
            input.as_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        assert_eq!(r, 0, "avformat_open_input: {}", err_str(r));
        let r = avformat_find_stream_info(fmt_ctx, std::ptr::null_mut());
        assert_eq!(r, 0, "avformat_find_stream_info: {}", err_str(r));

        let mut decoder: *mut AVCodec = std::ptr::null_mut();
        let stream_idx = av_find_best_stream(
            fmt_ctx,
            AV_MEDIA_TYPE_VIDEO,
            -1,
            -1,
            &mut decoder,
            0,
        );
        assert!(stream_idx >= 0, "av_find_best_stream: {}", err_str(stream_idx));
        println!("best video stream #{stream_idx}");

        // streams[idx]->codecpar, via dumped offsets.
        let streams: *mut *mut c_void = field(fmt_ctx, 48);
        let avstream = *streams.add(stream_idx as usize);
        let codecpar: *const c_void = field(avstream, 16);

        let mut codec_ctx = avcodec_alloc_context3(decoder);
        assert!(!codec_ctx.is_null(), "avcodec_alloc_context3 failed");
        let r = avcodec_parameters_to_context(codec_ctx, codecpar);
        assert_eq!(r, 0, "avcodec_parameters_to_context: {}", err_str(r));
        let threads_name = CString::new("threads").unwrap();
        let r = av_opt_set_int(codec_ctx, threads_name.as_ptr(), 0, 0);
        println!("av_opt_set_int(threads=0/auto) -> {r} ({})", err_str(r));
        let r = avcodec_open2(codec_ctx, decoder, std::ptr::null_mut());
        assert_eq!(r, 0, "avcodec_open2: {}", err_str(r));
        println!("decoder opened (threaded, auto)");

        let mut pkt = av_packet_alloc();
        let mut frame = av_frame_alloc();
        let mut sws: *mut SwsContext = std::ptr::null_mut();
        let mut rgba: Vec<u8> = Vec::new();
        let mut decoded = 0usize;

        // Drain helper inline as a macro-like closure is awkward with
        // the borrows; loop explicitly in both phases below.
        let mut eof = false;
        while decoded < max_frames && !eof {
            let r = av_read_frame(fmt_ctx, pkt);
            if r == AVERROR_EOF || r < 0 {
                // Flush decoder.
                let _ = avcodec_send_packet(codec_ctx, std::ptr::null());
                eof = true;
            } else {
                let pkt_stream: c_int = field(pkt, 36);
                if pkt_stream != stream_idx {
                    av_packet_unref(pkt);
                    continue;
                }
                let r = avcodec_send_packet(codec_ctx, pkt);
                av_packet_unref(pkt);
                if r < 0 && r != -11 {
                    eprintln!("send_packet: {} (continuing)", err_str(r));
                }
            }
            loop {
                let r = avcodec_receive_frame(codec_ctx, frame);
                if r == -11 || r == AVERROR_EOF {
                    break; // EAGAIN / EOF: need more packets (or done)
                }
                if r < 0 {
                    eprintln!("receive_frame: {}", err_str(r));
                    break;
                }
                let w: c_int = field(frame, 104);
                let h: c_int = field(frame, 108);
                let fmt: c_int = field(frame, 116);
                if sws.is_null() {
                    sws = sws_getContext(
                        w, h, fmt, w, h, AV_PIX_FMT_RGBA, SWS_BICUBIC,
                        std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null(),
                    );
                    assert!(!sws.is_null(), "sws_getContext failed");
                    println!("sws: {w}x{h} pixfmt={fmt} -> RGBA({AV_PIX_FMT_RGBA})");
                }
                rgba.resize((w * h * 4) as usize, 0);
                let mut src_ptrs: [*const u8; 8] = [std::ptr::null(); 8];
                let mut src_strides: [c_int; 8] = [0; 8];
                for i in 0..8 {
                    src_ptrs[i] = field(frame, i * std::mem::size_of::<*const u8>());
                    src_strides[i] = field(frame, 64 + i * 4);
                }
                let mut dst_ptrs: [*mut u8; 8] = [std::ptr::null_mut(); 8];
                dst_ptrs[0] = rgba.as_mut_ptr();
                let dst_strides: [c_int; 8] = [w * 4, 0, 0, 0, 0, 0, 0, 0];
                let scaled = sws_scale(
                    sws,
                    src_ptrs.as_ptr(),
                    src_strides.as_ptr(),
                    0,
                    h,
                    dst_ptrs.as_mut_ptr(),
                    dst_strides.as_ptr(),
                );
                assert!(scaled == h, "sws_scale scaled {scaled} rows, want {h}");
                println!(
                    "frame {decoded}: {w}x{h} fmt={fmt} fnv1a={:#018x}",
                    fnv1a(&rgba)
                );
                out.write_all(&rgba).unwrap();
                decoded += 1;
                av_frame_unref(frame);
                if decoded >= max_frames {
                    break;
                }
            }
        }
        out.flush().unwrap();
        println!("decoded {decoded} frame(s) -> {}", args[3]);

        if !sws.is_null() {
            sws_freeContext(sws);
        }
        av_packet_free(&mut pkt);
        av_frame_free(&mut frame);
        avcodec_free_context(&mut codec_ctx);
        avformat_close_input(&mut fmt_ctx);
    }
}
