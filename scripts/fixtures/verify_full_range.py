"""Decode full-range SDR test bitstreams of AMF with FFmpeg through PyAV.

A stream whose pixels are full range must say so in its VUI, or a decoder takes them
as limited and crushes the shadows and clips the highlights.
"""

import argparse
import pathlib

import av

# AVColorRange and AVColorSpace values as PyAV reports them.
FULL_RANGE = 2
BT709 = 1


def verify(path):
    path = pathlib.Path(path)
    form = {".h264": "h264", ".hevc": "hevc"}[path.suffix]
    with av.open(str(path), format=form) as container:
        frames = list(container.decode(video=0))
    if not frames:
        raise ValueError(f"{path.name}: no frame decoded")
    for frame in frames:
        if (frame.color_range, frame.colorspace) != (FULL_RANGE, BT709):
            raise ValueError(
                f"{path.name}: range {frame.color_range}, matrix {frame.colorspace}; "
                f"expected full range ({FULL_RANGE}) and BT.709 ({BT709})"
            )
    print(f"Verified {path.name}: full range, BT.709")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("bitstreams", nargs="+")
    for bitstream in parser.parse_args().bitstreams:
        verify(bitstream)
