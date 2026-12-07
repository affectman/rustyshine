"""Reconstruct Rustyshine video packets with Moonlight's independent nanors decoder."""
import ctypes as ct
from functools import lru_cache
import hashlib
import os
from pathlib import Path
import random
import struct
import sys


Byte = ct.c_uint8
BytePtr = ct.POINTER(Byte)


@lru_cache(maxsize=1)
def decoder():
    names = {"win32": "nanors_reference.dll", "darwin": "libnanors_reference.dylib"}
    build = Path(__file__).resolve().parents[2] / "target" / "qa-nanors"
    path = Path(os.environ.get("RUSTYSHINE_TEST_NANORS", build / names.get(sys.platform, "libnanors_reference.so")))
    if not path.is_file():
        raise RuntimeError(f"Build scripts/fixtures/nanors in target/qa-nanors or set RUSTYSHINE_TEST_NANORS: {path}")
    lib = ct.CDLL(str(path.resolve()))
    lib.reed_solomon_new.argtypes = [ct.c_int, ct.c_int]
    lib.reed_solomon_new.restype = ct.c_void_p
    lib.reed_solomon_release.argtypes = [ct.c_void_p]
    lib.reed_solomon_release.restype = None
    lib.reed_solomon_decode.argtypes = [ct.c_void_p, ct.POINTER(BytePtr), BytePtr, ct.c_int, ct.c_int]
    lib.reed_solomon_decode.restype = ct.c_int
    return lib


def layout(packet):
    info, = struct.unpack_from("<I", packet, 28)
    data = info >> 22
    parity = (data * ((info >> 4) & 255) + 99) // 100
    return data, parity, (info >> 12) & 1023


def blocks(packets):
    first = packets[0]
    groups = [[] for _ in range(1 + (first[27] >> 6))]
    for packet in packets:
        assert packet[20:24] == first[20:24] and packet[27] >> 6 == len(groups) - 1
        groups[(packet[27] >> 4) & 3].append(packet)
    return groups


def recover_data(group):
    if not group:
        return None
    data, parity, _ = layout(group[0])
    shards = [None] * (data + parity)
    size = len(group[0])
    for packet in group:
        k, p, index = layout(packet)
        assert (k, p, len(packet)) == (data, parity, size) and shards[index] is None
        shards[index] = packet
    if len(group) < data:
        return None
    if all(shard is not None for shard in shards[:data]):
        return shards[:data]
    lib = decoder()
    buffers = [(Byte * size).from_buffer_copy(shard) if shard is not None else (Byte * size)() for shard in shards]
    pointers = (BytePtr * len(shards))(*(ct.cast(buf, BytePtr) for buf in buffers))
    missing = (Byte * len(shards))(*(shard is None for shard in shards))
    codec = lib.reed_solomon_new(data, parity)
    assert codec, "nanors rejected the on-wire FEC layout"
    try:
        assert lib.reed_solomon_decode(codec, pointers, missing, len(shards), size) == 0
    finally:
        lib.reed_solomon_release(codec)
    return [bytes(buf) for buf in buffers[:data]]


def access_unit(packets, reference_blocks=None):
    if not packets:
        return None
    fragments = []
    for index, group in enumerate(blocks(packets)):
        data = recover_data(group)
        if data is None:
            return None
        if reference_blocks is not None:
            # RTP/frame fields are rewritten in the parity header. The protected
            # stream-packet index and flags must survive the reconstruction.
            for packet, original in zip(data, reference_blocks[index]):
                assert packet[16:20] == original[16:20] and packet[24:27] == original[24:27]
        fragments.extend(packet[32:] for packet in data)
    prefix = fragments[0]
    tail, = struct.unpack_from("<H", prefix, 4)
    assert 0 < tail <= len(prefix) and prefix[3] in (1, 2)
    fragments[-1] = fragments[-1][:tail]
    frame_id, = struct.unpack_from("<I", packets[0], 20)
    return frame_id, prefix[3] == 2, b"".join(fragments)[8:]


def check_vectors(directory):
    # Digests of the original inputs from the independent 20-case interop run.
    cases = [
        ("single", 1, 17, 4, "01b4ec733b6a0f36e65995fdf488fca453a07d78dde0bae3e83bc565243dce06"),
        ("dual", 2, 219, 44, "686f41b6c6394a9c19fa91f51c9bb388d3ce3fae4d1c1cc059912ee76c6aee9f"),
        ("triple", 3, 493, 99, "219ec68c5df366f6cc702fe604f98a3091099d506354da5a336fb917c0a9530e"),
        ("four", 4, 809, 164, "b7606b69cca714cf2219829db941c08782a2b7c28572bd7b4e02b50d0a10f5d0"),
        ("capped", 4, 813, 204, "8cd83f7901237b0f1ea903412c875978dcd6d1f0a36211a3e851eb65793bb588"),
    ]
    rng = random.Random(2223)
    for frame_id, (name, count, total_data, total_parity, digest) in enumerate(cases, 1):
        wire = []
        with (directory / (name + ".bin")).open("rb") as source:
            while head := source.read(4):
                size, = struct.unpack("<I", head)
                packet = source.read(size)
                assert len(packet) == size
                wire.append(packet)
        groups = blocks(wire)
        assert len(groups) == count
        sizes = [layout(group[0])[:2] for group in groups]
        assert (sum(k for k, p in sizes), sum(p for k, p in sizes)) == (total_data, total_parity)
        for scenario in ("first", "last", "mixed", "max-random"):
            received = []
            for group, (data, parity) in zip(groups, sizes):
                if scenario == "first":
                    drop = {0}
                elif scenario == "last":
                    drop = {data - 1}
                elif scenario == "mixed":
                    drop = {0, data // 2, data - 1} | set(range(data, data + parity - 3))
                else:
                    drop = set(rng.sample(range(data + parity), parity))
                received.extend(packet for packet in group if layout(packet)[2] not in drop)
            actual_id, key, payload = access_unit(received[::-1], groups)
            assert actual_id == frame_id and key and hashlib.sha256(payload).hexdigest() == digest, (name, scenario)
        print(f"{name}: {count} blocks, {total_data}+{total_parity} packets, four loss patterns passed", flush=True)


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("FEC verification requires Python assertions")
    check_vectors(Path(sys.argv[1]))
