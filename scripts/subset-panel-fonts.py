"""Build the panel's Fira Sans subsets.

The host panel shares Rustylight's type: Fira Sans for text and Fira Sans
Extra Condensed for all-caps headings. The CSP forbids data: URIs, so the
fonts ship as separate woff2 files embedded in the binary. This script keeps
Latin, Cyrillic and the punctuation the panel uses, which brings each face
from ~470 KB of TTF down to a few tens of KB.

Usage:
    python scripts/subset-panel-fonts.py [path-to-rustylight-fonts]

Requires fonttools and brotli (pip install fonttools brotli).
"""

from __future__ import annotations

import shutil
import sys
from pathlib import Path

from fontTools import subset

ROOT = Path(__file__).resolve().parent.parent
# The Rustylight checkout next to this one.
DEFAULT_SOURCE = ROOT.parent / "rustylight" / "clients" / "launcher" / "ui" / "fonts"
TARGET = ROOT / "ui" / "src" / "app" / "fonts"

FACES = {
    "FiraSans-Regular.ttf": "fira-sans-400.woff2",
    "FiraSans-Medium.ttf": "fira-sans-500.woff2",
    "FiraSans-SemiBold.ttf": "fira-sans-600.woff2",
    "FiraSansExtraCondensed-SemiBold.ttf": "fira-sans-xc-600.woff2",
    "FiraSansExtraCondensed-Bold.ttf": "fira-sans-xc-700.woff2",
}

# Basic Latin + Latin-1, Cyrillic, general punctuation (dashes, quotes,
# ellipsis, bullets), arrows, minus, multiplication sign, numero, ruble sign.
UNICODES = (
    "U+0000-00FF,U+0131,U+0152-0153,U+02C6,U+02DA,U+02DC,"
    "U+0400-045F,U+0490-0491,U+04B0-04B1,"
    "U+2000-206F,U+20BD,U+2116,U+2122,U+2190-2193,U+2212,U+2215,U+00D7"
)


def build(source: Path) -> None:
    TARGET.mkdir(parents=True, exist_ok=True)
    for name, out in FACES.items():
        options = subset.Options()
        options.flavor = "woff2"
        options.layout_features = ["*"]
        options.name_IDs = ["*"]
        options.hinting = False
        options.desubroutinize = True
        font = subset.load_font(str(source / name), options)
        subsetter = subset.Subsetter(options)
        subsetter.populate(unicodes=subset.parse_unicodes(UNICODES))
        subsetter.subset(font)
        subset.save_font(font, str(TARGET / out), options)
        print(f"{out}: {(TARGET / out).stat().st_size} bytes")
    shutil.copyfile(source / "OFL.txt", TARGET / "OFL.txt")


if __name__ == "__main__":
    build(Path(sys.argv[1]) if len(sys.argv) > 1 else DEFAULT_SOURCE)
