#!/usr/bin/env bash
# M1 parity harness: wwebp-rs encode vs ffmpeg libwebp_anim references.
#
# References:
#   ref-plain  RGBA-first chain (format=rgba before pad, so the
#              transparent pad survives like production) +
#              libwebp_anim (preset picture q75 m4). This is the
#              encoder-parity comparator: same RGBA frames in.
#   ref-cv     neonize cv_to_webp's exact filter chain (incl.
#              palettegen/paletteuse) + same encoder settings,
#              without the -fs size cap. Production comparator.
# Metrics: sizes, wall time, PSNR/SSIM (ours vs refs) and PSNR vs
# ground-truth decoded frames (scripts/frame_psnr.py).
set -euo pipefail
cd "$(dirname "$0")/.."

BIN=${BIN:-./target/release/wwebp-rs}
[ -x "$BIN" ] || cargo build --release
PY=${PYTHON:-python3}
OUT=m1-out
IN=$OUT/inputs
mkdir -p "$IN" "$OUT"
chmod +x scripts/frame_psnr.py

VF_PIPE="scale='if(gt(iw,ih),512,-1)':'if(gt(iw,ih),-1,512)',fps=15,pad=512:512:-1:-1:color=white@0.0,format=rgba"
VF_PLAIN="scale='if(gt(iw,ih),512,-1)':'if(gt(iw,ih),-1,512)',fps=15,format=rgba,pad=512:512:-1:-1:color=white@0.0"
VF_CV="scale='if(gt(iw,ih),512,-1)':'if(gt(iw,ih),-1,512)',fps=15,pad=512:512:-1:-1:color=white@0.0,split[a][b];[a]palettegen=reserve_transparent=on:transparency_color=ffffff[p];[b][p]paletteuse"

gen_inputs() {
  if [ ! -f "$IN/testsrc.mp4" ]; then
    ffmpeg -hide_banner -loglevel error -y -f lavfi \
      -i testsrc2=size=640x360:rate=30:duration=4 \
      -c:v libx264 -pix_fmt yuv420p -crf 18 "$IN/testsrc.mp4"
  fi
  if [ ! -f "$IN/gradients.mp4" ]; then
    ffmpeg -hide_banner -loglevel error -y -f lavfi \
      -i gradients=size=640x360:rate=30:duration=4 \
      -c:v libx264 -pix_fmt yuv420p -crf 18 "$IN/gradients.mp4"
  fi
  # Transparent-content corpus as an RGBA PNG sequence: this ffmpeg's
  # libvpx-vp9 drops alpha (no alpha option, pix_fmt comes out
  # yuv420p even with -lossless 1), so a VP9-webm alpha corpus isn't
  # producible here. PNG sequence exercises the same decode path.
  if [ ! -f "$IN/alpha-frames/f060.png" ]; then
    mkdir -p "$IN/alpha-frames"
    ffmpeg -hide_banner -loglevel error -y \
      -f lavfi -i color=black@0.0:size=640x360:rate=15:duration=4 \
      -f lavfi -i testsrc2=size=320x180:rate=15:duration=4 \
      -filter_complex "[0][1]overlay=x='t*60':y=90:format=auto,format=rgba" \
      -frames:v 60 "$IN/alpha-frames/f%03d.png"
  fi
  if [ ! -f "$IN/testsrc.gif" ]; then
    ffmpeg -hide_banner -loglevel error -y -f lavfi \
      -i testsrc2=size=640x360:rate=30:duration=4 \
      -vf "fps=15,scale=512:288:flags=lanczos,split[s0][s1];[s0]palettegen[p];[s1][p]paletteuse" \
      "$IN/testsrc.gif"
  fi
}

timed() { # runs $TIMED_CMD, prints elapsed seconds
  local start end
  start=$(date +%s%N)
  eval "$TIMED_CMD"
  end=$(date +%s%N)
  python3 -c "print(f'{($end-$start)/1e9:.2f}')"
}

metric() { # $1 ours $2 ref -> PSNR/SSIM with normalized timestamps
  local psnr ssim
  psnr=$(ffmpeg -hide_banner -i "$1" -i "$2" \
    -filter_complex "[0:v]setpts=N/(15*TB)[a];[1:v]setpts=N/(15*TB)[b];[a][b]psnr" \
    -f null - 2>&1 | grep -oE 'average:[0-9.]+' | tail -n1 | cut -d: -f2 || echo NA)
  ssim=$(ffmpeg -hide_banner -i "$1" -i "$2" \
    -filter_complex "[0:v]setpts=N/(15*TB)[a];[1:v]setpts=N/(15*TB)[b];[a][b]ssim" \
    -f null - 2>&1 | grep -oE 'All:[0-9.]+ \([0-9.]+\)' | tail -n1 || echo NA)
  echo "PSNRavg=${psnr:-NA} SSIM=${ssim:-NA}"
}

run_corpus() { # $1 name, $2 input (may be a %03d pattern)
  local name=$1 input=$2 dir=$OUT/$1
  mkdir -p "$dir"
  echo "=== $name ($input) ==="

  TIMED_CMD="ffmpeg -hide_banner -loglevel error -y -i '$input' -vf \"$VF_PLAIN\" -vcodec libwebp_anim -preset picture -q:v 75 -compression_level 4 -loop 0 '$dir/ref-plain.webp'"
  local t_plain; t_plain=$(timed)
  TIMED_CMD="ffmpeg -hide_banner -loglevel error -y -i '$input' -vf \"$VF_CV\" -vcodec libwebp_anim -preset picture -q:v 75 -compression_level 4 -loop 0 '$dir/ref-cv.webp'"
  local t_cv; t_cv=$(timed)
  TIMED_CMD="'$BIN' encode --input '$input' --output '$dir/ours.webp' --fps 15 --quality 75 2>'$dir/ours.log'"
  local t_ours; t_ours=$(timed)

  local s_plain s_cv s_ours frames
  s_plain=$(stat -c%s "$dir/ref-plain.webp")
  s_cv=$(stat -c%s "$dir/ref-cv.webp")
  s_ours=$(stat -c%s "$dir/ours.webp")
  frames=$(webpmux -info "$dir/ours.webp" | awk '/Number of frames/{print $NF}')
  echo "  frames=$frames  ours=${s_ours}B (${t_ours}s)  ref-plain=${s_plain}B (${t_plain}s)  ref-cv=${s_cv}B (${t_cv}s)"
  python3 -c "
for label, sz in [('vs ref-plain', $s_plain), ('vs ref-cv', $s_cv)]:
    print(f'  size {label}: {100.0*$s_ours/sz-100:+.2f}%')"
  echo "  ours vs ref-plain: $(metric "$dir/ours.webp" "$dir/ref-plain.webp")"
  echo "  ours vs ref-cv:    $(metric "$dir/ours.webp" "$dir/ref-cv.webp")"

  ffmpeg -hide_banner -loglevel error -y -i "$input" -vf "$VF_PIPE" \
    -f rawvideo -pix_fmt rgba "$dir/gt.rgba"
  $PY scripts/frame_psnr.py 512 512 "$dir/gt.rgba" \
    "$dir/ours.webp" "$dir/ref-plain.webp" "$dir/ref-cv.webp" | sed 's/^/  /'
  rm -f "$dir/gt.rgba"
}

gen_inputs
run_corpus testsrc "$IN/testsrc.mp4"
run_corpus gradients "$IN/gradients.mp4"
run_corpus transparent "$IN/alpha-frames/f%03d.png"
run_corpus gif "$IN/testsrc.gif"
echo "=== done. Outputs under $OUT/ (gitignored) ==="
