#!/usr/bin/env python3
"""M3 integration test: neonize cv_to_webp dispatch to wwebp-rs.

Stub-loads neonize's utils modules by path (package __init__ pulls
unavailable deps), puts a logging shim in front of the real
wwebp-rs binary via NEONIZE_WWEBP_RS_PATH, and asserts which path
ran for each case. Run with neonize's venv python if available:
  neonize/.venv/bin/python wwebp-rs/scripts/m3_integration_test.py
"""
import asyncio
import importlib.util
import json
import logging
import os
import subprocess
import sys
import types
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent          # wwebp-rs/
NEONIZE = ROOT.parent / "neonize"
PKG = NEONIZE / "neonize"
REAL_BIN = ROOT / "target/release/wwebp-rs"
TMP = Path(os.environ.get("TMPDIR", "/data/data/com.termux/files/usr/tmp/opencode")) / "m3-test"
TMP.mkdir(parents=True, exist_ok=True)
SHIM_LOG = TMP / "shim.log"
SHIM = TMP / "wwebp-rs-shim"

EXIF = None  # filled below (replicated add_exif or real one)


def add_exif_bytes(name="", packname=""):
    d = {"sticker-pack-id": "com.snowcorp.stickerly.android.stickercontentprovider b5e7275f-f1de-4137-961f-57becfad34f2",
         "sticker-pack-name": name, "sticker-pack-publisher": packname,
         "android-app-store-link": "https://play.google.com/store/apps/details?id=com.marsvard.stickermakerforwhatsapp",
         "ios-app-store-link": "https://itunes.apple.com/app/sticker-maker-studio/id1443326857"}
    head = bytes.fromhex("49 49 2A 00 08 00 00 00 01 00 41 57 07 00 00 00 00 00 16 00 00 00")
    jb = json.dumps(d).encode()
    e = head + jb
    return e[:14] + len(jb).to_bytes(4, "little") + e[18:]


def load_pkg():
    for name in ("neonize", "neonize.utils"):
        m = types.ModuleType(name)
        m.__path__ = []
        sys.modules[name] = m
    log_mod = types.ModuleType("neonize.utils.log")
    log_mod.log = logging.getLogger("neonize.stub")
    sys.modules["neonize.utils.log"] = log_mod
    for stub in ("httpx", "requests", "tqdm"):
        try:
            __import__(stub)
        except Exception:
            sys.modules[stub] = types.ModuleType(stub)

    def load(modname, path):
        spec = importlib.util.spec_from_file_location(modname, path)
        mod = importlib.util.module_from_spec(spec)
        sys.modules[modname] = mod
        spec.loader.exec_module(mod)
        return mod

    load("neonize.utils.platform", PKG / "utils/platform.py")
    dl = load("neonize.download", PKG / "download.py")
    load("neonize.utils.iofile", PKG / "utils/iofile.py")
    ff = load("neonize.utils.ffmpeg", PKG / "utils/ffmpeg.py")
    return dl, ff


def reset_ensure(dl):
    dl._wwebp_rs_tried = False
    dl._wwebp_rs_cache = None


def shim_calls():
    if not SHIM_LOG.exists():
        return ""
    return SHIM_LOG.read_text()


def clear_shim():
    SHIM_LOG.write_text("")


def webpmux_frames(data: bytes) -> int:
    p = TMP / "check.webp"
    p.write_bytes(data)
    out = subprocess.run(["webpmux", "-info", str(p)], capture_output=True, text=True).stdout
    for line in out.splitlines():
        if "Number of frames" in line:
            return int(line.split()[-1])
    return 1  # still


def webpmux_get_exif(data: bytes) -> bytes:
    p = TMP / "check.webp"
    p.write_bytes(data)
    o = TMP / "got-exif.bin"
    subprocess.run(["webpmux", "-get", "exif", str(p), "-o", str(o)],
                   capture_output=True, check=True)
    return o.read_bytes()


def check(name, cond, extra=""):
    print(f"{'PASS' if cond else 'FAIL'}  {name}  {extra}")
    if not cond:
        raise SystemExit(f"FAILED: {name}")


def main():
    global EXIF
    EXIF = add_exif_bytes()
    assert REAL_BIN.exists(), f"build first: cargo build --release ({REAL_BIN} missing)"
    SHIM.write_text(f'#!/bin/sh\necho "$@" >> {SHIM_LOG}\nexec {REAL_BIN} "$@"\n')
    SHIM.chmod(0o755)
    dl, ff = load_pkg()
    os.environ["NEONIZE_WWEBP_RS_PATH"] = str(SHIM)
    reset_ensure(dl)

    ladder10 = ROOT / "m2-out/ladder10.mp4"
    short4 = ROOT / "m1-out/inputs/testsrc.mp4"
    assert ladder10.exists() and short4.exists(), "run m1/m2 harnesses first (inputs missing)"

    # 1. sync full-duration ladder + exif via wwebp-rs
    clear_shim()
    inst = ff.FFmpeg(str(ladder10))
    out = inst.cv_to_webp(animated_gif=True, enforce_full_duration=True, exif=EXIF)
    calls = shim_calls()
    check("sync full: shim called with ladder+exif flags",
          "--enforce-full-duration" in calls and "--exif" in calls, calls.strip()[:160])
    check("sync full: exif_embedded", inst.exif_embedded is True)
    check("sync full: size <= 512000 incl exif", len(out) <= 512000, f"{len(out)} bytes")
    check("sync full: frames == 100 (10fps step)", webpmux_frames(out) == 100)
    check("sync full: exif bytes round-trip", webpmux_get_exif(out) == EXIF)

    # 2. sync not-broken short clip + exif
    clear_shim()
    inst = ff.FFmpeg(str(short4))
    out = inst.cv_to_webp(animated_gif=True, enforce_not_broken=True, exif=EXIF)
    check("sync not-broken: shim called", "encode" in shim_calls())
    check("sync not-broken: size <= 512000", len(out) <= 512000, f"{len(out)} bytes")
    check("sync not-broken: exif round-trip", webpmux_get_exif(out) == EXIF)

    # 3. Explicit still encode -> ffmpeg fallback (shim untouched);
    #    plain animated video (animated_gif unset) -> wwebp-rs.
    clear_shim()
    out = ff.FFmpeg(str(short4)).cv_to_webp(animated_gif=False, animated=False)
    check("still path: shim NOT called", shim_calls() == "")
    check("still path: valid webp", out[:4] == b"RIFF")

    clear_shim()
    out = ff.FFmpeg(str(short4)).cv_to_webp(animated_gif=False, enforce_not_broken=True)
    check("plain animated video: shim called", "encode" in shim_calls())
    check("plain animated video: valid webp", out[:4] == b"RIFF")

    # 4. compression_level != 4 -> ffmpeg fallback
    clear_shim()
    out = ff.FFmpeg(str(short4)).cv_to_webp(
        animated_gif=True, enforce_not_broken=True, compression_level=6)
    check("cl!=4: shim encode NOT called", "encode" not in shim_calls())
    check("cl!=4: valid webp", out[:4] == b"RIFF")

    # 5. async path
    clear_shim()

    async def amain():
        async with ff.AFFmpeg(str(short4)) as ainst:
            data = await ainst.cv_to_webp(
                animated_gif=True, enforce_not_broken=True, exif=EXIF)
            return data, ainst.exif_embedded

    out, embedded = asyncio.run(amain())
    check("async: shim called", "encode" in shim_calls())
    check("async: exif_embedded", embedded is True)
    check("async: exif round-trip", webpmux_get_exif(out) == EXIF)

    # 6. missing binary -> ffmpeg fallback. Simulated by marking
    #    ensure_webp_rs as already-tried with no result: works
    #    regardless of any downloaded package binary and never
    #    touches the network.
    dl._wwebp_rs_cache = None
    dl._wwebp_rs_tried = True
    try:
        clear_shim()
        out = ff.FFmpeg(str(short4)).cv_to_webp(
            animated_gif=True, enforce_not_broken=True)
        check("missing binary: fallback valid webp", out[:4] == b"RIFF", f"{len(out)} bytes")
        check("missing binary: shim NOT called", shim_calls() == "")
    finally:
        os.environ["NEONIZE_WWEBP_RS_PATH"] = str(SHIM)
        reset_ensure(dl)

    # 7. ffprobe avoidance: wwebp-rs probe instead of extract_info
    import shutil as _shutil
    real_ffprobe = _shutil.which("ffprobe")
    ffbin = TMP / "bin"
    ffbin.mkdir(exist_ok=True)
    fflog = TMP / "ffprobe.log"
    (ffbin / "ffprobe").write_text(f'#!/bin/sh\necho "$@" >> {fflog}\nexec {real_ffprobe} "$@"\n')
    (ffbin / "ffprobe").chmod(0o755)
    old_path = os.environ["PATH"]
    os.environ["PATH"] = f"{ffbin}:{old_path}"
    try:
        fflog.write_text("")
        reset_ensure(dl)
        clear_shim()
        out = ff.FFmpeg(str(short4)).cv_to_webp(
            animated_gif=True, enforce_not_broken=True, exif=EXIF)
        check("probe path: ffprobe NOT called", fflog.read_text() == "")
        check("probe path: wwebp-rs probe+encode called",
              "probe --input" in shim_calls() and "encode" in shim_calls())
        check("probe path: valid output", out[:4] == b"RIFF" and len(out) <= 512000)
        fflog.write_text("")
        out = ff.FFmpeg(str(short4)).cv_to_webp(animated_gif=False, animated=False)
        check("fallback path: ffprobe called (extract_info)", fflog.read_text() != "")
    finally:
        os.environ["PATH"] = old_path

    # 7. sticker-level (best effort: needs PIL/magic/Crypto from venv)
    try:
        def load(modname, path):
            spec = importlib.util.spec_from_file_location(modname, path)
            mod = importlib.util.module_from_spec(spec)
            sys.modules[modname] = mod
            spec.loader.exec_module(mod)
            return mod

        # Stub modules only used by still-image paths (calc/PIL/magic);
        # convert_to_sticker's animated path needs none of them.
        stub_calc = types.ModuleType("neonize.utils.calc")
        def _unused(*a, **k):
            raise RuntimeError("stub: still-image path not under test")
        stub_calc.auto_sticker = _unused
        stub_calc.original_sticker = _unused
        sys.modules["neonize.utils.calc"] = stub_calc
        try:
            import magic  # noqa: F401
        except Exception:
            mm = types.ModuleType("magic")
            mm.from_buffer = lambda b, mime=False: "video/mp4"
            sys.modules["magic"] = mm
        try:
            import PIL.Image  # noqa: F401
        except Exception:
            pil = types.ModuleType("PIL")
            pil.Image = object
            pil.ImageSequence = object
            sys.modules["PIL"] = pil
        try:
            load("neonize.exc", PKG / "exc.py")
        except Exception:
            exc = types.ModuleType("neonize.exc")
            exc.ConvertStickerError = type("ConvertStickerError", (Exception,), {})
            sys.modules["neonize.exc"] = exc
        sticker = load("neonize.utils.sticker", PKG / "utils/sticker.py")
        clear_shim()
        data = short4.read_bytes()
        out, saved = sticker.convert_to_sticker(
            data, name="pack", packname="pub",
            enforce_not_broken=True, animated_gif=True, enforce_full_duration=True)
        check("sticker: saved_exif True (wwebp-rs embedded)", saved is True)
        check("sticker: shim called", "encode" in shim_calls())
        check("sticker: exif equals add_exif(pack/pub)",
              webpmux_get_exif(out) == sticker.add_exif("pack", "pub"))
        check("sticker: size <= MAX_STICKER_SIZE",
              len(out) <= sticker.MAX_STICKER_SIZE,
              f"{len(out)} <= {sticker.MAX_STICKER_SIZE}")
    except SystemExit:
        raise
    except Exception as e:
        print(f"SKIP sticker-level case (module load/run unavailable: {e!r})")

    print("ALL CORE CASES PASS")


if __name__ == "__main__":
    main()
