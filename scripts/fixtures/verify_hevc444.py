"""Decode the offscreen NVENC HEVC fixture and verify per-pixel chroma."""
import argparse

import av
import numpy as np


def verify(path):
    with av.open(path, format="hevc") as container:
        frames = list(container.decode(video=0))
    if [frame.key_frame for frame in frames] != [True, False, True]:
        raise ValueError("Expected three frames and two requested keyframes")
    for frame in frames:
        if frame.format.name != "yuv444p" or (frame.width, frame.height) != (320, 180):
            raise ValueError(f"Unexpected decoded format or size: {frame}")
        deltas = []
        for plane in frame.planes[1:]:
            # Exclude image edges and any decoder stride padding.
            rows = np.frombuffer(plane, dtype=np.uint8).reshape(frame.height, plane.line_size)
            inner = rows[8:-8, 8:frame.width - 8]
            deltas.append(abs(float(inner[:, ::2].mean()) - float(inner[:, 1::2].mean())))
        if min(deltas) <= 70:
            raise ValueError(f"Single-pixel chroma stripes were lost: {deltas}")
        print(f"{frame.format.name} 320x180 U={deltas[0]:.1f} V={deltas[1]:.1f} key={frame.key_frame}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bitstream")
    verify(parser.parse_args().bitstream)
