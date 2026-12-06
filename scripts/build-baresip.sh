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
ROOT="$PWD"
PREFIX="$ROOT/deps/$TARGET-$VARIANT"
OUT="$ROOT/out/$TARGET-$VARIANT"
MODULES='ctrl_tcp;netaudio;g711;stdio;menu;account;stun;ice;uuid'

mkdir -p "$OUT"

STATIC=OFF
LINKER_FLAGS=""
if [ "$VARIANT" = static ]; then
  STATIC=ON
  LINKER_FLAGS="-static"
fi

cmake -S baresip -B "build-$TARGET-$VARIANT" -G Ninja \
  -DCMAKE_C_COMPILER="$CC_TARGET" \
  -DCMAKE_INSTALL_PREFIX="$OUT" \
  -DCMAKE_PREFIX_PATH="$PREFIX" \
  -DCMAKE_EXE_LINKER_FLAGS="$LINKER_FLAGS" \
  -DSTATIC="$STATIC" \
  -DUSE_OPENSSL=OFF -DUSE_MBEDTLS=ON \
  -DMODULES="$MODULES"

cmake --build "build-$TARGET-$VARIANT" -j"$JOBS"
cmake --install "build-$TARGET-$VARIANT"

echo "Baresip $TARGET-$VARIANT installed to $OUT"
