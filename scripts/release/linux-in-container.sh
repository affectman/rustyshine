#!/usr/bin/env bash
set -euo pipefail

[[ "$(uname -sm)" == "Linux x86_64" ]] || { echo "Run in an x86_64 Linux image" >&2; exit 1; }
work=$(mktemp -d)
cd "$work"
git init --quiet
git fetch --quiet /inputs/source.bundle HEAD
git checkout --quiet --detach FETCH_HEAD

cp -R -- /inputs/panel-dist ui/dist
touch ui/dist/{index.html,panel.css,panel.js}
export CARGO_TARGET_DIR="$work/target"
bash scripts/package-linux.sh
cp -- "$CARGO_TARGET_DIR/package/Rustyshine-linux-x64.tar.gz" /output/
