#!/usr/bin/env bash
# M2 harness: size-control ladder parity.
#   ours:   wwebp-rs encode {single,not-broken,full-duration} on a 10s
#           clip that exceeds the 512,000-byte budget at q75/15fps.
#   oracle: neonize's own FFmpeg.cv_to_webp (scripts/neonize_oracle.py)
#           in the same modes -- selection-level comparison.
# Also: still-image path and --loop parity.
set -euo pipefail
cd "$(dirname "$0")/.."

BIN=${BIN:-./target/release/wwebp-rs}
[ -x "$BIN" ] || cargo build --release
PY=${PYTHON:-python3}
OUT=m2-out
mkdir -p "$OUT"
MAXB=512000

[ -f "$OUT/ladder10.mp4" ] || ffmpeg -hide_banner -loglevel error -y -f lavfi \
  -i testsrc2=size=640x360:rate=30:duration=10 \
  -c:v libx264 -pix_fmt yuv420p -crf 18 "$OUT/ladder10.mp4"
[ -f "$OUT/still.png" ] || ffmpeg -hide_banner -loglevel error -y -f lavfi \
  -i testsrc2=size=640x360:rate=1:duration=1 -frames:v 1 "$OUT/still.png"

info_line() { # $1 file -> "frames duration_ms loop"
  local f=$1 frames dur loop
  frames=$(webpmux -info "$f" | awk '/Number of frames/{print $NF}')
  loop=$(webpmux -info "$f" | awk '/Loop Count/{print $NF}')
  dur=$($BIN info "$f" 2>/dev/null | grep -oE 'total_duration=[0-9]+ms' | cut -d= -f2 | tr -d 'ms' || echo NA)
  echo "frames=${frames:-?} duration_ms=${dur:-NA} loop=${loop:-NA}"
}
check_le() { # $1 label $2 bytes $3 max
  if [ "$2" -gt "$3" ]; then echo "FAIL: $1 = $2 bytes > budget $3" >&2; exit 1; fi
  echo "  ok: $1 = $2 bytes <= $3"
}

echo "=== ours: ladder10 (10s, budget $MAXB) ==="
$BIN encode --input "$OUT/ladder10.mp4" --output "$OUT/single.webp" 2>"$OUT/single.log"
$BIN encode --input "$OUT/ladder10.mp4" --output "$OUT/notbroken.webp" --enforce-not-broken 2>"$OUT/notbroken.log"
$BIN encode --input "$OUT/ladder10.mp4" --output "$OUT/full.webp" --enforce-full-duration 2>"$OUT/full.log"
for v in single notbroken full; do
  echo "$v: $(stat -c%s "$OUT/$v.webp") bytes, $(info_line "$OUT/$v.webp")"
done
check_le "notbroken" "$(stat -c%s "$OUT/notbroken.webp")" $MAXB
check_le "full" "$(stat -c%s "$OUT/full.webp")" $MAXB
# full-duration must keep ~10s of animation (fps may step down):
fdur=$($BIN info "$OUT/full.webp" | grep -oE 'total_duration=[0-9]+' | cut -d= -f2)
if [ "$fdur" -lt 9900 ] || [ "$fdur" -gt 10100 ]; then
  echo "FAIL: full duration ${fdur}ms not ~10000ms" >&2; exit 1
fi
echo "  ok: full duration ${fdur}ms"

echo "=== oracle: neonize cv_to_webp (same modes; may take minutes) ==="
oracle_ok=1
for mode in single not-broken full-duration; do
  if timeout 1200 $PY scripts/neonize_oracle.py "$OUT/ladder10.mp4" "$OUT/oracle-$mode.webp" "$mode" >"$OUT/oracle-$mode.log" 2>&1; then
    echo "oracle-$mode: $(stat -c%s "$OUT/oracle-$mode.webp") bytes, $(info_line "$OUT/oracle-$mode.webp")"
  else
    echo "oracle-$mode: SKIPPED/FAILED (see $OUT/oracle-$mode.log)"; oracle_ok=0
  fi
done
if [ "$oracle_ok" = 1 ]; then
  if [ -f "$OUT/oracle-full-duration.webp" ]; then
    psnr=$(ffmpeg -hide_banner -i "$OUT/full.webp" -i "$OUT/oracle-full-duration.webp" \
      -filter_complex "[0:v]setpts=N/(10*TB)[a];[1:v]setpts=N/(10*TB)[b];[a][b]psnr" \
      -f null - 2>&1 | grep -oE 'average:[0-9.]+' | tail -n1 || echo NA)
    echo "ours-full vs oracle-full: PSNR ${psnr}"
  fi
fi

echo "=== still-image path ==="
$BIN encode --input "$OUT/still.png" --output "$OUT/still.webp" --enforce-full-duration 2>"$OUT/still.log"
echo "still: $(stat -c%s "$OUT/still.webp") bytes; webpmux: $(webpmux -info "$OUT/still.webp" | head -n 2 | tail -n 1)"
check_le "still" "$(stat -c%s "$OUT/still.webp")" $MAXB
if webpmux -info "$OUT/still.webp" | grep -q 'animation'; then
  echo "FAIL: still output is animated" >&2; exit 1
fi
echo "  ok: still output is a static WebP"

echo "=== loop parity ==="
$BIN encode --input "$OUT/ladder10.mp4" --output "$OUT/loop3.webp" --loop 3 --max-seconds 2 2>/dev/null
loop=$(webpmux -info "$OUT/loop3.webp" | awk '/Loop Count/{print $NF}')
echo "loop3: Loop Count=$loop"
[ "$loop" = 3 ] || { echo "FAIL: expected loop 3" >&2; exit 1; }

echo "=== M2 harness PASS (ours) ==="
