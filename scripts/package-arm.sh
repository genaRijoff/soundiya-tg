#!/usr/bin/env bash
# Builds this bot for Yandex Station Mini 1 (ARMv7, glibc 2.23) and packs it for the installer:
#   bash scripts/package-arm.sh <out.tar.gz>
# The cross compiler is the one soundiya is built with (Linaro GCC 6.5, glibc 2.23), downloaded
# once into the same cache and checked by its SHA-256. Needs rustup with the armv7 target
# (rust-toolchain.toml lists it), curl, xz, python3 and file. Used by scripts/build.sh and by
# the release workflow.
set -Eeuo pipefail
trap 'echo "[error] line $LINENO: $BASH_COMMAND" >&2' ERR

OUT=${1:?usage: bash scripts/package-arm.sh <out.tar.gz>}
ROOT=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
readonly OUT ROOT
readonly CACHE="${XDG_CACHE_HOME:-$HOME/.cache}/spotiya"
readonly NAME=gcc-linaro-6.5.0-2018.12-x86_64_arm-linux-gnueabihf
readonly TOOLCHAIN="$CACHE/$NAME"
readonly URL="https://developer.arm.com/-/cdn-downloads/permalink/legacy-linaro-gnu-toolchains/6.5-2018.12/$NAME.tar.xz"
readonly SHA256=a84b1239765617f3192014cb259c05e32771a64a4c831cf89577fcd87918eacd
readonly TARGET=armv7-unknown-linux-gnueabihf

if [[ ! -x "$TOOLCHAIN/bin/arm-linux-gnueabihf-gcc" ]]; then
    echo "== ARM toolchain ($NAME)"
    mkdir -p "$CACHE/downloads"
    archive="$CACHE/downloads/$NAME.tar.xz"
    if [[ ! -f "$archive" ]]; then
        curl --fail --location --retry 3 --output "$archive.part" "$URL"
        mv "$archive.part" "$archive"
    fi
    if ! printf '%s  %s\n' "$SHA256" "$archive" | sha256sum --check --status; then
        rm -f "$archive"
        echo "the toolchain archive does not match its SHA-256; removed, run again" >&2
        exit 1
    fi
    mkdir -p "$TOOLCHAIN"
    tar -xJf "$archive" --strip-components=1 -C "$TOOLCHAIN"
fi

echo "== soundiya-tg for $TARGET"
cd "$ROOT"
export CARGO_TARGET_ARMV7_UNKNOWN_LINUX_GNUEABIHF_LINKER="$TOOLCHAIN/bin/arm-linux-gnueabihf-gcc"
export CC_armv7_unknown_linux_gnueabihf="$TOOLCHAIN/bin/arm-linux-gnueabihf-gcc"
export AR_armv7_unknown_linux_gnueabihf="$TOOLCHAIN/bin/arm-linux-gnueabihf-ar"
export CARGO_TARGET_ARMV7_UNKNOWN_LINUX_GNUEABIHF_RUSTFLAGS="-C target-cpu=cortex-a53 -C link-arg=-Wl,--gc-sections -C link-arg=-Wl,-z,max-page-size=4096"
cargo build --locked --release --target "$TARGET"
BIN="target/$TARGET/release/soundiya-tg"

# The station has glibc 2.23: the binary must not need anything newer.
python3 - "$TOOLCHAIN/bin/arm-linux-gnueabihf-readelf" "$BIN" <<'PY'
import re, subprocess, sys
text = subprocess.check_output([sys.argv[1], "--version-info", sys.argv[2]], text=True)
versions = set(re.findall(r"\bGLIBC_([0-9][0-9.]*)", text))
too_new = sorted(v for v in versions if tuple(map(int, v.split("."))) > (2, 23))
if not versions or too_new:
    raise SystemExit("glibc > 2.23 required: " + ", ".join(too_new or ["(no versions?)"]))
print("ABI ok: glibc <= 2.23")
PY
file "$BIN"

STAGE=$(mktemp -d)
trap 'rm -rf "$STAGE"' EXIT
PKG="$STAGE/soundiya-tg"
mkdir -p "$PKG" "$(dirname -- "$OUT")"
cp "$BIN" "$PKG/soundiya-tg"
cp packaging/install.sh packaging/run.sh packaging/start.sh packaging/stop.sh packaging/S99soundiya-tg "$PKG/"
chmod 755 "$PKG"/*
(cd "$PKG" && sha256sum soundiya-tg install.sh run.sh start.sh stop.sh S99soundiya-tg >SHA256SUMS)
tar -C "$STAGE" -czf "$OUT" soundiya-tg
echo "== packed: $OUT"
