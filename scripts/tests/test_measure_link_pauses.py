from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[2] / "scripts" / "Measure-LinkPauses.ps1"


def answers(pause_every=None, pause_ms=100, seconds=20, lost=()):
    """Pings every 50 ms that take 2 ms; with `pause_every` (in pings) the link is away for
    `pause_ms` from that ping on, and the pings of the pause wait for its end."""
    lines = []
    at = 0.0
    for index in range(seconds * 20):
        if index in lost:
            lines.append(f"{at:.1f} lost")
            at += 1000
            continue
        took = 2.0
        if pause_every and index % pause_every == pause_every - 1:
            took = float(pause_ms)
        lines.append(f"{at:.1f} {took:.1f}")
        at += max(50.0, took)
    return "\n".join(lines) + "\n"


def clock_lines(pause_every=None, pause_ms=106, lines=750):
    """What an Android device prints through adb: its clock every 40 ms, and when each line
    reached this computer, whose clock is not the device's. With `pause_every` (in lines) the
    radio is away for `pause_ms` from that line on: it and the lines behind it arrive together."""
    out = []
    held_until = 0.0
    for index in range(lines):
        sent = 40.0 * index
        if pause_every and index % pause_every == pause_every - 1:
            held_until = sent + pause_ms
        arrived = max(sent, held_until)
        out.append(f"{1797075173 + sent / 1000:.6f} {arrived + 5123.4:.3f}")
    return "\n".join(out) + "\n"


def measure(shell, samples, device="-Address"):
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "samples.txt"
        path.write_text(samples, encoding="ascii")
        result = subprocess.run([shell, "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(SCRIPT), device, "device",
                                 "-Samples", str(path)], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=120)
    return result.returncode, result.stdout.decode(errors="replace")


@unittest.skipUnless(sys.platform == "win32", "a tool of the Windows host")
class MeasureLinkPausesTests(unittest.TestCase):
    def test_a_radio_that_leaves_on_a_schedule_is_named_with_its_pause_and_period(self):
        # Every 22nd ping finds the radio away for 120 ms: a pause every 1.17 s.
        for shell in ("powershell.exe", shutil.which("pwsh") or "powershell.exe"):
            code, output = measure(shell, answers(pause_every=22, pause_ms=120))
            self.assertEqual(code, 0, output)
            self.assertIn("400 pings, 0 without an answer. Round trip ms, median / p95 / max: 2.0 / 2.0 / 120.0", output)
            self.assertIn("18 pauses in 21 s. Length ms, median / max: 120 / 120. Between two pauses s, median: 1.17", output)
            self.assertIn("The link pauses for about 120 ms every 1.2 s", output)

    def test_a_steady_link_has_no_pauses(self):
        code, output = measure("powershell.exe", answers())
        self.assertEqual(code, 0, output)
        self.assertIn("No pauses: every answer came within 20 ms.", output)

    def test_a_few_scattered_late_answers_are_not_a_schedule(self):
        samples = answers().splitlines()
        for index in (30, 170, 390):
            at = samples[index].split()[0]
            samples[index] = f"{at} 80.0"
        code, output = measure("powershell.exe", "\n".join(samples) + "\n")
        self.assertEqual(code, 0, output)
        self.assertIn("3 pauses in", output)
        self.assertIn("The pauses come at no regular interval.", output)

    def test_an_android_device_is_measured_by_when_the_lines_of_its_clock_arrive(self):
        # Every 30th line finds the radio away for 106 ms: the line waits 106, the next two 66 and 26.
        for shell in ("powershell.exe", shutil.which("pwsh") or "powershell.exe"):
            code, output = measure(shell, clock_lines(pause_every=30), "-Adb")
            self.assertEqual(code, 0, output)
            self.assertIn("750 lines, one every 40 ms. Wait above the fastest ms, median / p95 / max: 0.0 / 66.0 / 106.0", output)
            self.assertIn("25 pauses in 30 s. Length ms, median / max: 106 / 106. Between two pauses s, median: 1.20", output)
            self.assertIn("The link pauses for about 106 ms every 1.2 s", output)

    def test_an_android_device_on_a_steady_link_has_no_pauses(self):
        code, output = measure("powershell.exe", clock_lines(), "-Adb")
        self.assertEqual(code, 0, output)
        self.assertIn("No pauses: every answer came within 20 ms.", output)

    def test_an_android_device_that_prints_nothing_is_an_error(self):
        code, output = measure("powershell.exe", "sh: not found\n", "-Adb")
        self.assertEqual(code, 1, output)
        self.assertIn("device printed nothing through adb", output)

    def test_a_device_that_never_answers_is_an_error(self):
        code, output = measure("powershell.exe", answers(seconds=1, lost=range(20)))
        self.assertEqual(code, 1, output)
        self.assertIn("device did not answer", output)


if __name__ == "__main__":
    unittest.main()
