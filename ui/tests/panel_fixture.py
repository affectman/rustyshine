"""A Windows host with NVENC for the redesigned panel's browser tests."""
import copy
from pathlib import Path
from urllib.parse import urlsplit

DIST = Path(__file__).resolve().parents[1] / "dist"
# The catalogs the host serves at /i18n/<code>.json, as src/panel/http.rs embeds them.
CATALOGS = Path(__file__).resolve().parents[1] / "src" / "shared" / "i18n"
NVENC = dict(preset=None, passes="auto", spatial_aq=None, vbv_increase=0)
BALANCE = dict(bitrate_limit_mbps=0, fec_percent=20, adaptive_bitrate=True, nvenc=NVENC,
               nvenc_input="nv12", nvenc_nv12="video-processor")


def preset(pid, name, fields, available=True, reason=None):
    return dict(id=pid, name=name, summary=name + " summary", fields={**BALANCE, **fields}, nvenc=True,
                desktop_idle=pid == "text", available=available, unavailable_reason=reason,
                measured=False, notes=[])


def presets():
    return [
        preset("games", "Игры", dict(nvenc_nv12="shader")),
        preset("balance", "Баланс", {}),
        preset("quality", "Качество", dict(nvenc=dict(preset=4, passes="auto", spatial_aq=True, vbv_increase=50),
                                           nvenc_nv12="async-video-processor")),
        preset("text", "Текст и работа", dict(nvenc_input="bgra", nvenc_nv12="shader")),
        preset("wifi", "Wi‑Fi", dict(bitrate_limit_mbps=40, fec_percent=40)),
    ]


def state(**changes):
    network = dict(bind="0.0.0.0", base=47989, vpn=None, direct=False, upnp=False)
    value = dict(
        status="Ready", host_status=dict(kind="waiting"), screen="", pending=None,
        clients=["mac"], profiles={"mac": dict(name="MacBook", display="")}, profile_errors={},
        token="fixture", app_ids={},
        settings=dict(display="", audio_output="", games=[], stream=dict(
            bitrate_limit_mbps=0, fec_percent=20, keyboard=True, mouse=True, gamepad=True,
            linux_encoder="auto", windows_encoder="auto", nvenc=NVENC)),
        capabilities=dict(os="Windows", games=False, match_mode=True, gamepad=False, virtual_display=True,
                          encoders=["NVENC"], nvenc_bgra=True, codecs=["H.264", "HEVC"], diagnostics=[],
                          audio_outputs=[], default_audio="", displays=[]),
        session=dict(active=False),
        network=dict(active=network, saved=network, pending=False, cli={},
                     interfaces=[dict(address="192.168.1.120", name="Ethernet")],
                     tcp=[47984, 47989, 48010], udp=[47998, 47999, 48000], panel_port=47990, warning=None),
        admin=dict(remote=False, address=None, fingerprint=None, error=None),
        hardware=dict(revision="r1"), onboarding=dict(done=True),
        tuning=dict(
            presets=presets(), device_presets=presets(), measured=False,
            host=dict(current=dict(id="balance", exact=True), recommended="games",
                      reasons=[dict(text="Экран {display} работает на {hz} Гц: для игр важна каждая миллисекунда.",
                                    args=dict(display="DELL", hz="165"))],
                      fields=BALANCE),
            devices={"mac": dict(current="inherit", fields=BALANCE)}),
        hardware_test=dict(state="idle", available=True, unavailable_reason=None, progress=None,
                           elapsed_ms=0, error=None),
    )
    value.update(copy.deepcopy(changes))
    return value


HARDWARE = dict(revision="r1", generated_at_ms=0, report=dict(
    system=dict(os="Windows 11 24H2", build="26100.1", cpu="Fixture CPU", cores=8, threads=16, memory_mb=32768),
    gpus=[dict(name="NVIDIA GeForce RTX 3080 Ti", vendor="NVIDIA", vendor_id=0x10de, device_id=0x2208,
               vram_mb=12288, driver="566.36", encoder="NVENC", preferred=True,
               codecs=["H.264", "HEVC", "HEVC Main10"], nvenc=None)],
    displays=[dict(id="\\\\.\\DISPLAY1", name="DELL S2721DGF (\\\\.\\DISPLAY1)", gpu=None, primary=True,
                   width=2560, height=1440, hz=144, native_width=2560, native_height=1440, max_hz=165,
                   hdr=False, virtual_display=False)],
    virtual_displays=dict(installed=True, hdr=False, version="0.5.0.0", problem=0),
    network=[dict(name="Ethernet", description="Fixture NIC", kind="ethernet", up=True, link_mbps=2500,
                  addresses=["192.168.1.120"], default_route=True, carries_bind=True)],
    diagnostics=[]),
    test=dict(state="none", stale_reason=None, completed_at_ms=None, rows=[]))


def handler(current, posts, replies=None, hardware=None):
    """Serve the built panel, /state from `current()`, and record POST bodies."""
    replies = replies or {}

    async def respond(route, request=None):
        path = urlsplit(route.request.url).path
        if path == "/state":
            return await route.fulfill(json=current())
        if path == "/hardware":
            return await route.fulfill(json=hardware or HARDWARE)
        if route.request.method == "POST":
            posts.append((path, route.request.post_data_json))
            reply = replies.get(path)
            if callable(reply):
                reply = reply(route.request.post_data_json)
            if reply:
                return await route.fulfill(status=reply[0], json=reply[1])
            return await route.fulfill(json={})
        if path.startswith("/i18n/") and path.count("/") == 2:
            catalog = CATALOGS / path.removeprefix("/i18n/")
            if catalog.suffix == ".json" and catalog.stem not in ("en", "ru") and catalog.is_file():
                return await route.fulfill(path=catalog)
            return await route.fulfill(status=403, body="")
        target = DIST / (path[1:] or "index.html")
        if target.is_file():
            return await route.fulfill(path=target)
        await route.abort()

    return respond


def mode(page, value):
    # Only the first load: a reload must keep what the page itself stored.
    return page.add_init_script(
        f"if (!localStorage.getItem('rustyshine-mode')) localStorage.setItem('rustyshine-mode', '{value}')")
