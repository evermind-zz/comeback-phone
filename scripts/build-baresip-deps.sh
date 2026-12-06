#!/usr/bin/env bash
# Build the dependency chain for a cross-compiled baresip:
#   zlib -> libsodium -> mbedtls -> re (libre)
# Each goes into a per-target sysroot prefix under $PWD/deps/<TARGET>-<VARIANT>.

set -euo pipefail

: "${TARGET:?TARGET is required}"
: "${CC_TARGET:?CC_TARGET is required}"
: "${VARIANT:?VARIANT is required}"

JOBS="$(nproc)"
ROOT="$PWD"
PREFIX="$ROOT/deps/$TARGET-$VARIANT"
SRC="$ROOT/deps-src"
mkdir -p "$PREFIX" "$SRC"

export CC="$CC_TARGET"
export AR="${TARGET}-ar"
export RANLIB="${TARGET}-ranlib"
export CFLAGS="-O2 -fPIC"
export PKG_CONFIG_PATH="$PREFIX/lib/pkgconfig:$PREFIX/share/pkgconfig"
export PKG_CONFIG_LIBDIR="$PREFIX/lib"

STATIC_ARGS=()
if [ "$VARIANT" = static ]; then
  STATIC_ARGS=(--disable-shared --enable-static)
fi

fetch() {
  local url="$1" file="$2"
  [ -f "$SRC/$file" ] || curl -fsSL --retry 3 "$url" -o "$SRC/$file"
}

# --- zlib --------------------------------------------------------------------
fetch https://zlib.net/fossils/zlib-1.3.1.tar.gz zlib-1.3.1.tar.gz
rm -rf "$SRC/zlib-1.3.1"
tar -xzf "$SRC/zlib-1.3.1.tar.gz" -C "$SRC"
(
  cd "$SRC/zlib-1.3.1"
  CC="$CC" AR="$AR" CFLAGS="$CFLAGS" ./configure --prefix="$PREFIX" --static
  make -j"$JOBS"
  make install
)

# --- libsodium ---------------------------------------------------------------
fetch https://download.libsodium.org/libsodium/releases/libsodium-1.0.20.tar.gz libsodium-1.0.20.tar.gz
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
fetch https://github.com/Mbed-TLS/mbedtls/archive/refs/tags/v3.6.3.tar.gz mbedtls-3.6.3.tar.gz
rm -rf "$SRC/mbedtls-3.6.3"
tar -xzf "$SRC/mbedtls-3.6.3.tar.gz" -C "$SRC"
(
  cd "$SRC/mbedtls-3.6.3"
  cmake -S . -B build-cross -G Ninja \
    -DCMAKE_C_COMPILER="$CC" \
    -DCMAKE_INSTALL_PREFIX="$PREFIX" \
    -DENABLE_PROGRAMS=OFF -DENABLE_TESTING=OFF \
    -DBUILD_SHARED_LIBS=$([ "$VARIANT" = static ] && echo OFF || echo ON)
  cmake --build build-cross -j"$JOBS"
  cmake --install build-cross
)

# --- re (libre) --------------------------------------------------------------
fetch https://github.com/baresip/re/archive/refs/tags/v4.13.0.tar.gz re-4.13.0.tar.gz
rm -rf "$SRC/re-4.13.0"
tar -xzf "$SRC/re-4.13.0.tar.gz" -C "$SRC"
(
  cd "$SRC/re-4.13.0"
  cmake -S . -B build-cross -G Ninja \
    -DCMAKE_C_COMPILER="$CC" \
    -DCMAKE_INSTALL_PREFIX="$PREFIX" \
    -DCMAKE_PREFIX_PATH="$PREFIX" \
    -DUSE_OPENSSL=OFF -DUSE_MBEDTLS=ON \
    -DMINIMAL=ON \
    -DLIBRE_BUILD_SHARED=$([ "$VARIANT" = static ] && echo OFF || echo ON) \
    -DLIBRE_BUILD_STATIC=$([ "$VARIANT" = static ] && echo ON || echo OFF)
  cmake --build build-cross -j"$JOBS"
  cmake --install build-cross
)

echo "Dependencies for $TARGET-$VARIANT installed to $PREFIX"
