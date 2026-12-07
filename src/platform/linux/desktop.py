"""Binary records on stdout, JSON commands on stdin. The Rust host owns this process."""

import json
import os
import struct
import sys
import threading
from collections import deque


class PendingCommands:
    def __init__(self):
        self.input = deque()
        self.idr = False

    def put(self, values):
        action = values[0]
        if action == "idr":
            self.idr = True
            return True
        if action in ("stop", "quit"):
            self.input.clear()
            self.idr = False
        # Relative motion waiting behind other relative motion is one move: the portal
        # gets the same total distance in fewer calls. Anything else keeps its order.
        if action == "rel" and self.input and self.input[-1][0] == "rel":
            last = self.input[-1]
            self.input[-1] = ["rel", last[1] + values[1], last[2] + values[2]]
            return True
        if len(self.input) == 512:
            return False
        self.input.append(values)
        return True

    def take(self):
        if self.idr and (not self.input or self.input[0][0] not in ("start", "stop", "quit")):
            self.idr = False
            return ["idr"]
        return self.input.popleft() if self.input else None


def main():
    # Native multimedia libraries can print to stdout; reserve a separate handle for records.
    pipe = os.fdopen(os.dup(1), "wb", buffering=0)
    os.dup2(2, 1)
    lock = threading.Lock()

    def emit(tag, data=b""):
        parts = data if isinstance(data, tuple) else (data,)
        size = sum(map(len, parts))
        parts = [memoryview(p) for p in (tag + struct.pack("<I", size), *parts) if p]
        with lock:
            while parts:
                written = os.writev(pipe.fileno(), parts)
                while parts and written >= len(parts[0]):
                    written -= len(parts.pop(0))
                if parts and written:
                    parts[0] = parts[0][written:]

    portal = None
    streams = None
    try:
        from gi.repository import GLib
        from media import Streams
        from portal import Portal
        loop = GLib.MainLoop()

        def failed(message):
            emit(b"E", message.encode())
            loop.quit()

        portal = Portal(failed)
        # A host stopped while the chooser is visible must also dismiss the dialog.
        # At this point no input devices have been used; closing D-Bus releases the grant.
        chooser_watch = GLib.unix_fd_add_full(GLib.PRIORITY_HIGH, sys.stdin.fileno(),
                                               GLib.IOCondition.HUP | GLib.IOCondition.ERR,
                                               lambda *_: os._exit(0))
        try:
            portal.start()
        finally:
            GLib.source_remove(chooser_watch)
        emit(b"R", json.dumps({"name": portal.name, "mode": portal.mode}).encode())

        def command(values):
            nonlocal streams
            try:
                action, *args = values
                if action == "start":
                    w, h, fps, bitrate, full, audio, color, preferred = args
                    if streams:
                        raise ValueError("Захват уже работает")
                    streams = Streams(emit, failed)
                    streams.start_video(portal, w, h, fps, bitrate, full, color_space=color, preferred=preferred)
                    try:
                        streams.start_audio(audio)
                    except Exception as exc:
                        emit(b"W", ("Звук Linux: " + str(exc)).encode())
                elif action == "stop":
                    if streams:
                        streams.stop()
                        streams = None
                    portal.release()
                    emit(b"T")
                elif action == "quit":
                    loop.quit()
                elif streams:
                    if action == "idr":
                        streams.idr()
                    else:
                        portal.input(values)
            except Exception as exc:
                failed(str(exc))
            return False

        queue = PendingCommands()
        pending = threading.Lock()
        scheduled = False

        def drain_commands():
            nonlocal scheduled
            for _ in range(16):
                with pending:
                    values = queue.take()
                    if values is None:
                        scheduled = False
                        return False
                command(values)
            return True

        def read_commands():
            nonlocal scheduled
            try:
                for line in sys.stdin:
                    values = json.loads(line)
                    with pending:
                        if not queue.put(values):
                            GLib.idle_add(failed, "Очередь ввода Linux переполнена",
                                          priority=GLib.PRIORITY_HIGH)
                            return
                        if not scheduled:
                            scheduled = True
                            # Input goes before the GLib main loop's other idle work.
                            GLib.idle_add(drain_commands, priority=GLib.PRIORITY_HIGH)
            finally:
                # Quit also releases any pressed buttons when the parent process exits.
                GLib.idle_add(loop.quit, priority=GLib.PRIORITY_HIGH)

        threading.Thread(target=read_commands, daemon=True).start()
        loop.run()
    except Exception as exc:
        emit(b"E", str(exc).encode())
    finally:
        if streams:
            streams.stop()
        if portal:
            portal.close()


if __name__ == "__main__":
    main()
