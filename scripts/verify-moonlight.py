"""Exercise a release build with the official Moonlight Qt Windows client.

Runs only on loopback. The portable client identity and the host's trust store
live in a temporary directory. Nothing is sent to an existing Sunshine host.
"""
import argparse
import ctypes
from ctypes import wintypes
import http.client
import hashlib
from functools import partial
import json
import os
import socket
import secrets
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from pathlib import Path
from moonlight_report import parse_mode, read_stats, session_fields, stream_diagnostics, write_json

PORT = 49989
PANEL = f"http://127.0.0.1:{PORT + 1}"


def panel_request(path, body=None, token=None, *, owner_link):
    from urllib.parse import parse_qs, urlsplit
    key = parse_qs(urlsplit(owner_link.read_text()).fragment)["access"][0]
    headers = {"Content-Type": "application/json", "X-Rustyshine-Access": key}
    if token:
        headers["X-Rustyshine-Token"] = token
    data = json.dumps(body).encode() if body is not None else None
    req = urllib.request.Request(PANEL + path, data=data, headers=headers)
    with urllib.request.urlopen(req, timeout=3) as reply:
        return json.load(reply)


def wait_for(callback, timeout=20):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            result = callback()
            if result:
                return result
        except (OSError, http.client.HTTPException):
            pass
        time.sleep(0.15)
    raise RuntimeError("Timed out waiting for " + callback.__name__)


def host_status(state, kind):
    status = state["host_status"]
    return status if status["kind"] == kind else None


def approve_fixture(request, token, name, executable):
    game = {"name": name, "executable": str(executable)}
    request("/settings", {"display": "", "games": [game]}, token)
    request("/games/approve", {"game": game}, token)


def stop(process):
    if process.poll() is None:
        process.terminate()
    process.wait(timeout=10)


def interrupt_host_console(process):
    # A detached helper attaches only to the test host's private console.
    sender = """import ctypes, sys, time
kernel = ctypes.WinDLL("kernel32", use_last_error=True)
kernel.FreeConsole()
assert kernel.AttachConsole(int(sys.argv[1])), ctypes.get_last_error()
assert kernel.SetConsoleCtrlHandler(None, True)
assert kernel.GenerateConsoleCtrlEvent(0, 0)
time.sleep(0.4)
"""
    subprocess.run([sys.executable, "-c", sender, str(process.pid)], check=True,
                   creationflags=subprocess.CREATE_NO_WINDOW, timeout=5)
    assert process.wait(timeout=10) == 0, "Host did not shut down cleanly"


def wait_for_motion_exit(root):
    # A WinForms window closes slightly before its process releases inherited log handles.
    pid_file = root / "motion-pids.txt"
    if not pid_file.exists():
        return
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
    kernel.OpenProcess.restype = wintypes.HANDLE
    kernel.WaitForSingleObject.argtypes = [wintypes.HANDLE, wintypes.DWORD]
    kernel.CloseHandle.argtypes = [wintypes.HANDLE]
    for pid in pid_file.read_text().splitlines():
        handle = kernel.OpenProcess(0x00100000, False, int(pid))
        if handle:
            try:
                assert kernel.WaitForSingleObject(handle, 10000) == 0, "Motion fixture did not exit"
            finally:
                kernel.CloseHandle(handle)


def local_console():
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    session = wintypes.DWORD()
    if not kernel.ProcessIdToSessionId(os.getpid(), ctypes.byref(session)):
        raise ctypes.WinError(ctypes.get_last_error())
    return session.value == kernel.WTSGetActiveConsoleSessionId()


def windows_layout():
    import win32api
    result = {}
    for handle, _, _ in win32api.EnumDisplayMonitors():
        info = win32api.GetMonitorInfo(handle)
        mode = win32api.EnumDisplaySettings(info["Device"], -1)
        result[info["Device"]] = (info["Flags"] & 1, mode.Position_x, mode.Position_y,
                                  mode.PelsWidth, mode.PelsHeight, mode.DisplayFrequency, mode.DisplayOrientation)
    return result


def verify_exclusive_capture(host, fixture, root, av):
    bitstream = root / "exclusive.hevc"
    animation = subprocess.Popen([fixture], cwd=root, env={**os.environ, "RUSTYSHINE_QA_MARKER":"1"})
    try:
        wait_for(lambda: list(root.glob("motion-*.running")))
        probe = subprocess.run([host, "probe", "hevc", "1440p120", "--virtual-only", "--output", bitstream],
                               capture_output=True, timeout=35, creationflags=subprocess.CREATE_NO_WINDOW)
        assert probe.returncode == 0 and b"2560, 1440, 120" in probe.stdout, (probe.stdout, probe.stderr)
        positions = set()
        with av.open(str(bitstream), format="hevc") as video:
            count = 0
            for frame in video.decode(video=0):
                assert (frame.width, frame.height) == (2560, 1440)
                if count % 6 == 0:
                    # Sample the full screen. Windows can relocate and rescale the
                    # fixture while the physical display departs.
                    image = frame.to_ndarray(format="rgb24")[::8,::4]
                    green = (image[:,:,1]>185) & (image[:,:,0]<60) & (image[:,:,2]>65) & (image[:,:,2]<205)
                    columns = (green.sum(axis=0)>=12).nonzero()[0]
                    if len(columns)>=4:
                        positions.add(int(columns[len(columns)//2]))
                count += 1
        assert count == 360 and len(positions) >= 3, (count, positions, probe.stdout)
        print(f"PASS exclusive 1440p120: FFmpeg decoded {count} frames; moving marker in {len(positions)} positions", flush=True)
    finally:
        (root / "stop-motion").touch()
        try:
            animation.wait(timeout=10)
        finally:
            stop(animation)
        (root / "stop-motion").unlink()
        (root / "motion-pids.txt").unlink(missing_ok=True)


DELIVERY_LOG = "Backend frame timestamp to last local UDP send (delivered frames)"


def verify(host, moonlight, displays=False, output_directory=Path("target/moonlight-qa")):
    if displays and not local_console():
        raise RuntimeError("Windows display tests require the local console. An RDP session has a different display topology.")
    output_directory.mkdir(parents=True, exist_ok=True)
    reports = Path(tempfile.mkdtemp(prefix=time.strftime("%Y%m%d-%H%M%S-"), dir=output_directory))
    print("Session reports:", reports.resolve(), flush=True)
    host_sha = hashlib.sha256(host.read_bytes()).hexdigest()
    with tempfile.TemporaryDirectory(prefix="rustyshine-qa-") as tmp:
        root = Path(tmp)
        request = partial(panel_request, owner_link=root / "host" / "panel-url")
        for port in (PORT - 5, PORT, PORT + 1, PORT + 21):
            with socket.socket() as probe:
                probe.bind(("127.0.0.1", port))
        for port in (PORT + 9, PORT + 10, PORT + 11):
            with socket.socket(type=socket.SOCK_DGRAM) as probe:
                probe.bind(("127.0.0.1", port))
        (root / "portable.dat").touch()
        with (root / "host.log").open("wb") as log:
            startup = subprocess.STARTUPINFO()
            startup.dwFlags |= subprocess.STARTF_USESHOWWINDOW
            startup.wShowWindow = 0
            def start_host():
                return subprocess.Popen([host, "--bind", "127.0.0.1", "--port", str(PORT),
                                       "--data-dir", root / "host"], stdout=log, stderr=log,
                                      startupinfo=startup, creationflags=(subprocess.CREATE_NEW_CONSOLE if displays
                                                                         else subprocess.CREATE_NO_WINDOW))
            server = start_host()
            client_dir = root
            clients = []
            client_logs = []
            def client(*args):
                client_log = (root / f"client-{len(clients)}.txt").open("wb")
                client_logs.append(client_log)
                child = subprocess.Popen([moonlight, *args], cwd=client_dir, stdout=subprocess.PIPE if args[0] == "list" else client_log,
                                         stderr=client_log, creationflags=subprocess.CREATE_NO_WINDOW)
                clients.append(child)
                return child
            address = f"127.0.0.1:{PORT}"
            try:
                wait_for(lambda: request("/state"))
                token = request("/state")["token"]
                try:
                    request("/settings", {"display": "", "games": []})
                except urllib.error.HTTPError as e:
                    assert e.code == 403
                else:
                    raise AssertionError("Admin accepted unauthenticated mutation")
                pin = str(1000 + secrets.randbelow(9000))
                pairing = client("pair", address, "--pin", pin)
                pending = wait_for(lambda: request("/state")["pending"])
                request("/pin", {"id": pending, "pin": pin}, token)
                fingerprint = wait_for(lambda: request("/state")["clients"])[0]
                wait_for(lambda: b"Desktop" in client("list", address).communicate(timeout=10)[0])
                stop(pairing)
                app = "Catalog smoke test"
                fixture = Path(os.environ["SystemRoot"]) / "System32" / "hostname.exe"
                approve_fixture(request, token, app, fixture)
                assert app.encode() in client("list", address).communicate(timeout=12)[0]
                physical_outputs = request("/state")["displays"]
                original_layout = windows_layout() if displays else None
                for codec, mode, fps, title in [("H.264", "--1080", 60, "Desktop"),
                                                ("HEVC", "--1440", 120, app)]:
                    if displays and codec == "HEVC":
                        physical_identity = fingerprint
                        request("/profile", {"fingerprint": physical_identity, "profile": {"name": "Physical QA"}}, token)
                        client_dir = root / "virtual-client"
                        client_dir.mkdir()
                        (client_dir / "portable.dat").touch()
                        pin = str(1000 + secrets.randbelow(9000))
                        pairing = client("pair", address, "--pin", pin)
                        pending = wait_for(lambda: request("/state")["pending"])
                        request("/pin", {"id": pending, "pin": pin}, token)
                        fingerprint = wait_for(lambda: next((fp for fp in request("/state")["clients"]
                                                             if fp != physical_identity), None))
                        wait_for(lambda: b"Desktop" in client("list", address).communicate(timeout=10)[0])
                        stop(pairing)
                        request("/profile", {"fingerprint": fingerprint, "profile": {
                            "name": "Moonlight QA", "virtual_monitor": True, "exclusive": False
                        }}, token)
                    preset = "1440p120-HEVC" if codec == "HEVC" else "1080p60-H264"
                    report_path = reports / preset / "summary.json"
                    target = parse_mode(preset)
                    report = {"requested_mode": preset, "host_sha256": host_sha, "host_session": None,
                              "client_metrics": read_stats("", target)}
                    write_json(report_path, report)
                    previous = (root / "host.log").read_bytes().count(DELIVERY_LOG.encode())
                    old_logs = {f: f.stat().st_mtime_ns for f in client_dir.glob("Moonlight-*.log")}
                    stream = client("stream", address, title, mode, "--fps", str(fps),
                                    "--video-codec", codec, "--bitrate", "30000",
                                    "--display-mode", "windowed", "--no-background-gamepad")
                    client_log = Path(client_logs[-1].name)
                    status = wait_for(lambda: host_status(request("/state"), "streaming"))
                    if displays and codec == "HEVC":
                        current = request("/state")
                        assert set(physical_outputs) < set(current["displays"])
                        assert "2560×1440 · 120 Гц" in current["screen"], current["screen"]
                    width, height, host_codec = (1920, 1080, "H264") if codec == "H.264" else (2560, 1440, "Hevc")
                    assert (status["width"], status["height"], status["fps"], status["codec"]) == (width, height, fps, host_codec), status
                    wait_for(lambda: (root / "host.log").read_bytes().count(DELIVERY_LOG.encode()) >= previous + 2, 55)
                    if title == app:
                        assert socket.gethostname().lower().encode() in (root / "host.log").read_bytes().lower().splitlines()
                    metrics = [l for l in (root / "host.log").read_text(encoding="utf-8", errors="replace").splitlines()
                               if DELIVERY_LOG in l][-1]
                    print(codec, mode, metrics, flush=True)
                    report["host_session"] = session_fields(request("/state")["session"])
                    write_json(report_path, report)
                    client("quit", address)
                    print("quit requested", flush=True)
                    wait_for(lambda: stream.poll() is not None)
                    diagnostics, stats = stream_diagnostics(client_log, client_dir, old_logs, target, report["host_session"])
                    report["client_metrics"] = stats
                    write_json(report_path, report)
                    if stats["status"] != "passed":
                        raise RuntimeError(", ".join(stats["failures"] + stats["missing"]))
                    for stat in dict.fromkeys(diagnostics.splitlines()):
                        if any(fragment in stat.lower() for fragment in (
                            "using ffmpeg", "using d3d", "chosen decoder", "using software", "hardware decoder",
                            "incoming frame rate", "frames dropped", "decoding time", "decoder queue",
                            "average frame queue", "average rendering", "discarding frame", "decoder error"
                        )):
                            print(stat, flush=True)
                    print(f"Moonlight FPS verified in {len(stats['windows'])} stats sample(s)", flush=True)
                    wait_for(lambda: host_status(request("/state"), "waiting"))
                if displays:
                    # This fixture stays alive across disconnection. Its PID log detects a
                    # duplicate launch even if the original window is still visible.
                    source = Path(__file__).resolve().parent / "fixtures" / "DisplayMotion.cs"
                    compiler = Path(os.environ["SystemRoot"]) / "Microsoft.NET/Framework64/v4.0.30319/csc.exe"
                    fixture = root / "Motion.exe"
                    subprocess.run([str(compiler), "/nologo", "/target:winexe", "/out:" + str(fixture),
                                    "/reference:System.Windows.Forms.dll", "/reference:System.Drawing.dll",
                                    str(source)], check=True, capture_output=True)
                    initial = request("/state")["displays"]
                    request("/profile", {"fingerprint":fingerprint, "profile":{
                        "name":"Moonlight QA","virtual_monitor":True,"exclusive":True}}, token)
                    profiles = request("/state")["profiles"]
                    approve_fixture(request, token, app, fixture)

                    # Keep the loopback renderer on an active display during the FPS
                    # comparison. For exclusive output, decode the host bitstream
                    # independently of the Windows display used by the Qt test client.
                    import av
                    verify_exclusive_capture(host, fixture, root, av)

                    def start_motion():
                        proc = client("stream", address, app, "--resolution", "1920x800", "--fps", "60",
                                      "--video-codec", "H.264", "--display-mode", "windowed", "--no-background-gamepad")
                        def ready():
                            current = request("/state")
                            if failure := host_status(current, "launch_failed"):
                                raise RuntimeError(failure["detail"])
                            return current if host_status(current, "streaming") and "1920×800 · 60 Гц" in current["screen"] else None
                        state = wait_for(ready, 35)
                        assert len(state["displays"]) == 1 and state["displays"] != initial
                        return proc, state["screen"]

                    def restored():
                        current = request("/state")
                        return current["displays"] == initial and not current["screen"] and windows_layout() == original_layout

                    process, screen = start_motion()
                    pid_file = root / "motion-pids.txt"
                    wait_for(lambda: pid_file.exists() and pid_file.stat().st_size)
                    pid_log = pid_file.read_text()
                    stop(process)
                    wait_for(lambda: host_status(request("/state"), "reconnecting"), 35)
                    resumed, same_screen = start_motion()
                    assert same_screen == screen and pid_file.read_text() == pid_log, "Resume replaced screen or game"
                    stop(resumed)
                    wait_for(lambda: host_status(request("/state"), "reconnecting"), 35)
                    started = time.monotonic()
                    wait_for(restored, 70)
                    duration = time.monotonic() - started
                    assert 57 <= duration <= 65, duration
                    print(f"PASS same-process resume at 1920x800 and restoration after {duration:.1f}s", flush=True)

                    # Restart with the same host identity while its exclusive screen is active.
                    lost_client, _ = start_motion()
                    stop(server)
                    stop(lost_client)
                    time.sleep(5)  # Let the driver end the previous monitor lease first.
                    server = start_host()
                    wait_for(restored)
                    state = request("/state")
                    token = state["token"]
                    assert state["profiles"] == profiles and fingerprint in state["clients"]
                    assert state["settings"]["games"][0]["name"] == app
                    assert app.encode() in client("list", address).communicate(timeout=12)[0]
                    print("PASS crash recovery, persistent trust, game catalog and screen profile", flush=True)

                    manual, _ = start_motion()
                    request("/restore", {}, token)
                    wait_for(restored)
                    stop(manual)
                    closing, _ = start_motion()
                    interrupt_host_console(server)
                    wait_for(lambda: windows_layout() == original_layout, 10)
                    stop(closing)
                    server = start_host()
                    wait_for(restored)
                    token = request("/state")["token"]
                    print("PASS graceful console shutdown restored the original display before restart", flush=True)
                    revoked, _ = start_motion()
                    request("/revoke", {"fingerprint": fingerprint}, token)
                    wait_for(restored)
                    stop(revoked)
                    assert request("/state")["clients"] == [physical_identity]
                    assert physical_identity in request("/state")["profiles"]
                    client_dir = root
                    request("/profile", {"fingerprint": physical_identity, "profile":{
                        "name":"Physical QA", "match_mode":True}}, token)
                    physical = client("stream", address, "Desktop", "--1080", "--fps", "60",
                                      "--video-codec","H.264","--display-mode","windowed","--no-background-gamepad")
                    wait_for(lambda: "1920×1080 · 60 Гц" in request("/state")["screen"])
                    client("quit", address)
                    wait_for(restored)
                    stop(physical)
                    before = pid_file.read_text()
                    invalid = client("stream", address, app, "--resolution", "1622x946", "--fps", "60",
                                     "--display-mode","windowed","--no-background-gamepad")
                    wait_for(lambda: "does not support" in (host_status(request("/state"), "launch_failed") or {}).get("detail", ""))
                    wait_for(restored)
                    assert pid_file.read_text() == before, "Game started on an unsupported physical mode"
                    stop(invalid)
                    print("PASS physical mode switch, exact topology recovery and unsupported-mode rejection", flush=True)
                    request("/revoke", {"fingerprint": physical_identity}, token)
                    print("PASS two independent paired identities from the same IP")
                    print("PASS immediate manual recovery and revocation during exclusive capture", flush=True)
                else:
                    request("/revoke", {"fingerprint": fingerprint}, token)
                assert request("/state")["clients"] == []
                result, _ = client("list", address).communicate(timeout=12)
                assert b"Desktop" not in result
                print("PASS pairing, catalog, app launch, H.264/HEVC streaming, reconnect, revoke and admin authorization")
            except Exception:
                if server.poll() is None:
                    try:
                        last_state = request("/state")
                        print("Final host status:", last_state["status"], last_state["screen"], flush=True)
                    except Exception as status_error:
                        print("Could not read final host status:", type(status_error).__name__, flush=True)
                for trace in sorted(root.glob("*.log"))+sorted(root.glob("client-*.txt")):
                    if trace.name == "host.log":
                        continue
                    lines = [line for line in trace.read_text(encoding="utf-8", errors="replace").splitlines()
                             if not any(secret in line.lower() for secret in ("rikey", "--pin", "pairingsecret", "clientcert", "token"))
                             and any(k in line.lower() for k in ("error", "failed", "disconnect", "frame", "decoder", "renderer", "window", "terminat", "timeout", "quit", "rtsp"))]
                    if lines:
                        print(trace.name, "\n".join(lines[:32] + lines[-12:]), flush=True)
                print((root / "host.log").read_text(encoding="utf-8", errors="replace")[-3200:])
                raise
            finally:
                try:
                    if displays:
                        (root / "stop-motion").touch()
                        if local_console():
                            if server.poll() is not None:
                                server = start_host()
                            token = wait_for(lambda: request("/state")["token"])
                            request("/restore", {}, token)
                        wait_for_motion_exit(root)
                finally:
                    for child in clients:
                        stop(child)
                    for handle in client_logs:
                        handle.close()
                    stop(server)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("host", type=Path)
    parser.add_argument("moonlight", type=Path)
    parser.add_argument("--output-directory", type=Path, default=Path("target/moonlight-qa"))
    parser.add_argument("--displays", action="store_true",
                        help="exercise the installed Rustyshine virtual monitor (elevated host), temporarily disable physical screens and test crash recovery")
    options = parser.parse_args()
    verify(options.host.resolve(strict=True), options.moonlight.resolve(strict=True), options.displays,
           options.output_directory)

