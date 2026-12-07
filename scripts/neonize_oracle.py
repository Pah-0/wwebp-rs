#!/usr/bin/env python3
"""Run neonize's own FFmpeg.cv_to_webp as the M2 ladder oracle.

Loads neonize/utils/ffmpeg.py by path with light stubs (the package
__init__ pulls in unavailable deps like linkpreview; utils/log.py
pulls generated protobufs -- neither is needed by ffmpeg.py itself).
Usage: neonize_oracle.py <input> <output.webp> <mode>
  mode: single | not-broken | full-duration
"""
import importlib.util
import logging
import sys
import types

BASE = "/data/data/com.termux/files/home/work/neonize/neonize/utils"

for name in ("neonize", "neonize.utils"):
    m = types.ModuleType(name)
    m.__path__ = []
    sys.modules[name] = m
log_mod = types.ModuleType("neonize.utils.log")
log_mod.log = logging.getLogger("neonize.stub")
sys.modules["neonize.utils.log"] = log_mod
for stub in ("httpx", "requests"):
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


load("neonize.utils.iofile", f"{BASE}/iofile.py")
ff = load("neonize.utils.ffmpeg", f"{BASE}/ffmpeg.py")

inp, outp, mode = sys.argv[1], sys.argv[2], sys.argv[3]
kwargs = dict(enforce_not_broken=(mode == "not-broken"),
              enforce_full_duration=(mode == "full-duration"))
data = ff.FFmpeg(inp).cv_to_webp(**kwargs)
open(outp, "wb").write(data)
print(f"oracle {mode}: {len(data)} bytes -> {outp}")
