"""GStreamer capture on the granted PipeWire node and the selected output monitor."""

import os
import struct
import threading
import time

import gi
gi.require_version("Gst", "1.0")
gi.require_version("GstVideo", "1.0")
from gi.repository import Gst, GstVideo
from sound import AudioCapture
from h264 import colorized_parts

Gst.init(None)
VIDEO_HEADER = struct.Struct("<BQQ")  # flags, capture and encoded-ready CLOCK_MONOTONIC nanoseconds


# Hardware first: the low-power VA entry point (Intel since Ice Lake, its only H.264
# encoder on some GPUs), full VA (AMD, older Intel), NVENC, then software OpenH264.
FACTORIES = ("vah264lpenc", "vah264enc", "nvh264enc", "openh264enc")


def encoder_settings(factory, fps, bitrate):
    """Low-latency settings: no B-frames, one reference, constant bitrate with a buffer of
    about one frame, and keyframes only when the client asks (Moonlight requests one after
    a loss), never on a timer."""
    kbps = max(1, bitrate // 1000)
    frame_kbits = max(1, kbps // max(1, fps))
    if factory in ("vah264lpenc", "vah264enc"):
        return {"b-frames": 0, "ref-frames": 1, "key-int-max": 1024, "rate-control": "cbr",
                "target-usage": 7, "cpb-size": frame_kbits, "bitrate": kbps}
    if factory == "nvh264enc":
        return {"bframes": 0, "gop-size": -1, "rc-mode": "cbr", "zerolatency": True,
                "preset": "low-latency-hq", "vbv-buffer-size": frame_kbits, "bitrate": kbps}
    # OpenH264's screen-content mode shifts colours past the colour test's tolerance, so the
    # default camera mode stays.
    return {"rate-control": "bitrate", "complexity": "low", "gop-size": 0, "bitrate": bitrate}


def supported(factory, settings):
    """The settings this installed element understands: an older plugin without a property,
    or without an enum value, keeps its default instead of failing the pipeline."""
    element = Gst.ElementFactory.make(factory, None)
    if element is None:
        return settings
    result = {}
    for name, value in settings.items():
        spec = element.find_property(name)
        if spec is None:
            continue
        if isinstance(value, bool):
            value = "true" if value else "false"
        elif isinstance(value, str):
            values = getattr(getattr(spec, "enum_class", None), "__enum_values__", {})
            if not any(v.value_nick == value for v in values.values()):
                continue
        elif hasattr(spec, "maximum"):
            value = max(spec.minimum, min(spec.maximum, value))
        result[name] = value
    return result


def encoder_chain(factory, fps, bitrate, caps=""):
    raw = "I420" if factory == "openh264enc" else "NV12"
    settings = " ".join(f"{k}={v}" for k, v in supported(factory, encoder_settings(factory, fps, bitrate)).items())
    # A one-picture queue runs conversion and encoding on separate threads; when the
    # encoder falls behind, it keeps the newest picture rather than queueing old ones.
    return (f"video/x-raw,format={raw}{caps} ! queue max-size-buffers=1 max-size-bytes=0 "
            f"max-size-time=0 leaky=downstream ! {factory} name=encoder {settings}")


def choose_encoder(width, height, fps, bitrate, preferred="auto"):
    errors = []
    factories = FACTORIES if preferred == "auto" else (preferred,)
    for factory in factories:
        if not Gst.ElementFactory.find(factory):
            continue
        pipeline = None
        try:
            pipeline = Gst.parse_launch(
                f"videotestsrc is-live=true pattern=black ! video/x-raw,width={width},"
                f"height={height},framerate={fps}/1 ! videoconvert ! "
                + encoder_chain(factory, fps, bitrate)
                + " ! h264parse ! appsink name=probe max-buffers=1 drop=true sync=false")
            pipeline.set_state(Gst.State.PLAYING)
            sample = pipeline.get_by_name("probe").emit("try-pull-sample", 2 * Gst.SECOND)
            if sample and sample.get_buffer().get_size():
                return factory
            msg = pipeline.get_bus().pop_filtered(Gst.MessageType.ERROR)
            errors.append(str(msg.parse_error()[0]) if msg else "timeout")
        except Exception as exc:
            errors.append(str(exc))
        finally:
            if pipeline:
                pipeline.set_state(Gst.State.NULL)
    raise RuntimeError("Кодировщик H.264 недоступен: " + (", ".join(errors) or "установите плагины VA/OpenH264"))


class Streams:
    def __init__(self, emit, fail):
        self.emit = emit
        self.fail = fail
        self.video = None
        self.audio = AudioCapture(emit)
        self.fd = None
        self.ready = False
        self.lock = threading.Lock()
        self.generation = 0
        self.latest_capture = 0
        self.sampled_generation = 0
        self.last_encoded = 0
        self.stamps = {}

    def watch_bus(self, pipeline):
        bus = pipeline.get_bus()
        bus.add_signal_watch()
        def message(_bus, msg):
            if msg.type in (Gst.MessageType.ERROR, Gst.MessageType.EOS):
                reason = str(msg.parse_error()[0]) if msg.type == Gst.MessageType.ERROR else "EOS"
                self.fail("Захват экрана Linux: " + reason)
        bus.connect("message", message)

    def start_video(self, portal, width, height, fps, bitrate, full, test_source=False, color_space="bt709",
                    preferred="auto", pattern="ball", source_size=None):
        factory = choose_encoder(width, height, fps, bitrate, preferred)
        self.encoder = factory
        self.signal = (full, color_space) if factory == "openh264enc" else None
        src = (f"videotestsrc is-live=true pattern={pattern}" if test_source
               else "pipewiresrc always-copy=true")
        input_caps = "video/x-raw"
        if test_source:
            input_caps = "video/x-raw,format=BGRx,colorimetry=sRGB"
            if source_size:
                input_caps += ",width={},height={}".format(*source_size)
        # Freeze repeats the latest desktop frame at the negotiated cadence on static screens.
        color = {"bt601": ("bt601", "1:4:16:4"), "bt709": ("bt709", "1:3:5:1")}[color_space][int(full)]
        # Square pixels make a screen of another shape keep its proportions inside black
        # borders, as on Windows and macOS, instead of being stretched to the stream.
        # Conversion uses every core and no dithering, which only adds noise to encode.
        self.video = Gst.parse_launch(
            f"{src} name=source ! {input_caps} ! imagefreeze is-live=true allow-replace=true "
            f"! video/x-raw,framerate={fps}/1 ! identity name=capture "
            "! videoconvertscale n-threads=0 dither=none add-borders=true ! "
            + encoder_chain(factory, fps, bitrate,
                            f",width={width},height={height},pixel-aspect-ratio=1/1,colorimetry={color}")
            + " ! h264parse config-interval=-1 ! video/x-h264,stream-format=byte-stream,alignment=au "
            "! appsink name=output emit-signals=true sync=false enable-last-sample=false")
        source = self.video.get_by_name("source")
        if not test_source:
            self.fd = portal.open_remote()
            source.set_property("fd", self.fd)
            source.set_property("path", str(portal.node))
        def source_frame(pad, _info):
            if portal and (not portal.width or not portal.height):
                caps = pad.get_current_caps()
                if caps:
                    mode = caps.get_structure(0)
                    portal.width, portal.height = mode.get_value("width"), mode.get_value("height")
            with self.lock:
                self.generation += 1
                self.latest_capture = time.monotonic_ns()
            return Gst.PadProbeReturn.OK

        def capture(_pad, info):
            with self.lock:
                pts = info.get_buffer().pts
                timestamp = (self.latest_capture if self.generation != self.sampled_generation
                             else time.monotonic_ns())
                self.sampled_generation = self.generation
                self.stamps[pts] = timestamp, self.generation
                if len(self.stamps) > 128:
                    self.stamps.pop(next(iter(self.stamps)))
            return Gst.PadProbeReturn.OK

        source.get_static_pad("src").add_probe(Gst.PadProbeType.BUFFER, source_frame)
        self.video.get_by_name("capture").get_static_pad("src").add_probe(Gst.PadProbeType.BUFFER, capture)
        self.video.get_by_name("output").connect("new-sample", self.video_sample)
        self.watch_bus(self.video)
        self.video.set_state(Gst.State.PLAYING)

    def video_sample(self, sink):
        buf = sink.emit("pull-sample").get_buffer()
        now = time.monotonic_ns()
        with self.lock:
            # Some encoders shift PTS by a fixed offset. These pipelines have no B-frames.
            key = buf.pts if buf.pts in self.stamps else next(iter(self.stamps), None)
            timestamp, version = self.stamps.pop(key, (now, self.generation))
            changed = version != self.last_encoded
            self.last_encoded = version
        flags = int(not buf.has_flags(Gst.BufferFlags.DELTA_UNIT)) | (int(changed) << 1)
        if not self.ready:
            self.ready = True
            self.emit(b"S", self.encoder.encode())
        prefix = VIDEO_HEADER.pack(flags, timestamp, now)
        encoded = buf.extract_dup(0, buf.get_size())
        try:
            parts = ((prefix, *colorized_parts(encoded, *self.signal))
                     if flags & 1 and self.signal else (prefix, encoded))
        except ValueError as exc:
            self.fail("Повреждён набор параметров OpenH264: " + str(exc))
            return Gst.FlowReturn.ERROR
        self.emit(b"V", parts)
        return Gst.FlowReturn.OK

    def idr(self):
        if self.video:
            event = GstVideo.video_event_new_upstream_force_key_unit(Gst.CLOCK_TIME_NONE, True, 0)
            self.video.get_by_name("encoder").get_static_pad("src").send_event(event)

    def start_audio(self, selected):
        self.audio.start(selected)

    def stop(self):
        self.audio.stop()
        if self.video:
            self.video.get_bus().remove_signal_watch()
            self.video.set_state(Gst.State.NULL)
            self.video = None
        if self.fd is not None:
            os.close(self.fd)
            self.fd = None
