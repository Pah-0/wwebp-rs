use ffmpeg_next as ff;
fn main() -> Result<(), Box<dyn std::error::Error>> {
    ff::init()?;
    let path = std::env::args().nth(1).expect("usage: ffnext-spike <input>");
    let mut ictx = ff::format::input(&path)?;
    let stream = ictx.streams().best(ff::media::Type::Video).ok_or("no video stream")?;
    let vindex = stream.index();
    let tb = stream.time_base();
    let mut ctx = ff::codec::context::Context::from_parameters(stream.parameters())?;
    let mut tcfg = ff::codec::threading::Config::default();
    tcfg.count = 0; // auto
    tcfg.kind = ff::codec::threading::Type::Frame;
    ctx.set_threading(tcfg);
    let mut dec = ctx.decoder().video()?;
    println!("decoder {}x{} fmt={:?} tb={tb:?} threading={:?}", dec.width(), dec.height(), dec.format(), dec.threading());
    let mut scaler = ff::software::scaling::Context::get(
        dec.format(), dec.width(), dec.height(),
        ff::format::Pixel::RGBA, 64, 64,
        ff::software::scaling::flag::Flags::BICUBIC)?;
    let mut decoded = ff::frame::Video::empty();
    let mut n = 0;
    let mut process = |dec: &mut ff::codec::decoder::Video, n: &mut usize| -> Result<(), Box<dyn std::error::Error>> {
        let mut out = ff::frame::Video::empty();
        while dec.receive_frame(&mut out).is_ok() {
            if *n < 3 {
                println!("frame {} pts={:?} {}x{} fmt={:?} data0len={} stride0={}", n, out.pts(), out.width(), out.height(), out.format(), out.data(0).len(), out.stride(0));
                let mut rgba = ff::frame::Video::empty();
                scaler.run(&out, &mut rgba)?;
                println!("  scaled64 first px: {:?}", &rgba.data(0)[..16]);
            }
            *n += 1;
            let _ = &decoded;
        }
        Ok(())
    };
    for (stream, packet) in ictx.packets() {
        if stream.index() == vindex {
            dec.send_packet(&packet)?;
            process(&mut dec, &mut n)?;
        }
    }
    dec.send_eof()?;
    process(&mut dec, &mut n)?;
    println!("decoded total {n} frames");
    Ok(())
}
