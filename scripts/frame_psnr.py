#!/usr/bin/env python3
"""PSNR of decoded WebP files against ground-truth raw RGBA frames.

Usage: frame_psnr.py <width> <height> <gt.rgba> <file.webp> [...]

Decodes each WebP with ffmpeg to raw RGBA and computes PSNR vs the
ground-truth frames (sampled every 16th byte for speed; uniform
sampling, accurate to ~0.1 dB).
"""
import math
import subprocess
import sys


def decode_webp(path):
    return subprocess.run(
        ["ffmpeg", "-v", "error", "-i", path, "-f", "rawvideo",
         "-pix_fmt", "rgba", "-"],
        capture_output=True, check=True).stdout


def main():
    w, h = int(sys.argv[1]), int(sys.argv[2])
    gt = open(sys.argv[3], "rb").read()
    fs = w * h * 4
    gt_frames = len(gt) // fs
    print(f"ground truth: {gt_frames} frames {w}x{h}")
    for path in sys.argv[4:]:
        data = decode_webp(path)
        n = min(gt_frames, len(data) // fs)
        a, b = gt[: n * fs], data[: n * fs]
        # Sample every 16th pixel; only count pixels where the GT
        # alpha is opaque -- RGB under alpha=0 is discarded by the
        # WebP encoder and is invisible, so comparing it would
        # dominate the metric with meaningless pad-area differences.
        se = 0
        cnt = 0
        for off in range(0, len(a), 64):
            if a[off + 3] == 0:
                continue
            for c in range(4):
                d = a[off + c] - b[off + c]
                se += d * d
                cnt += 1
        mse = se / cnt if cnt else 0.0
        psnr = 99.0 if mse == 0 else 10 * math.log10(255 * 255 / mse)
        flag = "" if len(data) // fs == gt_frames else f" (frame count differs: {len(data)//fs})"
        print(f"  {path}: PSNR vs GT = {psnr:.2f} dB over {n} frames ({100*(cnt//4)//max(1,len(a)//64)}% of sampled pixels opaque){flag}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
