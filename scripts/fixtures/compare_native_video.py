"""Compare offscreen_hardware_parity outputs using an independent FFmpeg decoder (PyAV)."""
import argparse
import hashlib
import json
from pathlib import Path

import av


def decode(path):
    with av.open(str(path)) as container:
        return [
            (frame.width, frame.height, frame.key_frame,
             hashlib.sha256(frame.to_ndarray(format="yuv420p").tobytes()).hexdigest())
            for frame in container.decode(video=0)
        ]


def profiles(folder):
    """The offscreen_hardware_parity runs, `<adapter>-<backend>-<codec>-<size>-<fps>`. Other
    tests write their own JSON there too: the RFI recordings, which verify_rfi.py checks."""
    return {path.stem for path in folder.glob("*.json") if not path.stem.startswith("rfi-")}


def pair(names, candidates):
    """Each reference profile with its candidate. The adapter index leads a name and
    moves when Windows lists one more adapter, such as one more view of the same GPU
    after a virtual machine used it: then the profile of the same encoder, codec and
    mode stands in. Candidate profiles the reference lacks are new, not failures."""
    def rest(name):
        return name.split("-", 1)[1]

    pairs, missing = [], []
    for name in sorted(names):
        same = sorted(c for c in candidates if rest(c) == rest(name))
        match = name if name in candidates else (same[0] if same else None)
        if match is None:
            missing.append(name)
        else:
            pairs.append((name, match))
    known = {rest(name) for name in names}
    new = sorted(c for c in candidates if rest(c) not in known)
    return pairs, missing, new


def compare(reference, candidate):
    names = profiles(reference)
    if not names:
        raise ValueError("The reference run has no GPU profiles")
    pairs, missing, new = pair(names, profiles(candidate))
    results = [dict(profile=name, missing=True, passed=False) for name in missing]
    results += [dict(profile=name, new=True, passed=True) for name in new]
    for name, other in pairs:
        left = json.loads((reference / f"{name}.json").read_text(encoding="utf8"))
        right = json.loads((candidate / f"{other}.json").read_text(encoding="utf8"))
        suffix = "hevc" if "-Hevc-" in name else "h264"
        paths = [reference / f"{name}.{suffix}", candidate / f"{other}.{suffix}"]
        a, b = [decode(path) for path in paths]
        expected = left["idr"]
        pixels = sum(x == y for x, y in zip(a, b))
        equal_surfaces = sum(x == y for x, y in zip(left["surfaces"], right["surfaces"]))
        keys = [f[2] for f in a] == expected == [f[2] for f in b] == right["idr"]
        results.append(dict(profile=name, candidate=other, surfaces_equal=equal_surfaces, decoded_equal=pixels,
                            decoded_frames=[len(a), len(b)], key_frames_equal=keys,
                            bitstreams_equal=paths[0].read_bytes() == paths[1].read_bytes(),
                            passed=(equal_surfaces == len(left["surfaces"]) == len(right["surfaces"]) == 18
                                    and pixels == len(a) == len(b) == len(expected) == 36 and keys)))
    return results


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("reference", type=Path)
    parser.add_argument("candidate", type=Path)
    args = parser.parse_args()
    results = compare(args.reference, args.candidate)
    print(json.dumps(results, indent=2))
    raise SystemExit(0 if all(row["passed"] for row in results) else 1)
