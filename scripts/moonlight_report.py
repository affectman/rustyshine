"""Attach Moonlight Qt statistics to a Rustyshine or Sunshine LAN measurement."""
import argparse
from collections import Counter
import csv
import math
import json
import os
from pathlib import Path
import re
import tempfile


FIELDS = {
    "Incoming frame rate from network": "incoming_fps",
    "Decoding frame rate": "decoding_fps",
    "Rendering frame rate": "rendering_fps",
    "Frames dropped by your network connection": "network_drop_pct",
    "Frames dropped due to network jitter": "jitter_drop_pct",
    "Average network latency": "rtt_ms",
    "Average decoding time": "decode_ms",
    "Average frame queue delay": "queue_ms",
    "Average rendering time (including monitor V-sync latency)": "render_ms",
}
METRIC = re.compile(r"(" + "|".join(map(re.escape, FIELDS)) + r"):\s*(\d+(?:\.\d+)?)\s*(FPS|%|ms)(?=\s|$)")
STREAM = re.compile(r"Video stream is (\d+)x(\d+)x(\d+) \(format (0x[0-9a-f]+)\)", re.I)
STAGES = ("decoding_fps", "rendering_fps")


def parse_mode(name):
    presets = {"1440p120-HEVC": (2560, 1440, 120, "HEVC"), "1080p60-H264": (1920, 1080, 60, "H264")}
    if name in presets:
        width, height, fps, codec = presets[name]
    else:
        match = re.fullmatch(r"(\d+)x(\d+)-(\d+)-(H\.?264|HEVC)", name or "", re.I)
        if not match:
            return None
        width, height, fps = map(int, match.groups()[:3])
        codec = codec_name(match[4])
    return {"width": width, "height": height, "fps": fps, "codec": codec}


def codec_name(value):
    name = str(value).upper()
    return "H264" if name == "H.264" else name


def read_stats(text, requested, *, snapshot=False, host_session=None, additional_logs=()):
    windows, modes = [], []
    sources = (text, *additional_logs)

    def read_source(source):
        current = {}
        announced = False
        scope = "snapshot" if snapshot else "window"

        def finish():
            nonlocal announced
            if current or announced:
                windows.append({"scope": scope, **current})
                current.clear()
            announced = False

        for line in source.splitlines():
            if match := STREAM.search(line):
                finish()
                scope = "snapshot" if snapshot else "window"
                width, height, fps = map(int, match.groups()[:3])
                fmt = int(match[4], 16)
                modes.append({"width": width, "height": height, "fps": fps,
                              "codec": {1: "H264", 0x100: "HEVC"}.get(fmt, match[4])})
                continue
            if "Global video stats" in line:
                finish()
                scope = "global"
                announced = True
                continue
            if "Video stream:" in line:
                if current:
                    finish()
                    scope = "snapshot" if snapshot else "window"
                announced = True
                continue
            match = METRIC.search(line)
            if not match:
                continue
            field = FIELDS[match[1]]
            if current and (field in current or field == "incoming_fps" or (field == "decoding_fps" and "rendering_fps" in current)):
                finish()
                scope = "snapshot" if snapshot else "window"
            current[field] = float(match[2])
        finish()

    for source in sources:
        read_source(source)
    negotiated = modes[0] if modes and all(mode == modes[0] for mode in modes) else None
    expected = (requested or negotiated or {}).get("fps")
    failures, missing = [], []
    if not windows:
        missing.append("no client frame statistics")
    if not expected:
        missing.append("unknown target FPS")
    if len(modes) > 1 and negotiated is None:
        failures.append("log contains conflicting negotiated modes")
    if requested and negotiated and any(requested[k] != negotiated[k] for k in requested):
        failures.append("client negotiated a different mode than requested")
    if host_session and requested:
        for key, value in requested.items():
            observed = host_session.get(key)
            normalize = codec_name if key == "codec" else str
            if observed is not None and normalize(observed) != normalize(value):
                failures.append(f"host session {key} {observed} differs from requested {value}")
    if any(error in source for source in sources for error in ("avcodec_send_packet() failed", "decode_slice_header error")):
        failures.append("client decoder rejected a frame")
    for index, window in enumerate(windows, 1):
        for stage in STAGES:
            if stage not in window:
                missing.append(f"sample {index}: {stage}")
            elif expected and window[stage] < expected * 0.90:
                failures.append(f"sample {index}: {stage} {window[stage]:g} below 90% of {expected:g} FPS")
    return {
        "status": "failed" if failures else "incomplete" if missing else "passed",
        "negotiated_mode": negotiated, "expected_fps": expected, "windows": windows,
        "scopes": sorted({window["scope"] for window in windows}),
        "failures": failures, "missing": missing,
    }


def read_json(path):
    data = path.read_bytes()
    try:
        return json.loads(data)  # Handles UTF-8/16 with a Windows PowerShell BOM.
    except UnicodeDecodeError:
        if os.name != "nt":
            raise
        return json.loads(data.decode("mbcs"))  # Legacy Set-Content ANSI output.


def read_diagnostics(path):
    data = path.read_bytes()
    if data.startswith((b"\xff\xfe", b"\xfe\xff")):
        return data.decode("utf-16", errors="replace")
    return data.decode("utf-8-sig", errors="replace")


def stream_diagnostics(client_log, client_dir, previous_logs, requested, host_session):
    sources = [read_diagnostics(client_log).strip()]
    for trace in sorted(client_dir.glob("Moonlight-*.log")):
        if previous_logs.get(trace) == trace.stat().st_mtime_ns:
            continue
        content = read_diagnostics(trace).strip()
        # A portable log may be an exact copy of the redirected console.
        if content and content not in sources:
            sources.append(content)
    stats = read_stats(sources[0], requested, host_session=host_session, additional_logs=sources[1:])
    return "\n".join(sources), stats


def write_json(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = tempfile.NamedTemporaryFile("w", encoding="utf-8", dir=path.parent, delete=False)
    try:
        with tmp:
            json.dump(data, tmp, indent=2, ensure_ascii=False, allow_nan=False)
            tmp.write("\n")
        os.replace(tmp.name, path)
    finally:
        Path(tmp.name).unlink(missing_ok=True)


def session_fields(session):
    if not session or not session.get("application"):
        return None
    return {k: session.get(k) for k in (
        "width", "height", "fps", "codec", "encoder", "bitrate", "fec_percent",
        "metrics", "production", "audio_metrics",
    )}


def desktop_delivery(path):
    """Complete one-second intervals between observed QPC events in a single worker."""
    first = last = frequency = worker = None
    sent_ticks = []
    ages = []
    with path.open(encoding="utf-8-sig", newline="") as source:
        for row in csv.DictReader(source):
            pid, hz = int(row["pid"]), int(row["frequency"])
            if hz <= 0 or (worker is not None and (pid, hz) != (worker, frequency)):
                raise ValueError("Expected one DXGI worker and a consistent positive QPC frequency")
            worker, frequency = pid, hz
            acquired, at, present = (int(row[key]) for key in ("acquired_qpc", "event_qpc", "last_present_qpc"))
            if not 0 < present <= acquired <= at:
                raise ValueError("Invalid DXGI QPC timestamps")
            first = acquired if first is None else min(first, acquired)
            last = at if last is None else max(last, at)
            if row["outcome"] == "sent":
                sent_ticks.append(at)
                ages.append((at - present) * 1000 / hz)
    seconds = (last - first) // frequency if first is not None else 0
    windows = Counter((tick - first) // frequency for tick in sent_ticks)
    good = sum(count >= 118 for second, count in windows.items() if second < seconds)
    ages.sort()
    return {"full_seconds": seconds, "seconds_at_118_fps": good,
            "fraction_at_118_fps": good / seconds if seconds else None,
            "sent_updates": len(ages),
            "present_to_sent_ms": {f"p{q}": ages[math.ceil(len(ages) * q / 100) - 1] if ages else None
                                  for q in (50, 95, 99)}}


def add_client(run_dir, text, snapshot=False, desktop_updates=None):
    run = read_json(run_dir / "run.json")
    path = run_dir / "summary.json"
    summary = read_json(path) if path.exists() else {}
    if summary.get("host_measurement") == "running":
        raise ValueError("Wait for Measure-Lan to finish before attaching client statistics")
    requested = parse_mode(run["mode"])
    client = read_stats(text, requested, snapshot=snapshot, host_session=summary.get("host_session"))
    if desktop_updates is not None:
        if requested != parse_mode("2560x1600-120-HEVC"):
            raise ValueError("The 118 FPS acceptance target requires 2560x1600-120-HEVC")
        delivery = desktop_delivery(desktop_updates)
        client["desktop_delivery"] = delivery
        if delivery["full_seconds"] < 299:
            client["missing"].append("fewer than 299 complete seconds of desktop updates")
        if delivery["full_seconds"] and delivery["fraction_at_118_fps"] < 0.95:
            client["failures"].append("fewer than 95% of full seconds reached 118 sent desktop updates")
        totals = [w for w in client["windows"] if w["scope"] == "global"]
        if len(totals) != 1 or any(k not in totals[0] for k in ("rendering_fps", "incoming_fps", "decoding_fps")):
            client["missing"].append("one complete Moonlight global summary for this run is required")
        elif totals[0]["rendering_fps"] < 118:
            client["failures"].append("client rendered fewer than 118 FPS")
        if not client["negotiated_mode"] and not all(
                (summary.get("host_session") or {}).get(k) is not None for k in requested):
            client["missing"].append("negotiated mode unavailable")
        client["status"] = "failed" if client["failures"] else "incomplete" if client["missing"] else "passed"
    summary.update(host_sha256=run.get("installed_exe_sha256") or summary.get("host_sha256"),
                   requested_mode=run["mode"], client_metrics=client)
    summary.setdefault("host_session", None)
    write_json(path, summary)
    return client


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run_dir", type=Path, help="directory containing Measure-Lan's run.json")
    parser.add_argument("--client-log", type=Path, required=True, help="Moonlight log for this specific run")
    parser.add_argument("--snapshot", action="store_true", help="input is transcribed from the stats overlay")
    parser.add_argument("--desktop-updates", type=Path, help="desktop-updates.csv from the same five-minute 1600p120 run")
    args = parser.parse_args()
    stats = add_client(args.run_dir, read_diagnostics(args.client_log), args.snapshot, args.desktop_updates)
    print(args.run_dir / "summary.json", stats["status"], *stats["failures"], *stats["missing"], sep="\n")
    raise SystemExit(0 if stats["status"] == "passed" else 1)
