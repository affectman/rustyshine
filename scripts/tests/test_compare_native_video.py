from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "fixtures"))
try:
    from compare_native_video import pair
except ImportError:  # PyAV is not installed: the GPU tools are not used here.
    pair = None


@unittest.skipIf(pair is None, "needs PyAV")
class PairTests(unittest.TestCase):
    def test_same_names_pair_with_themselves(self):
        names = {"0-NVENC-H264-320x180-60", "2-AMF-H264-320x180-60"}
        self.assertEqual(pair(names, set(names)),
                         ([("0-NVENC-H264-320x180-60", "0-NVENC-H264-320x180-60"),
                           ("2-AMF-H264-320x180-60", "2-AMF-H264-320x180-60")], [], []))

    def test_a_shifted_adapter_index_finds_the_same_encoder_and_mode(self):
        names = {"0-NVENC-H264-320x180-60", "2-AMF-H264-320x180-60"}
        candidates = {"0-NVENC-H264-320x180-60", "2-NVENC-H264-320x180-60",
                      "3-AMF-H264-320x180-60"}
        pairs, missing, new = pair(names, candidates)
        self.assertIn(("2-AMF-H264-320x180-60", "3-AMF-H264-320x180-60"), pairs)
        self.assertEqual((missing, new), ([], []))

    def test_a_new_codec_is_new_and_a_lost_one_is_missing(self):
        names = {"2-AMF-H264-320x180-60", "0-NVENC-Hevc-2560x1440-120"}
        candidates = {"2-AMF-H264-320x180-60", "2-AMF-Hevc-2560x1440-120"}
        pairs, missing, new = pair(names, candidates)
        self.assertEqual(pairs, [("2-AMF-H264-320x180-60", "2-AMF-H264-320x180-60")])
        self.assertEqual(missing, ["0-NVENC-Hevc-2560x1440-120"])
        self.assertEqual(new, ["2-AMF-Hevc-2560x1440-120"])


if __name__ == "__main__":
    unittest.main()
