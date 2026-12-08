#!/bin/sh
# Build a static libvpx for one cross target and install it to
# $LIBVPX_PREFIX, for the vendored FFmpeg build (see the
# LIBVPX_PREFIX handling in vendor/ffmpeg-sys-next/build.rs and
# the build-lib-vpx cargo feature). Used by the release
# workflows; also usable by hand.
#
# Required env:
#   LIBVPX_TARGET   libvpx configure target
#                   (e.g. arm64-linux-gcc, x86_64-win64-gcc,
#                   arm64-android-gcc)
#   LIBVPX_PREFIX   install prefix (absolute)
# Optional env:
#   LIBVPX_VERSION  release tag without leading v (default 1.16.0)
#   LIBVPX_CACHE    download/extract cache dir
#                   (default ~/.cache/libvpx-<version>)
#   CC / CXX        cross compilers (default: cc / cxx)
#   LIBVPX_EXTRA    extra ./configure args (space-separated)
set -eu

VERSION="${LIBVPX_VERSION:-1.16.0}"
SHA256="7a479a3c66b9f5d5542a4c6a1b7d3768a983b1e5c14c60a9396edc9b649e015c"
: "${LIBVPX_TARGET:?LIBVPX_TARGET is required}"
: "${LIBVPX_PREFIX:?LIBVPX_PREFIX is required (absolute path)}"
case "$LIBVPX_PREFIX" in
  /*) ;;
  *) echo "LIBVPX_PREFIX must be absolute: $LIBVPX_PREFIX" >&2; exit 1 ;;
esac
export CC="${CC:-cc}"
export CXX="${CXX:-c++}"
# libvpx's configure link-tests with ${LD} (default: host gcc),
# which fails for any cross target. Default it to the compiler
# driver so the test links with the target toolchain.
export LD="${LD:-$CC}"
CACHE="${LIBVPX_CACHE:-$HOME/.cache/libvpx-$VERSION}"
SRC="$CACHE/src-$VERSION"
TGZ="$CACHE/libvpx-$VERSION.tar.gz"

mkdir -p "$CACHE"
if [ ! -f "$TGZ" ]; then
  echo "downloading libvpx v$VERSION"
  curl -fsSL "https://codeload.github.com/webmproject/libvpx/tar.gz/refs/tags/v$VERSION" -o "$TGZ.tmp"
  mv "$TGZ.tmp" "$TGZ"
fi
echo "$SHA256  $TGZ" | sha256sum -c - >/dev/null || {
  echo "libvpx tarball checksum mismatch" >&2; exit 1; }

rm -rf "$SRC"
mkdir -p "$SRC"
tar -xzf "$TGZ" -C "$SRC" --strip-components=1

cd "$SRC"
# Decoder-only build: FFmpeg needs just the VP8/VP9 decoders,
# and the encoders' C++ RTC sources do not cross-build with
# libc-less sysroots (e.g. musl clang has no C++ headers).
# shellcheck disable=SC2086
./configure \
  --target="$LIBVPX_TARGET" \
  --prefix="$LIBVPX_PREFIX" \
  --enable-static \
  --disable-shared \
  --disable-examples \
  --disable-tools \
  --disable-docs \
  --disable-unit-tests \
  --disable-vp8-encoder \
  --disable-vp9-encoder \
  --enable-pic \
  ${LIBVPX_EXTRA:-}

make -j"$(nproc)"
make install

echo "libvpx $LIBVPX_TARGET installed to $LIBVPX_PREFIX"
ls -l "$LIBVPX_PREFIX/lib/libvpx.a" "$LIBVPX_PREFIX/include/vpx/vpx_decoder.h"
