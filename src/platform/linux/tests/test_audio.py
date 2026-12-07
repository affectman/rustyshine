"""Opt in only on an isolated Pulse-compatible test server with module-null-sink."""
import array
import os
import subprocess
import time
import unittest

from gi.repository import GLib
from media import Gst
from sound import AudioCapture


@unittest.skipUnless(os.getenv("RUSTYSHINE_TEST_PULSE") == "1", "requires a private test audio server")
class AudioTests(unittest.TestCase):
    def test_default_switch_unplug_and_reconnect(self):
        def pactl(*args):
            return subprocess.check_output(["pactl", *args], text=True).strip()

        def until(predicate):
            context = GLib.MainContext.default()
            deadline = time.monotonic() + 6
            while not predicate() and time.monotonic() < deadline:
                while context.pending():
                    context.iteration(False)
                time.sleep(0.01)
            self.assertTrue(predicate())

        modules, tones, messages, peaks = {}, [], [], []
        previous = pactl("get-default-sink")
        def add(name):
            modules[name] = pactl("load-module", "module-null-sink", f"sink_name={name}", "channels=2")

        def output(tag, data):
            if tag == b"W":
                messages.append(data)
            if tag == b"A":
                samples = array.array("f")
                samples.frombytes(data)
                peaks.append(max(map(abs, samples), default=0))

        capture = AudioCapture(output)
        try:
            for name, volume in (("rs_audio_a", 0.12), ("rs_audio_b", 0.75)):
                add(name)
                tone = Gst.parse_launch(
                    f"audiotestsrc is-live=true freq=330 volume={volume} ! "
                    f"audioconvert ! pulsesink device={name}")
                tone.set_state(Gst.State.PLAYING)
                tones.append(tone)
            pactl("set-default-sink", "rs_audio_a")
            capture.start("")
            until(lambda: capture.monitor == "rs_audio_a.monitor" and any(0.1 < x < 0.14 for x in peaks))
            pactl("set-default-sink", "rs_audio_b")
            until(lambda: capture.monitor == "rs_audio_b.monitor" and any(x > 0.7 for x in peaks))
            capture.stop()

            capture = AudioCapture(output)
            peaks.clear()
            capture.start("rs_audio_b")
            until(lambda: capture.monitor == "rs_audio_b.monitor" and any(x > 0.7 for x in peaks))
            tones[-1].set_state(Gst.State.NULL)
            pactl("unload-module", modules.pop("rs_audio_b"))
            until(lambda: capture.monitor is None and bool(messages and messages[-1]))
            add("rs_audio_b")
            tones[-1].set_state(Gst.State.PLAYING)
            peaks.clear()
            until(lambda: capture.monitor == "rs_audio_b.monitor" and messages[-1] == b""
                  and any(x > 0.7 for x in peaks))
        finally:
            capture.stop()
            for tone in tones:
                tone.set_state(Gst.State.NULL)
            for module in modules.values():
                pactl("unload-module", module)
            pactl("set-default-sink", previous)
