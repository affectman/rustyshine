"""Check the lab's picture scenario: decode what labclient recorded from the stream.

    python -B scripts/lab/frame_check.py <scenario-frame.json> <output directory>

FrameProbe.ps1 shows four coloured quadrants and a centre square that flips between black and
yellow on every Space press. The stream passes when the pattern is on screen and every press
reaches a frame before the next press, measured on the client's clock from the moment the key
left to the arrival of the first frame that shows it. Writes frame-check.json and two PNGs.
"""
import json
import statistics
import sys
from pathlib import Path

import av
import numpy as np
from PIL import Image

COLORS = {
    "red": (220, 30, 30),
    "green": (30, 200, 60),
    "blue": (40, 60, 220),
    "white": (240, 240, 240),
    "off": (0, 0, 0),
    "on": (250, 220, 0),
}
# Inside each quadrant and clear of the centre square, also with 4:3 letterboxed into 16:9.
QUADRANTS = {"red": (0.2, 0.2), "green": (0.8, 0.2), "blue": (0.2, 0.8), "white": (0.8, 0.8)}
# 4:2:0, limited range and compression move a flat colour by a few tens at most.
TOLERANCE = 45
LATENCY_LIMIT_MS = 500


def sample(image, fx, fy):
    h, w = image.shape[:2]
    x, y = int(fx * w), int(fy * h)
    return image[y - 4 : y + 5, x - 4 : x + 5].reshape(-1, 3).mean(axis=0)


def near(value, name):
    return bool(np.all(np.abs(value - np.array(COLORS[name])) <= TOLERANCE))


def centre_state(image):
    # Up and left of the middle: the focus click leaves the cursor's arrow at the middle,
    # drawn down and to the right of it.
    value = sample(image, 0.42, 0.42)
    return next((name for name in ("off", "on") if near(value, name)), None)


def run_length(line, at):
    """Length of the unbroken run of True in `line` through index `at`."""
    if not line[at]:
        return 0
    low, high = at, at
    while low > 0 and line[low - 1]:
        low -= 1
    while high < len(line) - 1 and line[high + 1]:
        high += 1
    return high - low + 1


def centre_box(image):
    """Width and height in pixels of the black centre square. Only its own run counts: the
    bars around a screen of another shape are black too. The row and the column pass above
    and left of the middle, clear of the cursor's arrow."""
    h, w = image.shape[:2]
    dark = np.all(image < 40, axis=2)
    return run_length(dark[int(h * 0.4)], w // 2), run_length(dark[:, int(w * 0.45)], h // 2)


def geometry(image, probe):
    """Whether the stream keeps the guest screen's proportions. The centre square is 30 % of
    the screen each way, so its shape in the frame is the screen's shape as streamed."""
    width, height = centre_box(image)
    if not (probe.get("width") and probe.get("height") and width and height):
        return None
    screen = probe["width"] / probe["height"]
    shown = width / height
    return {
        "screen": f"{probe['width']}x{probe['height']}",
        "stream": f"{image.shape[1]}x{image.shape[0]}",
        "screen_aspect": round(screen, 3),
        "shown_aspect": round(shown, 3),
        "kept": abs(shown / screen - 1) < 0.03,
    }


def decode(codec, stream, index):
    """Yield (arrival ms, RGB frame) for every picture, in stream order."""
    decoder = av.CodecContext.create(codec, "r")
    decoder.thread_count = 1
    for number, (_, offset, length) in enumerate(index):
        packet = av.Packet(stream[offset : offset + length])
        packet.pts = number
        try:
            frames = decoder.decode(packet)
        except av.error.InvalidDataError:
            continue
        for picture in frames:
            unit = picture.pts if picture.pts is not None else number
            yield index[unit][0], picture.to_ndarray(format="rgb24")


def main():
    report_path, out = Path(sys.argv[1]), Path(sys.argv[2])
    report = json.loads(report_path.read_text(encoding="utf-8"))
    index, marks = report["video_index"], report["marks"]
    codec = report.get("codec", "h264")
    stream = Path(f"{report_path}.video").read_bytes()
    pictures = list(decode(codec, stream, index))
    result = {"codec": codec, "units": len(index), "pictures": len(pictures), "presses": len(marks)}
    failures = []
    if not pictures:
        failures.append("nothing decoded")

    pattern = next(
        ((at, image) for at, image in pictures
         if all(near(sample(image, *where), name) for name, where in QUADRANTS.items())
         and centre_state(image) == "off"),
        None,
    )
    if pattern is None:
        last = pictures[-1][1] if pictures else None
        if last is not None:
            Image.fromarray(last).save(out / "frame-last.png")
            result["last_samples"] = {
                name: [round(v) for v in sample(last, *where)] for name, where in QUADRANTS.items()
            }
        failures.append("the probe's pattern never appeared")
    else:
        result["pattern_ms"] = round(pattern[0], 1)
        Image.fromarray(pattern[1]).save(out / "frame-pattern.png")
        probe_path = out / "probe.json"
        if probe_path.exists():
            probe = json.loads(probe_path.read_text(encoding="utf-8-sig"))
            result["geometry"] = geometry(pattern[1], probe)

    latencies, saved_pressed = [], False
    for number, pressed in enumerate(marks):
        wanted = "on" if number % 2 == 0 else "off"
        until = marks[number + 1] if number + 1 < len(marks) else pressed + 1500
        shown = next(
            ((at, image) for at, image in pictures
             if pressed <= at < until and centre_state(image) == wanted),
            None,
        )
        if shown is None:
            failures.append(f"press {number + 1} ({wanted}) never reached a frame")
            continue
        latencies.append(shown[0] - pressed)
        if wanted == "on" and not saved_pressed:
            Image.fromarray(shown[1]).save(out / "frame-pressed.png")
            saved_pressed = True
    shape = result.get("geometry")
    if shape and not shape["kept"]:
        failures.append(f"screen {shape['screen']} ({shape['screen_aspect']}) streamed as "
                        f"{shape['stream']} with proportions {shape['shown_aspect']}: stretched")
    if latencies:
        result["press_to_frame_ms"] = [round(v, 1) for v in latencies]
        result["p50_ms"] = round(statistics.median(latencies), 1)
        ordered = sorted(latencies)
        result["p95_ms"] = round(ordered[(len(ordered) - 1) * 95 // 100], 1)
        result["max_ms"] = round(max(latencies), 1)
        if max(latencies) > LATENCY_LIMIT_MS:
            failures.append(f"slowest press {max(latencies):.0f} ms, limit {LATENCY_LIMIT_MS} ms")
    result["failures"] = failures
    (out / "frame-check.json").write_text(json.dumps(result, indent=2), encoding="utf-8")

    print(f"info {codec}: {len(pictures)} pictures from {len(index)} access units")
    if "pattern_ms" in result:
        print(f"ok   pattern on screen at {result['pattern_ms']} ms")
    if latencies:
        print(f"ok   {len(latencies)}/{len(marks)} presses on screen: "
              f"p50 {result['p50_ms']} ms, p95 {result['p95_ms']} ms, max {result['max_ms']} ms "
              "(key sent -> frame received)")
    shape = result.get("geometry")
    if shape and shape["kept"]:
        print(f"ok   proportions kept: screen {shape['screen']} in a {shape['stream']} stream")
    for failure in failures:
        print(f"FAIL {failure}")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
