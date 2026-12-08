#!/usr/bin/env python3
"""Head-to-head timing: wwebp-rs path vs ffmpeg path through neonize's
own cv_to_webp, production bot defaults (animated_gif=True).

Usage: bench_prodpath.py <ours|oracle> <input.mp4> <mode> <out.webp>
  mode: full | notbroken | single
Env NEONIZE_WEBP_RS_PATH must point at the real binary for "ours".
For "oracle" the download module is stubbed to force ffmpeg fallback.
Prints: ENGINE MODE elapsed_s bytes frames
"""
import importlib.util
import logging
import subprocess
import sys
import time
import types
from pathlib import Path

engine, inp, mode, outp = sys.argv[1:5]
ROOT = Path(__file__).resolve().parent.parent
PKG = ROOT.parent / "neonize" / "neonize"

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
if engine == "oracle":
    dl = types.ModuleType("neonize.download")
    dl.ensure_wwebp_rs = lambda: None
    dl.download_wwebp_rs = lambda: None
    sys.modules["neonize.download"] = dl


def load(modname, path):
    spec = importlib.util.spec_from_file_location(modname, path)
    mod = importlib.util.module_from_spec(spec)
    sys.modules[modname] = mod
    spec.loader.exec_module(mod)
    return mod


load("neonize.utils.platform", PKG / "utils/platform.py")
if engine != "oracle":
    load("neonize.download", PKG / "download.py")
load("neonize.utils.iofile", PKG / "utils/iofile.py")
ff = load("neonize.utils.ffmpeg", PKG / "utils/ffmpeg.py")

# a real neonize add_exif payload (empty name/pack)
import json
d = {"sticker-pack-id": "com.snowcorp.stickerly.android.stickercontentprovider b5e7275f-f1de-4137-961f-57becfad34f2",
     "sticker-pack-name": "", "sticker-pack-publisher": "",
     "android-app-store-link": "https://play.google.com/store/apps/details?id=com.marsvard.stickermakerforwhatsapp",
     "ios-app-store-link": "https://itunes.apple.com/app/sticker-maker-studio/id1443326857"}
head = bytes.fromhex("49 49 2A 00 08 00 00 00 01 00 41 57 07 00 00 00 00 00 16 00 00 00")
jb = json.dumps(d).encode()
e = head + jb
EXIF = e[:14] + len(jb).to_bytes(4, "little") + e[18:]

kwargs = dict(animated_gif=True, exif=EXIF)
if mode == "full":
    kwargs.update(enforce_full_duration=True, enforce_not_broken=True)
elif mode == "notbroken":
    kwargs.update(enforce_not_broken=True)
inst = ff.FFmpeg(inp)
t0 = time.perf_counter()
data = inst.cv_to_webp(**kwargs)
elapsed = time.perf_counter() - t0
Path(outp).write_bytes(data)
info = subprocess.run(["webpmux", "-info", outp], capture_output=True, text=True).stdout
frames = [l.split()[-1] for l in info.splitlines() if "Number of frames" in l]
print(f"{engine} {mode} {Path(inp).name}: {elapsed:.2f}s {len(data)}B frames={frames[0] if frames else 1} exif_embedded={inst.exif_embedded}")
