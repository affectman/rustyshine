"""The verdict of scripts/lab/Test-LabSoak.ps1 on readings of a run, without the lab."""

import csv
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[2] / "scripts" / "lab" / "Test-LabSoak.ps1"
FIELDS = ["Phase", "Round", "Role", "Id", "Handles", "Threads", "PrivateMB", "Types"]


def reading(phase, round_, role, pid, handles, threads=12, memory=15.0, raw_input=0):
    """One process after one round: `raw_input` of its handles are RawInputManager, the rest Event."""
    types = f"Event={handles - raw_input}" + (f";RawInputManager={raw_input}" if raw_input else "")
    return {"Phase": phase, "Round": round_, "Role": role, "Id": pid, "Handles": handles,
            "Threads": threads, "PrivateMB": f"{memory:.1f}", "Types": types}


def run_of(rounds=100, worker=lambda r: 316, worker_id=lambda r: 10416, extra=(), idle=True):
    """Readings of a run: a steady network service and a console worker whose handle count and
    id after round r are worker(r) and worker_id(r); worker(r) None leaves it out of that round."""
    rows = []
    for r in range(1, rounds + 1):
        rows.append(reading("round", r, "network-service", 10328, 266 + (r % 3)))
        handles = worker(r)
        if handles is not None:
            rows.append(reading("round", r, "console-worker", worker_id(r), handles, raw_input=max(0, handles - 298)))
        rows.extend(row for row in extra if row["Round"] == r)
    if idle:
        rows.append(reading("idle", rounds, "network-service", 10328, 266))
        last = worker(rounds)
        if last is not None:
            rows.append(reading("idle", rounds, "console-worker", worker_id(rounds), last))
    return rows


def judge(rows, *arguments):
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "processes.csv"
        with path.open("w", newline="", encoding="utf-8") as file:
            writer = csv.DictWriter(file, fieldnames=FIELDS, quoting=csv.QUOTE_ALL)
            writer.writeheader()
            writer.writerows(rows)
        shell = shutil.which("pwsh") or "powershell.exe"
        result = subprocess.run([shell, "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(SCRIPT),
                                 "-Samples", str(path), *arguments],
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=300)
    return result.returncode, result.stdout.decode(errors="replace")


@unittest.skipUnless(sys.platform == "win32", "a tool of the Windows lab")
class LabSoakVerdictTests(unittest.TestCase):
    def test_a_host_that_settles_after_the_warm_up_passes(self):
        # Ten handles in the first rounds, then the count only wanders by two.
        code, output = judge(run_of(worker=lambda r: 306 + min(r, 5) * 2 + (r % 2)))
        self.assertEqual(code, 0, output)
        self.assertIn("no process grew", output)

    def test_one_handle_left_behind_by_every_stream_fails_and_names_its_type(self):
        # +1 a round stays under the old limit of 300 over 100 rounds, and under any noise.
        code, output = judge(run_of(worker=lambda r: 316 + r + (3 if r % 7 == 0 else 0)))
        self.assertEqual(code, 1, output)
        self.assertIn("console-worker judged: handles grow 1/round > 0.2", output)
        self.assertIn("RawInputManager +95 (1/round)", output)

    def test_one_spike_does_not_make_a_trend(self):
        code, output = judge(run_of(worker=lambda r: 400 if r == 60 else 316))
        self.assertEqual(code, 0, output)

    def test_a_worker_restarted_during_the_run_proves_nothing(self):
        # A new process starts its own count: a leak would hide behind the restart.
        code, output = judge(run_of(worker=lambda r: 316 + r % 50, worker_id=lambda r: 10416 if r <= 50 else 11800))
        self.assertEqual(code, 1, output)
        self.assertIn("console-worker restarted: ran under 2 ids", output)

    def test_a_worker_gone_before_the_end_proves_nothing(self):
        code, output = judge(run_of(worker=lambda r: 316 if r <= 80 else None))
        self.assertEqual(code, 1, output)
        self.assertIn("console-worker gone: ran after the warm-up and was gone by round 100", output)

    def test_too_few_rounds_after_the_warm_up_prove_nothing(self):
        code, output = judge(run_of(rounds=8), "-WarmUp", "5")
        self.assertEqual(code, 1, output)
        self.assertIn("only 4 rounds after the warm-up of 5, 10 needed", output)

    def test_a_process_of_some_rounds_only_is_reported_and_not_judged(self):
        session_input = [reading("round", r, "session-input", 9000 + r, 150 + r) for r in range(1, 101) if r % 3 == 0]
        code, output = judge(run_of(extra=session_input))
        self.assertEqual(code, 0, output)
        self.assertIn("transient", output)

    def test_a_run_without_the_process_to_judge_fails(self):
        rows = [reading("round", r, "session-input", 9000 + r, 150) for r in range(1, 101) if r % 2]
        code, output = judge(rows)
        self.assertEqual(code, 1, output)
        self.assertIn("no process of the host ran through the whole run", output)


if __name__ == "__main__":
    unittest.main()
