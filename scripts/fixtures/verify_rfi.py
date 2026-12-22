"""Decode the NVENC reference invalidation fixtures with FFmpeg and compare recoveries.

Each fixture is decoded twice: every frame, and without the frames the client lost.
After recovery an invalidated stream must decode pixel-identically both ways, because
NVENC referenced only frames from before the loss. The control stream skipped the
invalidation, so its frames after the loss must differ: that shows the check can fail.
"""
import argparse
import json
import pathlib

import av
import numpy as np


def samples(frame, size):
    """The picture's samples without the padding that ends each line of a plane."""
    return np.concatenate([
        np.frombuffer(plane, np.uint8).reshape(plane.height, plane.line_size)[:, :plane.width * size].ravel()
        for plane in frame.planes])


def decode(codec, bitstream, units, drop_lost, pixels):
    decoder = av.CodecContext.create(codec, "r")
    decoder.thread_count = 1
    pictures = {}
    for unit in units:
        if drop_lost and unit["lost"]:
            continue
        packet = av.Packet(bitstream[unit["offset"]:unit["offset"] + unit["len"]])
        frames = decoder.decode(packet)
        if len(frames) > 1 or (not frames and not drop_lost):
            raise ValueError(f"Frame {unit['index']}: decoder returned {len(frames)} pictures")
        # FFmpeg's HEVC decoder drops a picture whose reference is missing; H.264 conceals it.
        if frames and frames[0].format.name != pixels:
            raise ValueError(f"Frame {unit['index']}: {frames[0].format.name}, expected {pixels}")
        pictures[unit["index"]] = samples(frames[0], 2 if pixels.endswith("10le") else 1) if frames else None
    if decoder.decode(None):
        raise ValueError("The low-delay stream held pictures back")
    return pictures


def verify(directory):
    results = []
    for manifest_path in sorted(pathlib.Path(directory).glob("rfi-*.json")):
        manifest = json.loads(manifest_path.read_text())
        bitstream = manifest_path.with_suffix(".bin").read_bytes()
        codec = manifest["codec"]
        pixels = "yuv420p10le" if manifest["ten_bits"] else "yuv420p"
        full = decode(codec, bitstream, manifest["units"], drop_lost=False, pixels=pixels)
        lossy = decode(codec, bitstream, manifest["units"], drop_lost=True, pixels=pixels)
        after = [i for i in lossy if i >= manifest["first_after_loss"]]
        differing = [i for i in after if lossy[i] is None or not np.array_equal(full[i], lossy[i])]
        name = manifest_path.stem
        if manifest["invalidated"] and differing:
            raise ValueError(f"{name}: frames {differing[:5]} decode differently after recovery")
        if not manifest["invalidated"] and not differing:
            raise ValueError(f"{name}: the control stream recovered without invalidation")
        results.append(name)
        print(f"{name}: {len(after)} frames after the loss, {len(differing)} differ")
    if len(results) != 6:
        raise ValueError(f"Expected six fixtures, found {results}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory")
    verify(parser.parse_args().directory)
