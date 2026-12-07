"""Independently decode RGB from the same encoded output sent to Moonlight."""
import json
import shutil
import subprocess
import unittest
from itertools import product
from unittest.mock import patch

from gi.repository import GLib
from media import Streams, VIDEO_HEADER


@unittest.skipUnless(shutil.which("ffmpeg") and shutil.which("ffprobe"), "requires FFmpeg")
class ColorTests(unittest.TestCase):
    def encoded_swatch(self, rgb, full, matrix):
        loop = GLib.MainLoop()
        frames, errors = [], []
        def emit(tag, payload):
            if tag == b"V":
                frames.append(b"".join(payload)[VIDEO_HEADER.size:])
                if len(frames) == 8:
                    loop.quit()

        def failed(reason):
            errors.append(reason)
            loop.quit()

        streams = Streams(emit, failed)
        timer = GLib.timeout_source_new_seconds(5)
        timer.set_callback(lambda *_: loop.quit() or False)
        timer.attach(None)
        try:
            with patch("media.choose_encoder", return_value="openh264enc"):
                streams.start_video(None, 320, 240, 30, 3_000_000, full, test_source=True, color_space=matrix)
            source = streams.video.get_by_name("source")
            source.set_property("pattern", "solid-color")
            source.set_property("foreground-color", int.from_bytes(bytes([255, *rgb]), "big"))
            loop.run()
        finally:
            streams.stop()
            timer.destroy()
        self.assertFalse(errors, errors)
        self.assertGreaterEqual(len(frames), 8)
        return b"".join(frames)

    def test_openh264_signals_matrix_and_range_for_rgb_sdr(self):
        for full, matrix in product((False, True), ("bt601", "bt709")):
            for color in [(170, 48, 119), (32, 170, 102)]:
                with self.subTest(full=full, color=color, matrix=matrix):
                    data = self.encoded_swatch(color, full, matrix)
                    probe = subprocess.check_output(
                        ["ffprobe", "-v", "error", "-show_entries",
                         "stream=color_range,color_space,color_primaries,color_transfer", "-of", "json", "pipe:0"],
                        input=data, timeout=10)
                    name = "smpte170m" if matrix == "bt601" else "bt709"
                    self.assertEqual(json.loads(probe)["streams"][0], {
                        "color_range": "pc" if full else "tv", "color_space": name,
                        "color_primaries": name, "color_transfer": name,
                    })
                    pixels = subprocess.check_output(
                        ["ffmpeg", "-v", "error", "-i", "pipe:0", "-vf", r"select=eq(n\,7)",
                         "-frames:v", "1", "-pix_fmt", "rgb24", "-f", "rawvideo", "-"],
                        input=data, timeout=10)
                    center = (320 * 120 + 160) * 3
                    actual = tuple(pixels[center:center + 3])
                    self.assertEqual(len(actual), 3)
                    self.assertLessEqual(max(abs(a - b) for a, b in zip(color, actual)), 4, actual)
