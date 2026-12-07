import threading
import unittest

from gi.repository import GLib
from media import Gst, Streams, VIDEO_HEADER
from portal import Portal
from desktop import PendingCommands


class DesktopTests(unittest.TestCase):
    def test_idr_survives_a_full_input_queue_and_is_reset_on_stop(self):
        queue = PendingCommands()
        self.assertTrue(queue.put(["start"]))
        for i in range(511):
            self.assertTrue(queue.put(["key", i]))
        for _ in range(20):
            self.assertTrue(queue.put(["idr"]))
        self.assertEqual(queue.take(), ["start"])
        self.assertEqual(queue.take(), ["idr"])
        self.assertEqual(queue.take(), ["key", 0])
        queue.put(["idr"])
        queue.put(["stop"])
        self.assertEqual(queue.take(), ["stop"])
        self.assertIsNone(queue.take())

    def test_queued_relative_motion_merges_without_reordering_buttons(self):
        queue = PendingCommands()
        queue.put(["rel", 1, 2])
        queue.put(["rel", 3, -1])
        queue.put(["button", 0x110, 1])
        queue.put(["rel", 5, 5])
        queue.put(["rel", -2, 0])
        self.assertEqual(queue.take(), ["rel", 4, 1])
        self.assertEqual(queue.take(), ["button", 0x110, 1])
        self.assertEqual(queue.take(), ["rel", 3, 5])
        self.assertIsNone(queue.take())

    def test_absolute_input_skips_the_borders_of_another_shape(self):
        portal = Portal.__new__(Portal)
        portal.width, portal.height, portal.node = 1024, 768, 71
        portal.keys, portal.buttons, sent = set(), set(), []
        portal.notify = lambda *args: sent.append(args)
        # A 4:3 screen in a 16:9 stream: 960 pixels wide, 160 pixels of border each side.
        portal.input(["abs", 160, 0, 1280, 720])
        self.assertEqual(sent[-1], ("PointerMotionAbsolute", "udd", 71, 0, 0))
        portal.input(["abs", 1119, 719, 1280, 720])
        self.assertEqual(sent[-1], ("PointerMotionAbsolute", "udd", 71, 1023, 767))
        portal.input(["abs", 20, 360, 1280, 720])
        self.assertEqual(sent[-1][3], 0)

    def test_input_uses_physical_keys_and_source_geometry(self):
        portal = Portal.__new__(Portal)
        portal.width, portal.height, portal.node = 1920, 1080, 71
        portal.keys, portal.buttons, sent = set(), set(), []
        portal.notify = lambda *args: sent.append(args)
        portal.input(["abs", 2559, 1439, 2560, 1440])
        self.assertEqual(sent[-1], ("PointerMotionAbsolute", "udd", 71, 1919, 1079))
        portal.input(["key", 0x57, 1])
        portal.input(["button", 0x110, 1])
        self.assertIn(("KeyboardKeycode", "iu", 17, 1), sent)
        portal.release()
        self.assertIn(("KeyboardKeycode", "iu", 17, 0), sent)
        self.assertIn(("PointerButton", "iu", 0x110, 0), sent)

    def test_moving_video_decodes_and_force_idr_is_honored(self):
        ready = threading.Event()
        frames, errors = [], []
        loop = GLib.MainLoop()

        def emit(tag, payload):
            if tag == b"V":
                payload = b"".join(payload)
                frames.append(payload)
                if len(frames) == 8:
                    GLib.idle_add(streams.idr)
                if len(frames) >= 30:
                    ready.set()
                    loop.quit()

        def failed(message):
            errors.append(message)
            loop.quit()

        streams = Streams(emit, failed)
        timer = GLib.timeout_source_new_seconds(8)
        timer.set_callback(lambda *_: loop.quit() or False)
        timer.attach(None)
        try:
            streams.start_video(None, 640, 360, 60, 3_000_000, False, test_source=True)
            loop.run()
        finally:
            streams.stop()
            timer.destroy()
        self.assertFalse(errors, errors)
        self.assertTrue(ready.is_set(), len(frames))
        self.assertTrue(any(f[0] & 1 for f in frames[8:]))
        self.assertTrue(any(f[0] & 2 for f in frames[1:]))

        decoder = Gst.parse_launch(
            "appsrc name=in caps=video/x-h264,stream-format=byte-stream,alignment=au "
            "! h264parse ! openh264dec ! appsink name=decoded sync=false")
        try:
            decoder.set_state(Gst.State.PLAYING)
            source = decoder.get_by_name("in")
            for frame in frames:
                _, captured, encoded = VIDEO_HEADER.unpack_from(frame)
                self.assertGreater(captured, 0)
                self.assertGreaterEqual(encoded, captured)
                source.emit("push-buffer", Gst.Buffer.new_wrapped(frame[VIDEO_HEADER.size:]))
            source.emit("end-of-stream")
            sink = decoder.get_by_name("decoded")
            count = 0
            while sink.emit("try-pull-sample", Gst.SECOND):
                count += 1
            self.assertEqual(count, len(frames))
        finally:
            decoder.set_state(Gst.State.NULL)


    def run_test_source(self, width, height, fps, seconds, pattern, source_size=None):
        frames, errors = [], []
        loop = GLib.MainLoop()

        def emit(tag, payload):
            if tag == b"V":
                frames.append(b"".join(payload))

        def failed(message):
            errors.append(message)
            loop.quit()

        streams = Streams(emit, failed)
        timer = GLib.timeout_source_new(int(seconds * 1000))
        timer.set_callback(lambda *_: loop.quit() or False)
        timer.attach(None)
        try:
            streams.start_video(None, width, height, fps, 3_000_000, False, test_source=True,
                                pattern=pattern, source_size=source_size)
            loop.run()
        finally:
            streams.stop()
            timer.destroy()
        self.assertFalse(errors, errors)
        return frames

    def test_keyframes_come_only_when_asked(self):
        # Three seconds at 30 fps used to carry a keyframe every second.
        frames = self.run_test_source(320, 240, 30, 3.5, "ball")
        self.assertGreater(len(frames), 60)
        keys = [i for i, f in enumerate(frames) if f[0] & 1]
        self.assertEqual(keys, [0])

    def test_a_screen_of_another_shape_keeps_its_proportions(self):
        # 4:3 white into a 16:9 stream: black borders left and right, white between.
        frames = self.run_test_source(640, 360, 30, 1.0, "white", source_size=(320, 240))
        decoder = Gst.parse_launch(
            "appsrc name=in caps=video/x-h264,stream-format=byte-stream,alignment=au "
            "! h264parse ! openh264dec ! videoconvert ! video/x-raw,format=GRAY8 "
            "! appsink name=decoded sync=false")
        try:
            decoder.set_state(Gst.State.PLAYING)
            source = decoder.get_by_name("in")
            for frame in frames:
                source.emit("push-buffer", Gst.Buffer.new_wrapped(frame[VIDEO_HEADER.size:]))
            source.emit("end-of-stream")
            sample = decoder.get_by_name("decoded").emit("try-pull-sample", 5 * Gst.SECOND)
            self.assertIsNotNone(sample)
            buffer = sample.get_buffer()
            ok, info = buffer.map(Gst.MapFlags.READ)
            self.assertTrue(ok)
            row = bytes(info.data[180 * 640:181 * 640])
            buffer.unmap(info)
        finally:
            decoder.set_state(Gst.State.NULL)
        self.assertLess(max(row[:70]), 40)
        self.assertLess(max(row[-70:]), 40)
        self.assertGreater(min(row[100:540]), 200)


if __name__ == "__main__":
    unittest.main()
