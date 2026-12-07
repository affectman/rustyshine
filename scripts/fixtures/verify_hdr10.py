"""Decode an HDR10 test bitstream of NVENC or AMF with FFmpeg through PyAV."""

import argparse
import struct

import av


def verify(path):
    with av.open(path, format="hevc") as container:
        decoder = container.streams.video[0].codec_context
        frames = list(container.decode(video=0))
        if decoder.profile != "Main 10" or [f.key_frame for f in frames] != [True, False, True]:
            raise ValueError("Expected Main 10 with an IDR, P frame and IDR")
        for frame in frames:
            if (frame.format.name, frame.width, frame.height) != ("yuv420p10le", 512, 256):
                raise ValueError("Expected 512×256 HEVC 10-bit 4:2:0")
            if (frame.color_range, frame.color_primaries, frame.color_trc, frame.colorspace) != (1, 9, 16, 9):
                raise ValueError("Expected limited range, BT.2020, ST 2084 and BT.2020-NCL")
            mastering = next(d for d in frame.side_data if d.type.name == "MASTERING_DISPLAY_METADATA")
            expected = (35400, 50000, 14600, 50000, 8500, 50000, 39850, 50000,
                        6550, 50000, 2300, 50000, 15635, 50000, 16450, 50000,
                        4, 10000, 10_000_000, 10_000, 1, 1)
            if struct.unpack("=22i", bytes(mastering)) != expected:
                raise ValueError("Unexpected HDR mastering metadata")
            planes = [bytes(plane) for plane in frame.planes]
            for i, target in enumerate(((64, 512, 512), (490, 512, 512), (571, 512, 512),
                                        (723, 512, 512), (855, 512, 512), (940, 512, 512),
                                        (325, 448, 598), (450, 432, 476))):
                center = i * 64 + 32
                actual = []
                for index, plane in enumerate(planes):
                    scale = 1 if index == 0 else 2
                    offset = frame.planes[index].line_size * (64 // scale) + 2 * (center // scale)
                    actual.append(struct.unpack_from("<H", plane, offset)[0])
                if any(abs(left - right) > 2 for left, right in zip(actual, target)):
                    raise ValueError(f"HDR patch {i} decoded as {actual}, expected {target}")
    print("Verified 3 Main 10 frames, HDR10 VUI and mastering SEI, 6 neutral and 2 color patches")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bitstream")
    verify(parser.parse_args().bitstream)
