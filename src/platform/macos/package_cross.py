"""Check a cross-built ad-hoc arm64 bundle and preserve Unix file modes in its ZIP."""

import hashlib
import pathlib
import plistlib
import struct
import sys
import zipfile


def require(value, message):
    if not value:
        raise ValueError(message)


def check_bundle(app):
    contents = app / "Contents"
    raw = (contents / "MacOS/rustyshine").read_bytes()
    magic, cpu, _, kind, commands = struct.unpack_from("<5I", raw)
    require((magic, cpu, kind) == (0xFEEDFACF, 0x0100000C, 2), "Expected an arm64 Mach-O executable")
    pos = 32
    for _ in range(commands):
        cmd, size = struct.unpack_from("<II", raw, pos)
        if cmd == 0x1D:  # LC_CODE_SIGNATURE
            start, length = struct.unpack_from("<II", raw, pos + 8)
            signature = raw[start:start + length]
            break
        pos += size
    else:
        raise ValueError("Missing code signature")

    magic, _, count = struct.unpack_from(">III", signature)
    require(magic == 0xFADE0CC0, "Invalid embedded signature")
    blobs = {}
    for i in range(count):
        slot, offset = struct.unpack_from(">II", signature, 12 + 8 * i)
        length = struct.unpack_from(">I", signature, offset + 4)[0]
        blobs[slot] = signature[offset:offset + length]
    cd = blobs[0]  # CodeDirectory
    magic, _, _, flags, hashes, identifier, special, slots, limit = struct.unpack_from(">9I", cd)
    digest_size, algorithm, _, page_shift = struct.unpack_from(">4B", cd, 36)
    require(magic == 0xFADE0C02 and flags & 2 and algorithm == 2 and digest_size == 32,
            "Expected an ad-hoc SHA-256 CodeDirectory")
    require(limit == start and special >= 3, "CodeDirectory does not cover executable and bundle")
    info = (contents / "Info.plist").read_bytes()
    resources = (contents / "_CodeSignature/CodeResources").read_bytes()
    require(cd[identifier:].split(b"\0", 1)[0].decode() == plistlib.loads(info)["CFBundleIdentifier"],
            "Bundle identifier mismatch")
    page = 1 << page_shift
    require(slots == (limit + page - 1) // page, "Invalid executable page count")

    def check_hash(slot, data):
        offset = hashes + slot * digest_size
        require(hashlib.sha256(data).digest() == cd[offset:offset + digest_size],
                f"CodeDirectory hash mismatch in slot {slot}")

    for slot in range(slots):
        check_hash(slot, raw[slot * page:min((slot + 1) * page, limit)])
    check_hash(-1, info)
    check_hash(-2, blobs[2])  # Requirements
    check_hash(-3, resources)
    seals = plistlib.loads(resources)["files2"]
    files = {path.relative_to(contents).as_posix(): path
             for path in (contents / "Resources").rglob("*") if path.is_file()}
    require(set(files) == set(seals), "Unexpected or missing bundled resource")
    for name, path in files.items():
        require(hashlib.sha256(path.read_bytes()).digest() == seals[name]["hash2"],
                f"Resource hash mismatch: {name}")
    print(f"Verified {slots} executable pages and {len(files)} bundle resources")


def write_archive(app, target):
    with zipfile.ZipFile(target, "w", zipfile.ZIP_DEFLATED) as archive:
        for path in sorted(app.rglob("*")):
            if path.is_file():
                entry = zipfile.ZipInfo.from_file(path, path.relative_to(app.parent).as_posix())
                entry.create_system = 3
                mode = 0o100755 if path.relative_to(app).as_posix() == "Contents/MacOS/rustyshine" else 0o100644
                entry.external_attr = mode << 16
                archive.writestr(entry, path.read_bytes(), compress_type=zipfile.ZIP_DEFLATED)


if __name__ == "__main__":
    bundle = pathlib.Path(sys.argv[1])
    check_bundle(bundle)
    write_archive(bundle, sys.argv[2])
