#!/usr/bin/env bash
# Cross-compile the baresip fork with the module set this project needs:
#   ctrl_tcp, netaudio, g711, stdio, menu, account, stun, ice, uuid
# Reads the fork from ./baresip (cloned by the workflow) and dependencies from
# ./deps/<TARGET>-<VARIANT> (built by build-baresip-deps.sh).

set -euo pipefail

: "${TARGET:?TARGET is required}"
: "${CC_TARGET:?CC_TARGET is required}"
: "${VARIANT:?VARIANT is required}"

JOBS="$(nproc)"
CXX_TARGET="${CC_TARGET%gcc}g++"
ROOT="$PWD"
PREFIX="$ROOT/deps/$TARGET-$VARIANT"
OUT="$ROOT/out/$TARGET-$VARIANT"
MODULES='ctrl_tcp;netaudio;g711;stdio;menu;account;stun;ice;uuid'

mkdir -p "$OUT"

STATIC=OFF
LINKER_FLAGS="-L$PREFIX/lib"
RPATH_FLAGS=""
PKG_FLAGS=()
if [ "$VARIANT" = static ]; then
  STATIC=ON
  LINKER_FLAGS="-static -L$PREFIX/lib"
  # Make pkg-config report libre's static-only dependencies (mbedTLS, zlib).
  PKG_FLAGS=(-DPKG_CONFIG_ARGN=--static)
else
  # Find libsodium/mbedtls/libre at runtime inside the package layout:
  #   bin/baresip                -> $ORIGIN/../lib
  #   lib/baresip/modules/*.so   -> $ORIGIN/../..
  # Use DT_RPATH (--disable-new-dtags) rather than DT_RUNPATH: RUNPATH is not
  # transitive, so libre.so's own NEEDED mbedTLS libraries would not be found
  # in the bundle.
  RPATH_FLAGS="-DCMAKE_INSTALL_RPATH=\$ORIGIN/../lib:\$ORIGIN/../.."
  LINKER_FLAGS="$LINKER_FLAGS -Wl,--disable-new-dtags"
  # Cross ld does not always search -L when resolving the transitive NEEDED
  # libraries of libre.so (libmbedcrypto etc.), so name the directory too.
  LINKER_FLAGS="$LINKER_FLAGS -Wl,-rpath-link,$PREFIX/lib"
fi

cmake -S baresip -B "build-$TARGET-$VARIANT" -G Ninja \
  -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_C_COMPILER="$CC_TARGET" \
  -DCMAKE_CXX_COMPILER="$CXX_TARGET" \
  -DCMAKE_C_FLAGS="${EXTRA_CFLAGS:-}" \
  -DCMAKE_INSTALL_PREFIX="$OUT" \
  -DCMAKE_PREFIX_PATH="$PREFIX" \
  -DCMAKE_LIBRARY_PATH="$PREFIX/lib" \
  -DCMAKE_INCLUDE_PATH="$PREFIX/include" \
  -DCMAKE_EXE_LINKER_FLAGS="$LINKER_FLAGS" \
  -DCMAKE_SHARED_LINKER_FLAGS="$LINKER_FLAGS" \
  -DCMAKE_MODULE_LINKER_FLAGS="$LINKER_FLAGS" \
  $RPATH_FLAGS \
  "${PKG_FLAGS[@]}" \
  -DSTATIC="$STATIC" \
  -DUSE_OPENSSL=OFF -DUSE_MBEDTLS=ON \
  -DMODULES="$MODULES"

cmake --build "build-$TARGET-$VARIANT" -j"$JOBS"
cmake --install "build-$TARGET-$VARIANT"

if [ "$VARIANT" = dynamic ]; then
  # The artifact must be self-contained: bundle the shared dependencies next to
  # baresip. The rpath set above looks them up in $ORIGIN/../lib.
  mkdir -p "$OUT/lib"
  for f in "$PREFIX"/lib/libre.so* \
           "$PREFIX"/lib/libsodium.so* \
           "$PREFIX"/lib/libmbedtls.so* \
           "$PREFIX"/lib/libmbedx509.so* \
           "$PREFIX"/lib/libmbedcrypto.so*; do
    [ -e "$f" ] || continue
    cp -a "$f" "$OUT/lib/"
  done
fi

echo "Baresip $TARGET-$VARIANT installed to $OUT"
