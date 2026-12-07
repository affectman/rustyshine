"""Inventory in the current desktop session. Never request capture permission here."""

import json
import os


def probe():
    data = {"audio": [], "default": "", "h264": False, "portal": False, "messages": []}
    try:
        from media import FACTORIES, choose_encoder
        data["encoders"] = []
        for factory in FACTORIES:
            try:
                data["encoders"].append(choose_encoder(320, 240, 30, 1_000_000, factory))
            except RuntimeError:
                continue
        data["h264"] = bool(data["encoders"])
        if not data["h264"]:
            data["messages"].append("H.264 encoder unavailable")
    except Exception as exc:
        data["messages"].append("GStreamer: " + str(exc))
    try:
        from sound import audio_outputs
        sinks, data["default"] = audio_outputs()
        data["audio"] = [{"id": s["name"], "name": s["description"]} for s in sinks]
    except Exception as exc:
        data["messages"].append("Звук PipeWire/PulseAudio: " + str(exc))
    try:
        from portal import Gio, GLib, V, SERVICE, ROOT, REMOTE, CAST
        if not os.environ.get("WAYLAND_DISPLAY"):
            raise RuntimeError("Войдите в графический сеанс GNOME Wayland")
        bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
        def get(interface, key):
            return bus.call_sync(SERVICE, ROOT, "org.freedesktop.DBus.Properties", "Get",
                                 V("(ss)", (interface, key)), None, Gio.DBusCallFlags.NONE,
                                 1000, None).unpack()[0]
        if get(REMOTE, "AvailableDeviceTypes") & 3 != 3 or not get(CAST, "AvailableSourceTypes") & 1:
            raise RuntimeError("Портал не поддерживает монитор, мышь или клавиатуру")
        data["portal"] = True
    except Exception as exc:
        data["messages"].append("Портал Linux: " + str(exc))
    return data


if __name__ == "__main__":
    print(json.dumps(probe()))
