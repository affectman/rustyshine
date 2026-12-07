"""Capture the selected PulseAudio-compatible PipeWire sink's stereo monitor."""

import json
import subprocess
import threading

import gi
gi.require_version("Gst", "1.0")
from gi.repository import GLib, Gst


def audio_outputs():
    def pactl(*args):
        return subprocess.check_output(["pactl", *args], text=True, timeout=2,
                                       stderr=subprocess.DEVNULL).strip()
    sinks = json.loads(pactl("--format=json", "list", "sinks"))
    return sinks, pactl("get-default-sink")


class AudioCapture:
    def __init__(self, emit):
        self.emit = emit
        self.closed = threading.Event()
        self.pipeline = None
        self.monitor = None
        self.warning = None

    def start(self, selected):
        def watch():
            while not self.closed.is_set():
                try:
                    sinks, default = audio_outputs()
                    sink = next((s for s in sinks if s["name"] == (selected or default)), None)
                    if sink is None:
                        raise RuntimeError("Выбранный выход звука отсутствует")
                    GLib.idle_add(self.change, sink["monitor_source"], None)
                except Exception as exc:
                    GLib.idle_add(self.change, None, str(exc))
                self.closed.wait(1.0)
        threading.Thread(target=watch, daemon=True, name="audio-output-monitor").start()

    def report(self, message):
        if message != self.warning:
            self.warning = message
            self.emit(b"W", message.encode() if message else b"")

    def disconnect(self):
        if self.pipeline:
            self.pipeline.get_bus().remove_signal_watch()
            self.pipeline.set_state(Gst.State.NULL)
            self.pipeline = None
        self.monitor = None

    def change(self, monitor, error):
        if self.closed.is_set():
            return False
        if monitor != self.monitor:
            self.disconnect()
        if error:
            self.report(error)
        elif self.pipeline is None:
            try:
                pipeline = Gst.parse_launch(
                    "pulsesrc name=monitor latency-time=10000 ! audioconvert ! audioresample ! "
                    "audio/x-raw,format=F32LE,channels=2,rate=48000,layout=interleaved ! "
                    "appsink name=output emit-signals=true sync=false enable-last-sample=false")
                self.pipeline = pipeline
                self.monitor = monitor
                pipeline.get_by_name("monitor").set_property("device", monitor)
                pipeline.get_by_name("output").connect("new-sample", self.sample)
                bus = pipeline.get_bus()
                bus.add_signal_watch()
                bus.connect("message", self.bus_message, pipeline)
                pipeline.set_state(Gst.State.PLAYING)
            except Exception as exc:
                self.disconnect()
                self.report(str(exc))
        return False

    def bus_message(self, _bus, message, pipeline):
        if self.pipeline == pipeline and message.type in (Gst.MessageType.ERROR, Gst.MessageType.EOS):
            reason = str(message.parse_error()[0]) if message.type == Gst.MessageType.ERROR else "EOS"
            self.disconnect()
            self.report("Захват звука: " + reason)

    def sample(self, sink):
        buf = sink.emit("pull-sample").get_buffer()
        self.report(None)
        self.emit(b"A", buf.extract_dup(0, buf.get_size()))
        return Gst.FlowReturn.OK

    def stop(self):
        self.closed.set()
        self.disconnect()
