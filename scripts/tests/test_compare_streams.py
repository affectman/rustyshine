import json
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts" / "Compare-Streams.ps1"
DEVICE = "aaaaaaaaaaaa"


def timeline(lossy):
    """A stream of 80 seconds; a lossy one loses ten packets and a frame in two of them."""
    lines = [{"type": "header", "schema_version": 1, "host_version": "1.7.0+test", "started_unix_ms": 1_000_000_000_000,
              "device": DEVICE, "application": "Desktop", "screen": "Console", "width": 3840, "height": 2160,
              "fps": 60, "codec": "HEVC", "bitrate_kbps": 74000}]
    for second in range(1, 81):
        bad = lossy and second in (20, 30)
        lines.append({"type": "second", "t": float(second), "send_fps": 60.0, "update_fps": 60.0, "video_mbps": 20.0,
                      "p95_ms": 10.0, "present_lag_p95_ms": None,
                      "client": {"reports": 2, "interval_ms": 1000, "expected": 1000, "lost": 10 if bad else 0,
                                 "fec_recovered": 0, "network_drops": 1 if bad else 0, "rtt_ms": 4.0, "jitter_ms": 2.0,
                                 "queue_drops": 0, "decoded": 60, "decoder_drops": 0, "decode_p95_ms": 5.0}})
    return lines


def device_report(audio_drops, counts=None, pacing=None):
    """What the device sends after a stream: its count of dropped audio grows to `audio_drops`.
    A player that counts its keyframe requests reports `counts`; an older one only what lets
    them be estimated: 60 frames a second received, 59 decoded and 20 frames dropped. A newer
    one also says how it hands frames to the screen."""
    sample = {"video_received_fps": 60.0, "video_rendered_callback_fps": 58.0, "video_submitted_fps": 59.0,
              "video_decoder_drops": 20, "reconnect_count": 0, "latency_ms": 30.0, **(counts or {})}
    profile = {"profile": {"fps": 60, "pacing": pacing}} if pacing else {}
    return [{"type": "header", "schema_version": 1, "os": "android", "device": {"manufacturer": "TCL", "model": "TV"},
             **profile},
            {"type": "sample", "elapsed_s": 5.0, "audio_drops": audio_drops // 8, **sample},
            {"type": "sample", "elapsed_s": 20.0, "audio_drops": audio_drops * 3 // 8, **sample},
            {"type": "sample", "elapsed_s": 80.0, "audio_drops": audio_drops, **sample},
            {"type": "summary", "elapsed_s": 80.0, "audio_drops": None, **{**sample, "latency_ms": None}}]


def write(path, lines):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("".join(json.dumps(line) + "\n" for line in lines), encoding="utf-8")


def archive(root, first_report=True):
    """An unpacked diagnostics archive: a run without the marks, one with them, one the system
    refused to mark, and streams that are not runs: short ones and another device's. The device
    sent the report of its first run only after a stream of two seconds that followed it."""
    saved = [1_000_000_080_000, 1_000_000_680_000, 1_000_001_280_000]
    for index, lossy in enumerate((True, False, True)):
        write(root / "timelines" / "network" / f"stream-{DEVICE}-{saved[index]}.jsonl", timeline(lossy))
    write(root / "timelines" / "network" / f"stream-{DEVICE}-{saved[0] + 2000}.jsonl", timeline(False)[:3])
    if first_report:
        write(root / "client-reports" / "network" / f"client-{DEVICE}-{saved[0] + 5000}.jsonl", device_report(80))
    # The second run is of a player that counts how it took the pauses of the network.
    counts = {"video_input_waits": 14, "video_keyframe_requests": 2, "video_skipped_frames": 9}
    write(root / "client-reports" / "network" / f"client-{DEVICE}-{saved[1] + 5000}.jsonl",
          device_report(0, counts, "low_latency"))
    write(root / "timelines" / "network" / f"stream-{DEVICE}-1000001400000.jsonl", timeline(True)[:20])
    write(root / "timelines" / "network" / "stream-bbbbbbbbbbbb-1000001500000.jsonl", timeline(True))
    negotiated = "INFO Stream negotiated: 3840×2160 at 60 FPS, Hevc, 74000 kbit/s (the client asked for 74000), FEC 20 %"
    refusal = "error=The dependency service or group failed to start. (os error 1068)"
    log = [negotiated, "INFO Stream started screen=Console",
           f'INFO Stream timeline saved file="stream-{DEVICE}-{saved[0]}.jsonl" seconds=80',
           negotiated, "INFO Stream started screen=Console",
           "INFO Stream datagrams carry a priority mark traffic=Video",
           "INFO Stream datagrams carry a priority mark traffic=Audio",
           f'INFO Stream timeline saved file="stream-{DEVICE}-{saved[1]}.jsonl" seconds=80',
           negotiated, "INFO Stream started screen=Console",
           f"WARN Stream datagrams go without a priority mark traffic=Video {refusal}",
           f"WARN Stream datagrams go without a priority mark traffic=Audio {refusal}",
           f'INFO Stream timeline saved file="stream-{DEVICE}-{saved[2]}.jsonl" seconds=80']
    (root / "logs" / "network").mkdir(parents=True)
    (root / "logs" / "network" / "network-1.log").write_text(
        "".join(f"2026-12-12T18:00:{index:02}.000000Z  {line}\n" for index, line in enumerate(log)), encoding="utf-8")


def compare(shell, path, *arguments):
    result = subprocess.run([shell, "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(SCRIPT), "-Path", str(path),
                             "-Device", DEVICE, *arguments], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=120)
    output = result.stdout.decode(errors="replace")
    if result.returncode:
        raise AssertionError(output)
    return output


def row(output, name):
    """The cells of a row of the table: two spaces or more part them."""
    line = next(line for line in output.splitlines() if line.startswith(name + "  "))
    return re.split(r"\s{2,}", line.strip())[1:]


@unittest.skipUnless(sys.platform == "win32", "reads the files of the Windows host with PowerShell")
class CompareStreamsTests(unittest.TestCase):
    def check(self, output):
        self.assertEqual(len(row(output, "started")), 3, output)
        self.assertEqual(row(output, "priority marks"), ["none", "video, audio", "none (refused: video, audio)"], output)
        self.assertEqual(row(output, "seconds reported"), ["70", "70", "70"], output)
        self.assertEqual(row(output, "packets lost, %"), ["0.029", "0.000", "0.029"], output)
        self.assertEqual(row(output, "seconds with loss"), ["2 (2.9 %)", "0 (0.0 %)", "2 (2.9 %)"], output)
        self.assertEqual(row(output, "frames lost to the network"),
                         ["2 (17.1/10 min)", "0 (0.0/10 min)", "2 (17.1/10 min)"], output)
        self.assertEqual(row(output, "RTT ms, median / p95 / max"), ["4.0 / 4.0 / 4.0"] * 3, output)
        self.assertEqual(row(output, "device"), ["TCL TV", "TCL TV", "-"], output)
        self.assertEqual(row(output, "frame pacing"), ["-", "low latency", "-"], output)
        self.assertEqual(row(output, "received / shown, frames/s"), ["60.0 / 58.0", "60.0 / 58.0", "-"], output)
        # The count grew from 30 at the first sample after the skipped start to 80 at the end.
        self.assertEqual(row(output, "audio packets dropped"), ["50 (428.6/10 min)", "0 (0.0/10 min)", "-"], output)
        # The older player of the first run does not count: 80 s of one frame a second less 20 dropped.
        self.assertEqual(row(output, "keyframes it asked for"), ["-", "2 (15.0/10 min)", "-"], output)
        self.assertEqual(row(output, "frames lost waiting for them"), ["~60 (450.0/10 min)", "9 (67.5/10 min)", "-"], output)
        self.assertEqual(row(output, "frames that waited for the decoder"), ["-", "14 (105.0/10 min)", "-"], output)
        self.assertIn("~: the player is too old to count these frames", output)
        self.assertIn("Mean of the runs: 2 without the marks -> 1 with them", output)
        # The first minute ends with the sample at 20 s and the second with the last one.
        minutes = output[output.index("minute by minute"):output.index("Mean of the runs")]
        self.assertEqual(minutes.count("received 60 60"), 2, output)
        self.assertEqual(minutes.count("shown    58 58"), 2, output)
        means = output[output.index("Mean of the runs"):]
        self.assertEqual(row(means, "packets lost, %"), ["0.03 -> 0.00"], output)
        self.assertEqual(row(means, "frames lost to the network /10 min"), ["17.14 -> 0.00"], output)
        self.assertEqual(row(means, "audio packets dropped /10 min"), ["428.57 -> 0.00"], output)
        self.assertEqual(row(means, "frames lost waiting for keyframes /10 min"), ["450.00 -> 67.50"], output)

    def test_runs_with_and_without_the_marks_are_read_from_an_unpacked_archive(self):
        with tempfile.TemporaryDirectory() as tmp:
            archive(Path(tmp))
            self.check(compare("powershell.exe", tmp))

    def test_an_archive_is_read_without_unpacking_it(self):
        with tempfile.TemporaryDirectory() as tmp:
            archive(Path(tmp) / "files")
            packed = shutil.make_archive(str(Path(tmp) / "Rustyshine-diagnostics-test"), "zip", Path(tmp) / "files")
            self.check(compare(shutil.which("pwsh") or "powershell.exe", packed))

    def test_fewer_streams_are_shown_on_request_and_streams_without_both_kinds_get_no_means(self):
        with tempfile.TemporaryDirectory() as tmp:
            archive(Path(tmp))
            output = compare("powershell.exe", tmp, "-Last", "1")
            self.assertEqual(row(output, "priority marks"), ["none (refused: video, audio)"], output)
            self.assertNotIn("Mean of the runs", output)

    def test_a_report_goes_to_the_stream_it_followed_and_not_to_an_earlier_one_of_that_length(self):
        with tempfile.TemporaryDirectory() as tmp:
            archive(Path(tmp), first_report=False)
            output = compare("powershell.exe", tmp)
            self.assertEqual(row(output, "device"), ["-", "TCL TV", "-"], output)

    def test_the_log_lines_the_script_reads_are_the_ones_the_host_writes(self):
        script = SCRIPT.read_text(encoding="utf-8")
        written = {"Stream datagrams carry a priority mark": "protocol/src/priority.rs",
                   "Stream datagrams go without a priority mark": "protocol/src/priority.rs",
                   "Stream negotiated": "src/host/controller.rs",
                   "Stream timeline saved": "src/host/controller.rs"}
        for phrase, source in written.items():
            self.assertIn(phrase, script)
            self.assertIn(phrase, (ROOT / source).read_text(encoding="utf-8"), f"{source} no longer logs it")


if __name__ == "__main__":
    unittest.main()
