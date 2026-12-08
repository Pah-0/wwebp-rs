#!/usr/bin/env bash
# M0 measurement: sewing + segment-vs-per-frame size overhead.
#
# For each corpus (testsrc2, gradients) at sticker spec (512x512 pad,
# fps=15, q75, method 4, 4s = 60 frames), build:
#   single    one libwebp_anim encode of all frames (reference)
#   sewn2     two 30-frame segment encodes, sewn
#   sewn4     four 15-frame segment encodes, sewn
#   (a 1-frame *animation* segment variant is impossible with stock
#    tools: ffmpeg libwebp_anim and img2webp both collapse 1 frame
#    to a still -- so per-frame mode in practice is `stills`.)
#   stills    sixty cwebp stills wrapped as frames (per-frame mode)
# then validate every output with webpmux + ffprobe (independent of
# our parser) and compare sizes against `single`.
#
# Usage: scripts/m0_measure.sh    (builds release binary if missing)
set -euo pipefail
cd "$(dirname "$0")/.."

BIN=${BIN:-./target/release/wwebp-rs}
if [ ! -x "$BIN" ]; then
  cargo build --release
fi
PY=${PYTHON:-python3}
OUT=m0-out
FPS=15
NFRAMES=60

encode_anim() {  # $1 = dir with f%03d.png frames, $2 = out.webp
  ffmpeg -hide_banner -loglevel error -y -framerate $FPS -start_number 0 \
    -i "$1/f%03d.png" -vcodec libwebp_anim -preset picture \
    -q:v 75 -compression_level 4 -loop 0 "$2"
}

frames_count() {  # independent validation: webpmux frame count
  webpmux -info "$1" 2>/dev/null | grep -c ':' >/dev/null && \
    webpmux -info "$1" | awk '/Number of frames/{print $NF}'
}
ffprobe_frames() {
  ffprobe -v error -count_frames -select_streams v:0 \
    -show_entries stream=nb_read_frames,width,height \
    -of default=noprint_wrappers=1:nokey=1 "$1" | paste -sd' ' -
}

validate() {  # $1 file, $2 label
  local f=$1 label=$2
  local mux probe
  mux=$(frames_count "$f")
  probe=$(ffprobe_frames "$f")
  if [ "$mux" != "$NFRAMES" ]; then
    echo "VALIDATION FAILED ($label): webpmux frames=$mux expected $NFRAMES" >&2
    exit 1
  fi
  echo "  valid $label: webpmux=$mux frames; ffprobe: $probe"
}

subset_frames() {  # $1 src dir, $2 dst dir, $3 start(0-based), $4 count
  mkdir -p "$2"
  local i
  for ((i = 0; i < $4; i++)); do
    printf -v src '%s/f%03d.png' "$1" "$(( $3 + i ))"
    printf -v dst '%s/f%03d.png' "$2" "$i"
    cp "$src" "$dst"
  done
}

run_corpus() {  # $1 name, $2 lavfi source filter
  local name=$1 src=$2
  local dir=$OUT/$name
  local frames=$dir/frames
  mkdir -p "$frames"
  echo "=== corpus: $name ==="

  if [ ! -f "$frames/f059.png" ]; then
    # Same scale/pad chain as neonize cv_to_webp, without palettegen
    # (libwebp alpha handling replaces it per PLAN.md).
    ffmpeg -hide_banner -loglevel error -y -f lavfi -i "$src" \
      -vf "scale='if(gt(iw,ih),512,-1)':'if(gt(iw,ih),-1,512)',fps=$FPS,pad=512:512:-1:-1:color=white@0.0,format=rgba" \
      -frames:v $NFRAMES -start_number 0 "$frames/f%03d.png"
  fi

  # Reference: single encode.
  encode_anim "$frames" "$dir/single.webp"

  # Segment encodes.
  subset_frames "$frames" "$dir/seg2-a" 0 30
  subset_frames "$frames" "$dir/seg2-b" 30 30
  encode_anim "$dir/seg2-a" "$dir/seg2a.webp"
  encode_anim "$dir/seg2-b" "$dir/seg2b.webp"
  "$BIN" sew "$dir/sewn2.webp" "$dir/seg2a.webp" "$dir/seg2b.webp" >/dev/null
  $PY scripts/check_anmf.py concat "$dir/sewn2.webp" "$dir/seg2a.webp" "$dir/seg2b.webp"

  local segs=() i
  for i in 0 1 2 3; do
    subset_frames "$frames" "$dir/seg4-$i" "$((i * 15))" 15
    encode_anim "$dir/seg4-$i" "$dir/seg4_$i.webp"
    segs+=("$dir/seg4_$i.webp")
  done
  "$BIN" sew "$dir/sewn4.webp" "${segs[@]}" >/dev/null
  $PY scripts/check_anmf.py concat "$dir/sewn4.webp" "${segs[@]}"

  # Per-frame stills mode: cwebp stills wrapped by our wrap-stills.
  local stills=()
  for ((i = 0; i < NFRAMES; i++)); do
    printf -v s '%s/f%03d.webp' "$frames" "$i"
    printf -v p '%s/f%03d.png' "$frames" "$i"
    cwebp -quiet -q 75 -m 4 "$p" -o "$s"
    stills+=("$s")
  done
  "$BIN" wrap-stills --fps $FPS "$dir/stills.webp" "${stills[@]}" >/dev/null
  $PY scripts/check_anmf.py stillsub "$dir/stills.webp" "${stills[@]}"

  for v in single sewn2 sewn4 stills; do
    validate "$dir/$v.webp" "$name/$v"
  done

  local base
  base=$(stat -c%s "$dir/single.webp")
  echo "sizes ($name, single=$base bytes):"
  for v in single sewn2 sewn4 stills; do
    local sz pct
    sz=$(stat -c%s "$dir/$v.webp")
    pct=$($PY -c "print(f'{100.0*$sz/$base-100:+.2f}%')")
    printf '  %-8s %8d bytes  (%s vs single)\n' "$v" "$sz" "$pct"
  done
}

run_corpus testsrc2 "testsrc2=size=640x360:rate=30:duration=4"
run_corpus gradients "gradients=size=640x360:rate=30:duration=4"

echo "=== done. Outputs under $OUT/ (gitignored) ==="
