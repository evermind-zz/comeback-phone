#!/usr/bin/env bash
# Build the dependency chain for a cross-compiled baresip:
#   zlib -> libsodium -> mbedtls -> re (libre)
# Each goes into a per-target sysroot prefix under $PWD/deps/<TARGET>-<VARIANT>.

set -euo pipefail

JOBS="$(nproc)"
ROOT="$PWD"
SRC="$ROOT/deps-src"
mkdir -p "$SRC"

fetch() {
  local file="$1"; shift
  local dest="$SRC/$file" tmp="$SRC/$file.part" attempt url
  # Reuse only a complete gzip archive; a previous partial or an HTML error
  # page saved with HTTP 200 must not be trusted.
  if [ -f "$dest" ] && gzip -t "$dest" >/dev/null 2>&1; then
    return
  fi
  rm -f "$dest" "$tmp"
  for attempt in 1 2 3 4 5; do
    for url in "$@"; do
      if curl -fsSL --max-time 300 "$url" -o "$tmp" \
         && gzip -t "$tmp" >/dev/null 2>&1; then
        mv "$tmp" "$dest"
        return
      fi
      echo "download of $url failed (attempt $attempt), retrying" >&2
      rm -f "$tmp"
    done
    sleep $((attempt * 5))
  done
  echo "could not download $file" >&2
  exit 1
}

# Archives shared by every target. Several mirrors are listed because a single
# host (zlib.net in particular) can be unreachable from CI runners.
fetch zlib-1.3.1.tar.gz \
  https://github.com/madler/zlib/archive/refs/tags/v1.3.1.tar.gz \
  https://zlib.net/fossils/zlib-1.3.1.tar.gz
fetch libsodium-1.0.20.tar.gz \
  https://download.libsodium.org/libsodium/releases/libsodium-1.0.20.tar.gz \
  https://github.com/jedisct1/libsodium/releases/download/1.0.20-RELEASE/libsodium-1.0.20.tar.gz
fetch mbedtls-3.6.3.tar.gz \
  https://github.com/Mbed-TLS/mbedtls/archive/refs/tags/v3.6.3.tar.gz

# FETCH_ONLY prepares deps-src for the CI cache without needing a target.
if [ "${FETCH_ONLY:-0}" = 1 ]; then
  exit 0
fi

: "${TARGET:?TARGET is required}"
: "${CC_TARGET:?CC_TARGET is required}"
: "${VARIANT:?VARIANT is required}"

PREFIX="$ROOT/deps/$TARGET-$VARIANT"
mkdir -p "$PREFIX"

export CC="$CC_TARGET"
CXX_TARGET="${CC_TARGET%gcc}g++"
export CXX="$CXX_TARGET"
# Tool prefix defaults to the target triple; OpenWrt toolchains use their own.
TOOL_PREFIX="${TOOL_PREFIX:-${TARGET}-}"
export AR="${TOOL_PREFIX}ar"
export RANLIB="${TOOL_PREFIX}ranlib"
# EXTRA_CFLAGS lets the CI matrix tune for a specific device.
export CFLAGS="-O2 -fPIC ${EXTRA_CFLAGS:-}"
export PKG_CONFIG_PATH="$PREFIX/lib/pkgconfig:$PREFIX/share/pkgconfig"
export PKG_CONFIG_LIBDIR="$PREFIX/lib"

STATIC_ARGS=()
if [ "$VARIANT" = static ]; then
  STATIC_ARGS=(--disable-shared --enable-static)
fi

# --- zlib --------------------------------------------------------------------
rm -rf "$SRC/zlib-1.3.1"
tar -xzf "$SRC/zlib-1.3.1.tar.gz" -C "$SRC"
(
  cd "$SRC/zlib-1.3.1"
  CC="$CC" AR="$AR" CFLAGS="$CFLAGS" ./configure --prefix="$PREFIX" --static
  make -j"$JOBS"
  make install
)

# --- libsodium ---------------------------------------------------------------
rm -rf "$SRC/libsodium-1.0.20"
tar -xzf "$SRC/libsodium-1.0.20.tar.gz" -C "$SRC"
(
  cd "$SRC/libsodium-1.0.20"
  CC="$CC" CFLAGS="$CFLAGS" ./configure \
    --prefix="$PREFIX" --host="$TARGET" --disable-dependency-tracking \
    "${STATIC_ARGS[@]}"
  make -j"$JOBS"
  make install
)

# --- mbedTLS (replaces OpenSSL: far easier to cross-compile) -----------------
rm -rf "$SRC/mbedtls-3.6.3"
tar -xzf "$SRC/mbedtls-3.6.3.tar.gz" -C "$SRC"
(
  cd "$SRC/mbedtls-3.6.3"
  # mbedTLS has its own shared/static switches (BUILD_SHARED_LIBS is ignored)
  # and treats warnings as errors by default, which breaks on newer GCC.
  if [ "$VARIANT" = static ]; then
    MBED_SHARED=OFF; MBED_STATIC=ON
  else
    MBED_SHARED=ON; MBED_STATIC=OFF
  fi
  cmake -S . -B build-cross -G Ninja \
    -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_C_COMPILER="$CC" \
    -DCMAKE_CXX_COMPILER="$CXX" \
    -DCMAKE_INSTALL_PREFIX="$PREFIX" \
    -DENABLE_PROGRAMS=OFF -DENABLE_TESTING=OFF \
    -DMBEDTLS_FATAL_WARNINGS=OFF \
    -DUSE_SHARED_MBEDTLS_LIBRARY="$MBED_SHARED" \
    -DUSE_STATIC_MBEDTLS_LIBRARY="$MBED_STATIC"
  cmake --build build-cross -j"$JOBS"
  cmake --install build-cross
)

# --- re (libre) --------------------------------------------------------------
# Build from git: baresip main uses libre APIs newer than the v4.13.0 tarball.
# Pin a commit by default so releases are reproducible; override RE_REPO_REF.
RE_REPO_URL="${RE_REPO_URL:-https://github.com/baresip/re}"
RE_REPO_REF="${RE_REPO_REF:-1b904f70}"
rm -rf "$SRC/re-git"
# Blobless clone: the checkout below fetches only what the pinned commit needs.
git clone -q --filter=blob:none --no-checkout "$RE_REPO_URL" "$SRC/re-git"
git -C "$SRC/re-git" checkout -q "$RE_REPO_REF"
# re's USE_MBEDTLS path never links the mbedTLS libraries (it appends them to
# RE_LIBS before that list is reset), so libre.so ends up with unresolved
# mbedtls_* symbols. Apply the minimal fix for the pinned commit.
git -C "$SRC/re-git" apply "$ROOT/scripts/patches/re-mbedtls.patch"
(
  cd "$SRC/re-git"
  cmake -S . -B build-cross -G Ninja \
    -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_C_COMPILER="$CC" \
    -DCMAKE_CXX_COMPILER="$CXX" \
    -DCMAKE_INSTALL_PREFIX="$PREFIX" \
    -DCMAKE_PREFIX_PATH="$PREFIX" \
    -DCMAKE_LIBRARY_PATH="$PREFIX/lib" \
    -DUSE_OPENSSL=OFF -DUSE_MBEDTLS=ON \
    -DLIBRE_BUILD_SHARED=$([ "$VARIANT" = static ] && echo OFF || echo ON) \
    -DLIBRE_BUILD_STATIC=$([ "$VARIANT" = static ] && echo ON || echo OFF)
  cmake --build build-cross -j"$JOBS"
  cmake --install build-cross
)

echo "Dependencies for $TARGET-$VARIANT installed to $PREFIX"
