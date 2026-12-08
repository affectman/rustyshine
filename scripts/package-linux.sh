#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."
[[ $(uname -sm) == "Linux x86_64" ]] || { echo "Run on x86_64 Linux" >&2; exit 1; }
OPUS_STATIC=1 LIBOPUS_NO_PKG=1 cargo build --locked --release
out=${CARGO_TARGET_DIR:-target}
dest="$out/package"
mkdir -p "$dest"
stage=$(mktemp -d "$dest/linux-stage.XXXXXXXX")
trap 'rm -r -- "$stage"' EXIT
mkdir "$stage/Rustyshine"
install -m 755 "$out/release/rustyshine" "$stage/Rustyshine/"
cp README.md LICENSE "$stage/Rustyshine/"
install -Dm644 docs/THIRD-PARTY.md "$stage/Rustyshine/docs/THIRD-PARTY.md"
install -Dm644 docs/images/panel-home.png "$stage/Rustyshine/docs/images/panel-home.png"
python3 scripts/package-notices.py x86_64-unknown-linux-gnu "$stage/Rustyshine/licenses"
tar -czf "$stage/package.tar.gz" -C "$stage" Rustyshine
mv -f "$stage/package.tar.gz" "$dest/Rustyshine-linux-x64.tar.gz"
printf '%s\n' "$dest/Rustyshine-linux-x64.tar.gz"
