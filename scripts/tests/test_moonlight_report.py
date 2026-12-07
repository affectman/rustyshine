import json
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from moonlight_report import add_client, desktop_delivery, parse_mode, read_diagnostics, read_stats, session_fields, stream_diagnostics


MODE = parse_mode("1440p120-HEVC")


def sample(decode, render):
    return f"Decoding frame rate: {decode} FPS\nRendering frame rate: {render} FPS\n"


class MoonlightStatsTests(unittest.TestCase):
    def test_host_codec_matches_moonlight_h264_alias_only(self):
        mode = parse_mode("1080p60-H264")
        log = "Video stream is 1920x1080x60 (format 0x1)\n" + sample(60, 60)
        for codec, expected in [("H.264", "passed"), ("H264", "passed"), ("HEVC", "failed")]:
            with self.subTest(codec=codec):
                host = session_fields({"application": "Desktop", **mode, "codec": codec})
                self.assertEqual(read_stats(log, mode, host_session=host)["status"], expected)
        self.assertEqual(parse_mode("1920x1080-60-H.264"), mode)

    def test_desktop_delivery_counts_empty_seconds_and_excludes_partial_tail(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "desktop-updates.csv"
            rows = ["pid,frequency,acquired_qpc,event_qpc,last_present_qpc,outcome"]
            rows.append("3,1000,500,500,499,acquired")
            for tick in [*range(505, 623), *range(2505, 2622), *range(3505, 3623)]:
                rows.append(f"3,1000,{tick-1},{tick},{tick-3},sent")
            path.write_text("\n".join(rows), encoding="utf-8")
            result = desktop_delivery(path)
            self.assertEqual((result["full_seconds"], result["seconds_at_118_fps"]), (3, 1))
            self.assertEqual(result["present_to_sent_ms"]["p99"], 3)

    def test_1600p_acceptance_requires_host_windows_and_global_render_rate(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "run.json").write_text(json.dumps({"mode": "2560x1600-120-HEVC"}))
            updates = root / "desktop-updates.csv"
            with updates.open("w", encoding="utf-8") as stream:
                stream.write("pid,frequency,acquired_qpc,event_qpc,last_present_qpc,outcome\n")
                for second in range(300):
                    for frame in range(118):
                        tick = 1 + second * 1000 + frame * 8
                        stream.write(f"3,1000,{tick},{tick + 1},{tick},sent\n")
                stream.write("3,1000,300001,300001,300000,acquired\n")
            mode = "Video stream is 2560x1600x120 (format 0x100)\n"
            numbers = "Incoming frame rate from network: 120 FPS\n"
            global_stats = mode + "Global video stats\n" + numbers
            for log, expected in [(global_stats + sample(120, 118), "passed"),
                                  (global_stats + sample(120, 117.9), "failed"),
                                  (mode + numbers + sample(120, 120), "incomplete")]:
                with self.subTest(expected=expected):
                    report = add_client(root, log, desktop_updates=updates)
                    self.assertEqual(report["status"], expected)
                    self.assertEqual(report["desktop_delivery"]["seconds_at_118_fps"], 300)

    def test_repeated_decode_cannot_substitute_for_render(self):
        stats = read_stats("Decoding frame rate: 120 FPS\n" * 2, MODE)
        self.assertEqual(stats["status"], "incomplete")
        self.assertEqual(stats["missing"], ["sample 1: rendering_fps", "sample 2: rendering_fps"])

    def test_later_good_window_cannot_hide_early_stall(self):
        stats = read_stats(sample(120, 23) + sample(120, 120), MODE)
        self.assertEqual(stats["status"], "failed")
        self.assertEqual([w["rendering_fps"] for w in stats["windows"]], [23, 120])

    def test_missing_stages_in_adjacent_blocks_are_kept_separate(self):
        text = ("Incoming frame rate from network: 120 FPS\nDecoding frame rate: 120 FPS\n"
                "Global video stats\nIncoming frame rate from network: 120 FPS\nRendering frame rate: 120 FPS\n")
        stats = read_stats(text, MODE)
        self.assertEqual(stats["status"], "incomplete")
        self.assertEqual(stats["missing"], ["sample 1: rendering_fps", "sample 2: decoding_fps"])

    def test_global_stats_and_negotiated_mode(self):
        text = ("00:00:04 - SDL Info (0): Video stream is 2560x1440x120 (format 0x100)\n"
                "Global video stats\n------------------\nIncoming frame rate from network: 119.8 FPS\n"
                + sample(119.7, 108) + "Frames dropped due to network jitter: 0.34%\n"
                "Average network latency: 4 ms (variance: 1 ms)\n")
        stats = read_stats(text, MODE)
        self.assertEqual(stats["status"], "passed")
        self.assertEqual(stats["negotiated_mode"], MODE)
        self.assertEqual(stats["scopes"], ["global"])
        self.assertEqual(stats["windows"][0]["jitter_drop_pct"], 0.34)
        self.assertEqual(stats["windows"][0]["rtt_ms"], 4)
        self.assertEqual(read_stats(text, parse_mode("1080p60-H264"))["status"], "failed")

    def test_unavailable_evidence_and_decoder_error(self):
        self.assertEqual(read_stats("", MODE)["status"], "incomplete")
        self.assertEqual(read_stats(sample(120, 120) + "avcodec_send_packet() failed", MODE)["status"], "failed")
        self.assertEqual(read_stats(sample(120, 120) + "Global video stats\n", MODE)["status"], "incomplete")
        self.assertEqual(read_stats(sample(120, 120), MODE, host_session={"height": 1600})["status"], "failed")

    def test_attaching_snapshot_preserves_game_and_host_results(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            (directory / "run.json").write_text(json.dumps({"mode": "2560x1600-60-HEVC",
                                                             "installed_exe_sha256": "test-build"}), encoding="utf-8-sig")
            path = directory / "summary.json"
            path.write_text(json.dumps({"frame_intervals": 0, "frame_metrics_unavailable": "ETW unavailable",
                                        "host_session": {"production": {"queue_drops": 4}}}), encoding="utf-8-sig")
            for _ in range(2):
                add_client(directory, sample(58.25, 58.25), snapshot=True)
            result = json.loads(path.read_text(encoding="utf-8"))
            self.assertEqual(result["frame_metrics_unavailable"], "ETW unavailable")
            self.assertEqual(result["host_session"]["production"]["queue_drops"], 4)
            self.assertEqual(result["host_sha256"], "test-build")
            self.assertEqual(result["client_metrics"]["scopes"], ["snapshot"])
            self.assertEqual(len(result["client_metrics"]["windows"]), 1)
            self.assertIsNone(result["client_metrics"]["negotiated_mode"])

    def test_host_report_excludes_owner_and_client_identifiers(self):
        selected = session_fields({"application": "Desktop", "client": "private", "token": "private",
                                   "fps": 120, "production": {"queue_drops": 2}})
        self.assertNotIn("private", json.dumps(selected))
        self.assertEqual(selected["fps"], 120)

    def test_powershell_redirected_log_and_in_progress_measurement(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            log = directory / "client.log"
            log.write_text(sample(120, 119), encoding="utf-16")
            self.assertEqual(read_stats(read_diagnostics(log), MODE)["status"], "passed")
            (directory / "run.json").write_text('{"mode":"1440p120-HEVC"}')
            path = directory / "summary.json"
            path.write_text('{"host_measurement":"running"}', encoding="utf-16")
            with self.assertRaisesRegex(ValueError, "finish"):
                add_client(directory, read_diagnostics(log))
            self.assertEqual(json.loads(path.read_bytes()), {"host_measurement": "running"})

    def test_console_and_portable_logs_preserve_independent_evidence(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            console = root / "client.txt"
            stale = root / "Moonlight-old.log"
            fresh = root / "Moonlight-current.log"
            stale.write_text(sample(16, 12))
            previous = {stale: stale.stat().st_mtime_ns}
            console.write_text(sample(120, 120))
            fresh.write_text(sample(120, 23))
            _, stats = stream_diagnostics(console, root, previous, MODE, None)
            self.assertEqual([w["rendering_fps"] for w in stats["windows"]], [120, 23])
            self.assertEqual(stats["status"], "failed")
            fresh.write_text("Rendering frame rate: 120 FPS\n")
            self.assertEqual(stream_diagnostics(console, root, previous, MODE, None)[1]["status"], "incomplete")
            fresh.write_text(console.read_text())
            _, stats = stream_diagnostics(console, root, previous, MODE, None)
            self.assertEqual((stats["status"], len(stats["windows"])), ("passed", 1))


if __name__ == "__main__":
    unittest.main()
