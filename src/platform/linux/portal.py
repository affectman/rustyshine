"""Screen sharing and input for the desktop explicitly selected in the XDG portal."""

import uuid

from gi.repository import Gio, GLib


SERVICE = "org.freedesktop.portal.Desktop"
ROOT = "/org/freedesktop/portal/desktop"
REMOTE = "org.freedesktop.portal.RemoteDesktop"
CAST = "org.freedesktop.portal.ScreenCast"
SESSION = "org.freedesktop.portal.Session"
REQUEST = "org.freedesktop.portal.Request"
V = GLib.Variant

# Moonlight sends Windows virtual keys. Physical keycodes retain the host layout.
KEYS = dict(zip(range(0x41, 0x5B),
                (30, 48, 46, 32, 18, 33, 34, 35, 23, 36, 37, 38, 50,
                 49, 24, 25, 16, 19, 31, 20, 22, 47, 17, 45, 21, 44)))
KEYS.update(dict(zip(range(0x30, 0x3A), (11, *range(2, 11)))))
KEYS.update(dict(zip(range(0x70, 0x7C), (*range(59, 69), 87, 88))))
KEYS.update(dict(zip(range(0x60, 0x6A), (82, 79, 80, 81, 75, 76, 77, 71, 72, 73))))
KEYS.update({
    0x08: 14, 0x09: 15, 0x0D: 28, 0x10: 42, 0x11: 29, 0x12: 56, 0x13: 119,
    0x14: 58, 0x1B: 1, 0x20: 57, 0x21: 104, 0x22: 109, 0x23: 107, 0x24: 102,
    0x25: 105, 0x26: 103, 0x27: 106, 0x28: 108, 0x2C: 99, 0x2D: 110, 0x2E: 111,
    0x5B: 125, 0x5C: 126, 0x5D: 127, 0x6A: 55, 0x6B: 78, 0x6D: 74, 0x6E: 83,
    0x6F: 98, 0x90: 69, 0x91: 70, 0xA0: 42, 0xA1: 54, 0xA2: 29, 0xA3: 97,
    0xA4: 56, 0xA5: 100, 0xBA: 39, 0xBB: 13, 0xBC: 51, 0xBD: 12,
    0xBE: 52, 0xBF: 53, 0xC0: 41, 0xDB: 26, 0xDC: 43, 0xDD: 27, 0xDE: 40,
    0xE2: 86,
})


def picture(screen_width, screen_height, width, height):
    """Where the screen's picture sits in a stream of another shape: left, top, width and
    height in stream pixels, like `Placement::fit` on Windows. Shapes within 1 % fill it."""
    full = (0, 0, width, height)
    if min(screen_width, screen_height, width, height) <= 0:
        return full
    wide, tall = screen_width * height, screen_height * width
    if abs(wide - tall) * 100 < max(wide, tall):
        return full
    even = lambda value: (value + 1) // 2 * 2
    if wide > tall:
        inner = min(even(width * screen_height // screen_width), height)
        return 0, (height - inner) // 2 // 2 * 2, width, inner
    inner = min(even(height * screen_width // screen_height), width)
    return (width - inner) // 2 // 2 * 2, 0, inner, height


class Portal:
    failures = 0

    def __init__(self, on_closed):
        self.bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
        self.on_closed = on_closed
        self.session = None
        self.subscription = None
        self.keys = set()
        self.buttons = set()

    def call(self, interface, method, args, path=ROOT):
        return self.bus.call_sync(SERVICE, path, interface, method, args, None,
                                  Gio.DBusCallFlags.NONE, 3000, None)

    def request(self, interface, method, signature, prefix=(), **options):
        token = "rs" + uuid.uuid4().hex
        sender = self.bus.get_unique_name()[1:].replace(".", "_")
        path = ROOT + "/request/" + sender + "/" + token
        loop = GLib.MainLoop()
        response = []

        def received(_bus, _sender, _path, _interface, _signal, args):
            response.append(args.unpack())
            loop.quit()

        watch = self.bus.signal_subscribe(SERVICE, REQUEST, "Response", path, None,
                                          Gio.DBusSignalFlags.NONE, received)
        timeout = GLib.timeout_source_new_seconds(90)
        timeout.set_callback(lambda *_: loop.quit() or False)
        timeout.attach(None)
        try:
            options["handle_token"] = V("s", token)
            handle, = self.call(interface, method, V(signature, (*prefix, options))).unpack()
            if handle != path:
                raise RuntimeError("Портал вернул неожиданный идентификатор запроса")
            if not response:
                loop.run()
            if not response:
                self.call(REQUEST, "Close", None, path)
                raise RuntimeError("Истекло время выбора монитора на Linux-хосте")
            code, values = response[0]
            if code:
                raise RuntimeError("Захват экрана или удалённый ввод не разрешены в диалоге Linux")
            return values
        finally:
            self.bus.signal_unsubscribe(watch)
            timeout.destroy()

    def start(self):
        values = self.request(REMOTE, "CreateSession", "(a{sv})",
                              session_handle_token=V("s", "rs" + uuid.uuid4().hex))
        self.session = values["session_handle"]
        self.subscription = self.bus.signal_subscribe(
            SERVICE, SESSION, "Closed", self.session, None, Gio.DBusSignalFlags.NONE,
            lambda *_: self.on_closed("Сеанс закрыт порталом Linux"))
        self.request(REMOTE, "SelectDevices", "(oa{sv})", (self.session,), types=V("u", 3))
        self.request(CAST, "SelectSources", "(oa{sv})", (self.session,), types=V("u", 1),
                     multiple=V("b", False), cursor_mode=V("u", 2))
        result = self.request(REMOTE, "Start", "(osa{sv})", (self.session, ""))
        if result.get("devices", 0) & 3 != 3 or not result.get("streams"):
            raise RuntimeError("Требуются разрешения на монитор, мышь и клавиатуру")
        self.node, props = result["streams"][0]
        self.width, self.height = props.get("logical_size", props.get("size", (0, 0)))
        self.mode = self.single_monitor_mode()
        self.name = "Монитор Wayland"
        if not self.mode and self.width and self.height:
            self.name += " · %s×%s" % (self.width, self.height)
    def open_remote(self):
        # Each capture pipeline needs a new PipeWire protocol connection. The same
        # granted session can open a fresh socket when Moonlight reconnects.
        reply, fds = self.bus.call_with_unix_fd_list_sync(
            SERVICE, ROOT, CAST, "OpenPipeWireRemote", V("(oa{sv})", (self.session, {})),
            None, Gio.DBusCallFlags.NONE, 3000, None, None)
        return fds.get(reply.unpack()[0])

    def single_monitor_mode(self):
        """Only associate Mutter's physical mode with the stream when the mapping is unique."""
        service = "org.gnome.Mutter.DisplayConfig"
        try:
            _, monitors, logical, _ = self.bus.call_sync(
                service, "/org/gnome/Mutter/DisplayConfig", service, "GetCurrentState", None,
                None, Gio.DBusCallFlags.NONE, 1000, None).unpack()
            if len(logical) == 1 and len(logical[0][5]) == 1:
                selected = logical[0][5][0]
                for monitor, modes, _props in monitors:
                    if monitor == selected:
                        for _, width, height, hz, _, _, props in modes:
                            if props.get("is-current"):
                                return [width, height, round(hz)]
        except GLib.Error:
            pass
        return None

    def notify(self, method, signature, *arguments):
        # Input does not wait for the compositor's reply: a round trip per event made
        # fast mouse motion queue up behind the portal. Replies are checked as they come.
        self.bus.call(SERVICE, ROOT, REMOTE, "Notify" + method,
                      V("(oa{sv}" + signature + ")", (self.session, {}, *arguments)),
                      None, Gio.DBusCallFlags.NONE, 3000, None, self.notified)

    def notified(self, bus, result):
        try:
            bus.call_finish(result)
        except GLib.Error as exc:
            self.failures += 1
            # One refused event (for example a key the compositor does not know) is not
            # a broken session; a run of them is.
            if self.failures >= 8:
                self.on_closed("Ввод Linux: " + exc.message)
        else:
            self.failures = 0

    def input(self, args):
        action, *data = args
        if action in ("key", "button"):
            key, down = data
            if action == "key":
                key = KEYS.get(key)
                if key is None:
                    return
                method, held = "KeyboardKeycode", self.keys
            else:
                method, held = "PointerButton", self.buttons
            self.notify(method, "iu", key, int(down))
            (held.add if down else held.discard)(key)
        elif action == "rel":
            self.notify("PointerMotion", "dd", *data)
        elif action == "abs":
            x, y, width, height = data
            if min(width, height, self.width, self.height) > 1:
                left, top, inner_width, inner_height = picture(self.width, self.height, width, height)
                px = min(max((x - left) / max(inner_width - 1, 1), 0), 1) * (self.width - 1)
                py = min(max((y - top) / max(inner_height - 1, 1), 0), 1) * (self.height - 1)
                self.notify("PointerMotionAbsolute", "udd", self.node, px, py)
        elif action == "wheel":
            horizontal, amount = data
            delta = amount / 120 * 15
            self.notify("PointerAxis", "dd", delta if horizontal else 0,
                        0 if horizontal else -delta)

    def release(self):
        for held, method in [(self.keys, "KeyboardKeycode"), (self.buttons, "PointerButton")]:
            for key in tuple(held):
                self.notify(method, "iu", key, 0)
                held.discard(key)

    def close(self):
        if self.subscription is not None:
            self.bus.signal_unsubscribe(self.subscription)
        if self.session:
            try:
                self.release()
            finally:
                self.call(SESSION, "Close", None, self.session)
