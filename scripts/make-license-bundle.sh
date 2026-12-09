#!/bin/sh
# Assemble the third-party license bundle shipped with the
# release binaries (wwebp-rs-LICENSES.txt asset). Sources are
# the texts in licenses/ plus this repo's Apache-2.0 LICENSE.
set -eu
cd "$(dirname "$0")/.."

OUT="${1:-wwebp-rs-LICENSES.txt}"
{
  cat <<'EOF'
wwebp-rs third-party licenses
=============================

The wwebp-rs release binaries statically link the libraries
below. This file collects their license texts (PLAN decision 2:
LGPL compliance for the static FFmpeg build).

Components:
  * wwebp-rs itself ........................ Apache-2.0
  * FFmpeg 9.1 (libavcodec/libavformat/
    libavutil/libswscale, vendored build) .. LGPL-2.1-or-later
  * libwebp (via webpx/libwebp-sys) ........ BSD-3-Clause
  * libvpx 1.16.0 (decoders only) .......... BSD-3-Clause

FFmpeg sources: https://ffmpeg.org/
libwebp sources: https://chromium.googlesource.com/webp/libwebp
libvpx sources: https://chromium.googlesource.com/webm/libvpx

EOF
  echo "======================================================================"
  echo "wwebp-rs — Apache License 2.0 (full text: LICENSE in the repository;"
  echo "https://www.apache.org/licenses/LICENSE-2.0)"
  echo "======================================================================"
  echo
  cat LICENSE
  echo
  echo "======================================================================"
  echo "FFmpeg 9.1 — GNU Lesser General Public License v2.1"
  echo "(FFmpeg is distributed under LGPL-2.1-or-later as built here:"
  echo "no GPL components are enabled.)"
  echo "======================================================================"
  echo
  cat licenses/LGPL-2.1.txt
  echo
  echo "======================================================================"
  echo "libwebp — BSD 3-Clause License"
  echo "======================================================================"
  echo
  cat licenses/libwebp.txt
  echo
  echo "======================================================================"
  echo "libvpx 1.16.0 — BSD 3-Clause License"
  echo "======================================================================"
  echo
  cat licenses/libvpx.txt
} > "$OUT"
echo "wrote $OUT ($(wc -c < "$OUT") bytes)"
