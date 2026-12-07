#!/usr/bin/env bash
set -euo pipefail
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
frameworks=(AppKit Foundation CoreFoundation CoreGraphics CoreMedia CoreVideo VideoToolbox ScreenCaptureKit ApplicationServices AudioToolbox)
args=()
for framework in "${frameworks[@]}"; do args+=(-framework "$framework"); done
xcrun clang -fobjc-arc -fblocks scripts/tests/macos_capture.m "${args[@]}" -o "$work/check"
"$work/check" > "$work/stream.h264"
ffmpeg -loglevel error -i "$work/stream.h264" -fps_mode passthrough -f rawvideo -pix_fmt gray "$work/gray"
python3 - "$work/gray" <<'PY'
from pathlib import Path
import sys

frame = 128 * 128
data = Path(sys.argv[1]).read_bytes()
assert len(data) == 6 * frame, len(data)
for index in range(6):
    pixels = data[index * frame:(index + 1) * frame]
    if index in (2, 4):
        assert max(pixels) < 8, max(pixels)
    else:
        assert min(pixels) > 100, min(pixels)
PY
