from http.server import BaseHTTPRequestHandler, HTTPServer
import csv
import json
import hashlib
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import unittest


@unittest.skipUnless(sys.platform == "win32", "Windows PowerShell collector")
class LanCollectorTests(unittest.TestCase):
    def test_game_frames_can_be_unavailable_while_host_and_client_are_measured(self):
        seen = []

        class Panel(BaseHTTPRequestHandler):
            def do_GET(self):
                seen.append((self.path, self.headers.get("X-Rustyshine-Access")))
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.end_headers()
                self.wfile.write(json.dumps({"token": "test-private-token", "session": {
                    "active": True, "width": 2560, "height": 1440, "fps": 120, "codec": "Hevc",
                    "client": "test-client-identity", "production": {"queue_drops": 2}}}).encode())

            def log_message(self, *args):
                pass

        with tempfile.TemporaryDirectory() as tmp, HTTPServer(("127.0.0.1", 0), Panel) as panel:
            work = Path(tmp)
            key = "a" * 32
            (work / "panel-url").write_text(f"http://127.0.0.1:{panel.server_port}/#access={key}")
            (work / "client.log").write_text("Decoding frame rate: 120 FPS\nRendering frame rate: 23 FPS\n")
            (work / "run.ps1").write_text(r"""
$ErrorActionPreference = 'Stop'
function Get-Command { [CmdletBinding()] param($Name,$CommandType)
    if ($Name -ne 'nvidia-smi.exe') { Microsoft.PowerShell.Core\Get-Command @PSBoundParameters } }
function Get-Process { [CmdletBinding()] param($Name,$Id)
    [pscustomobject]@{Id=$PID; ProcessName='TestGame'; Path=$env:QA_TEST_EXE; CPU=1.0; StartTime=[datetime]'2026-01-01'} }
function Get-CimInstance { [CmdletBinding()] param($ClassName,$Filter,$Property)
    [pscustomobject]@{CommandLine='test --network-service'} }
& $env:QA_TEST_COLLECTOR -Server Rustyshine -GamePid $PID -Mode 1440p120-HEVC -Scene fixture -Seconds 1 -PresentMon missing.exe -PanelLinkFile panel-url -MoonlightLog client.log -OutputDirectory $env:QA_TEST_DIR
""")
            server_thread = threading.Thread(target=panel.serve_forever)
            server_thread.start()
            try:
                result = subprocess.run(["powershell.exe", "-NoProfile", "-ExecutionPolicy", "Bypass",
                                         "-File", str(work / "run.ps1")], cwd=work,
                                        env={**os.environ, "QA_TEST_EXE": sys.executable, "QA_TEST_DIR": tmp,
                                             "QA_TEST_COLLECTOR": str(Path(__file__).resolve().parents[1] / "Measure-Lan.ps1")},
                                        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=30)
            finally:
                panel.shutdown()
                server_thread.join()
            self.assertNotEqual(result.returncode, 0)
            outputs = list(work.glob("*/summary.json"))
            self.assertEqual(len(outputs), 1, result.stdout.decode(errors="replace"))
            report = outputs[0].read_text(encoding="utf-8-sig")
            self.assertNotIn(key, report)
            self.assertNotIn("test-private-token", report)
            self.assertNotIn("test-client-identity", report)
            summary = json.loads(report)
            self.assertEqual(seen, [("/state", key)])
            expected_hash = hashlib.sha256(Path(sys.executable).read_bytes()).hexdigest().upper()
            self.assertEqual(summary["host_sha256"], expected_hash, result.stdout.decode(errors="replace"))
            self.assertEqual(summary["host_measurement"], "finished")
            self.assertEqual(summary["host_session"]["production"]["queue_drops"], 2)
            self.assertEqual(summary["frame_intervals"], 0)
            self.assertEqual(summary["client_metrics"]["status"], "failed")
            with (outputs[0].parent / "host.csv").open(encoding="utf-8-sig") as stream:
                row = next(csv.DictReader(stream))
            self.assertEqual((row["gpu_pct"], row["nvenc_pct"]), ("", ""))
            run = json.loads((outputs[0].parent / "run.json").read_text(encoding="utf-8-sig"))
            self.assertEqual(run["game_process"], "TestGame")
            self.assertGreater(run["game_pid"], 0)
