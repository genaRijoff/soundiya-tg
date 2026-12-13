#!/usr/bin/env bash
# Builds two packages for Yandex Station Mini 1 into dist/ (WSL Debian or any Debian/Ubuntu x86_64):
#   soundiya-mini1-bot-<date>.tar.gz  soundiya with STATE/JUMP (the fork's latest *-bot release,
#                                     or its branch bot-api before the first release)
#   soundiya-tg-armv7-<date>.tar.gz   this bot
# Usage: bash scripts/build.sh            (from the repository root)
# Override the soundiya source: SOUNDIYA_REPO=... SOUNDIYA_REF=... bash scripts/build.sh
set -Eeuo pipefail
trap 'echo "[error] line $LINENO: $BASH_COMMAND" >&2' ERR

ROOT=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
readonly ROOT
readonly SOUNDIYA_REPO=${SOUNDIYA_REPO:-https://github.com/genaRijoff/soundiya.git}
latest_bot_release() {
    { git ls-remote --tags --refs "$SOUNDIYA_REPO" 'v*-bot*' 2>/dev/null || true; } \
        | sed 's#.*refs/tags/##' | sort -V | tail -n 1
}
SOUNDIYA_REF=${SOUNDIYA_REF:-$(latest_bot_release)}
readonly SOUNDIYA_REF=${SOUNDIYA_REF:-bot-api}
readonly WORK="${HOME}/.cache/soundiya-tg-build"
readonly OUT="$ROOT/dist"
[[ -f "$ROOT/Cargo.toml" ]] || { echo "run from the soundiya-tg repository"; exit 1; }

echo "== packages"
SUDO=""; [[ $(id -u) -eq 0 ]] || SUDO=sudo
$SUDO apt-get update -qq
$SUDO apt-get install -y -qq build-essential curl git pkg-config python3 xz-utils bzip2 ca-certificates file libasound2-dev >/dev/null

if ! command -v rustup >/dev/null && [[ ! -x "${HOME}/.cargo/bin/rustup" ]]; then
    echo "== Rust (rustup minimal)"
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain none
fi
# shellcheck disable=SC1091
source "${HOME}/.cargo/env"

rm -rf "$WORK"
mkdir -p "$WORK" "$OUT"
TS=$(date +%Y%m%d-%H%M)

echo "== soundiya ($SOUNDIYA_REF)"
git clone -q --branch "$SOUNDIYA_REF" "$SOUNDIYA_REPO" "$WORK/soundiya"
cd "$WORK/soundiya"
git log --oneline -1
# `soundiya version` (and the station's login summary) name what was built: a fork release
# tag as is, anything else marked as a local build.
case $SOUNDIYA_REF in
    v*-bot*) export SOUNDIYA_RELEASE="$SOUNDIYA_REF" ;;
    *) export SOUNDIYA_RELEASE="$SOUNDIYA_REF, local" ;;
esac
chmod +x scripts/*.sh
cargo test --locked --bin soundiya
sh scripts/bootstrap-arm.sh
sh scripts/build-arm.sh
sh scripts/package.sh >/dev/null
cp dist/soundiya-armv7.tar.gz "$OUT/soundiya-mini1-bot-${TS}.tar.gz"

echo "== soundiya-tg"
cp -r "$ROOT" "$WORK/soundiya-tg"
cd "$WORK/soundiya-tg"
rm -rf dist target
cargo test --locked
bash scripts/package-arm.sh "$OUT/soundiya-tg-armv7-${TS}.tar.gz"

echo "== done:"
ls -l "$OUT"/*"${TS}".tar.gz
