"""Moving scene and independent FFmpeg decoders for the Rust UDP recovery test."""
import socket
import struct
import sys
import time
from fractions import Fraction

import av
import numpy as np
from cryptography.hazmat.primitives.ciphers.aead import AESGCM

from fec_interop import access_unit, layout


WIDTH, HEIGHT = 320, 180
FRAMES = 48
OUTAGE = range(14, 17)
REPAIRABLE = 4
OVER_BUDGET = 30


def picture(index, fps):
    y, x = np.indices((HEIGHT, WIDTH))
    pan = x + index * 5
    image = np.empty((HEIGHT, WIDTH, 3), dtype=np.uint8)
    image[:, :, 0] = (pan ^ y) % 256
    image[:, :, 1] = (pan // 11 % 2) * 130 + (y // 9 % 2) * 70
    image[:, :, 2] = (pan + 3 * y) % 256
    left = (index * 7) % (WIDTH - 24)
    image[70:102, left:left + 24] = (32, 240, 96)
    # A visible counter survives lossy encoding and identifies repeats and wrong frames.
    for bit in range(8):
        image[:16, bit * 16:(bit + 1) * 16] = 240 if index & (1 << bit) else 16
    frame = av.VideoFrame.from_ndarray(image, format="rgb24").reformat(format="yuv420p")
    frame.pts = index
    frame.time_base = Fraction(1, fps)
    return frame


def encoder_for(codec, fps):
    encoder = av.CodecContext.create({"h264": "libx264", "hevc": "libx265"}[codec], "w")
    encoder.width, encoder.height, encoder.pix_fmt = WIDTH, HEIGHT, "yuv420p"
    encoder.time_base, encoder.framerate = Fraction(1, fps), Fraction(fps, 1)
    encoder.thread_count = 1
    # No periodic keyframe can mask an ignored recovery request within these 48 frames.
    params = "keyint=240:min-keyint=240:scenecut=0:open-gop=0:repeat-headers=1:bframes=0"
    encoder.options = {
        "preset": "ultrafast", "tune": "zerolatency", "forced-idr": "1",
        **({"x264-params": params} if codec == "h264" else
           {"x265-params": params + ":pools=none:frame-threads=1:log-level=error"}),
    }
    encoder.open()
    return encoder


def decoder_for(codec):
    decoder = av.CodecContext.create(codec, "r")
    decoder.thread_count = 1
    return decoder


def decoded_picture(decoder, payload):
    frame, = decoder.decode(av.Packet(payload))
    return frame.to_ndarray(format="rgb24")


def open_datagram(wire, cipher):
    if cipher is None:
        return wire
    # GameStream places the GCM tag before the ciphertext.
    packet = cipher.decrypt(wire[:12], wire[32:] + wire[16:32], None)
    assert wire[12:16] == packet[20:24]
    return packet


def read_datagrams(sock, cipher):
    wire, clean = [], []
    expected = {}
    while True:
        datagram = sock.recv(2048)
        packet = open_datagram(datagram, cipher)
        wire.append(datagram)
        clean.append(packet)
        data, parity, _ = layout(packet)
        expected[(packet[27] >> 4) & 3] = data + parity
        if len(expected) == 1 + (packet[27] >> 6) and len(wire) == sum(expected.values()):
            return wire, clean


def partial_loss(wire, clean, over_budget):
    assert clean[0][27] >> 6 >= 1, "expected a multi-block access unit"
    remaining = []
    for datagram, reference in zip(wire, clean):
        # The control branch identifies the intended wire packets to drop. The
        # impaired receiver only sees and authenticates the surviving datagrams.
        number = (reference[27] >> 4) & 3
        data, parity, index = layout(reference)
        lost = range(parity + 1) if over_budget and number == 0 else {0, data - 1, data}
        if index not in lost:
            remaining.append(datagram)
    return remaining


def tell_host(event):
    sys.stdout.buffer.write(event)
    sys.stdout.buffer.flush()


def wait_for_idr():
    assert sys.stdin.buffer.read(1) == b"I", "encoder received no IDR request"


def run(codec, port, mode, ping):
    fps = {"h264": 60, "hevc": 120}[codec]
    cipher = AESGCM(bytes([0x64]) * 16) if mode == "encrypted" else None
    encoder = encoder_for(codec, fps)
    reference, clean, impaired = (decoder_for(codec) for _ in range(3))
    received = []
    last_id = 0
    discarded = 0
    recovered = []
    outage_start = input_ms = decoded_ms = None
    force_key = True
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as video:
        video.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 4 * 1024 * 1024)
        video.bind(("127.0.0.1", 0))
        video.connect(("127.0.0.1", port))
        video.settimeout(5)
        # Sunshine ping: the X-SS-Ping-Payload from SETUP and a sequence number.
        video.send(ping.encode("ascii") + struct.pack(">I", 1))
        tell_host(b"S")
        wait_for_idr()
        start = time.monotonic()
        for index in range(FRAMES):
            time.sleep(max(0, start + index / fps - time.monotonic()))
            frame = picture(index, fps)
            if force_key:
                frame.pict_type = av.video.frame.PictureType.I
            packet, = encoder.encode(frame)
            assert packet.is_keyframe == force_key, f"unexpected keyframe state at {index}"
            force_key = False
            payload = bytes(packet)
            if index in (REPAIRABLE, OVER_BUDGET):
                # Annex B filler-data NAL guarantees a multi-block access unit
                # without changing the decoded picture or depending on encoder size.
                header = b"\x0c" if codec == "h264" else b"\x4c\x01"
                payload += b"\x00\x00\x00\x01" + header + b"\xff" * 28_000 + b"\x80"
            expected = decoded_picture(reference, payload)
            marker = sum(1 << bit for bit in range(8) if expected[8, 16 * bit + 8, 0] > 128)
            assert marker == index, f"wrong source counter at frame {index}: {marker}"
            tell_host((b"K" if packet.is_keyframe else b"P") + struct.pack("<I", len(payload)) + payload)

            wire, clean_packets = read_datagrams(video, cipher)
            frame_id, key, data = access_unit(clean_packets)
            assert (frame_id, key) == (index + 1, packet.is_keyframe)
            assert data == payload, f"clean access unit {index}"
            assert np.array_equal(decoded_picture(clean, data), expected), f"clean frame {index}"
            if index in OUTAGE:
                if index == OUTAGE.start:
                    outage_start = time.monotonic()
                discarded += len(wire)  # Both data and repair datagrams miss the impaired receiver.
                continue
            if index == OUTAGE.stop:
                tell_host(b"T")
                assert sys.stdin.buffer.read(1) == b"T", "host did not receive test input"
                input_ms = (time.monotonic() - outage_start) * 1000
            if index in (REPAIRABLE, OVER_BUDGET):
                remaining = partial_loss(wire, clean_packets, index == OVER_BUDGET)
                discarded += len(wire) - len(remaining)
                wire = remaining
            restored = access_unit([open_datagram(datagram, cipher) for datagram in reversed(wire)])
            if index == OVER_BUDGET:
                assert restored is None, "incomplete frame reached the decoder"
                continue
            frame_id, key, data = restored
            assert data == payload, f"reconstructed access unit {index}"
            gap = frame_id != last_id + 1
            last_id = frame_id
            if gap:
                assert not key, "a periodic keyframe masked the loss"
                impaired = decoder_for(codec)
                tell_host(b"R")
                wait_for_idr()
                force_key = True
                continue
            if key and index:
                recovered.append(index)
            assert np.array_equal(decoded_picture(impaired, data), expected), f"damaged frame {index}"
            if index == OUTAGE.stop + 1:
                decoded_ms = (time.monotonic() - outage_start) * 1000
            received.append(index)
        # Keep the UDP receiver alive until the host has processed the final frame and control ACK.
        tell_host(b"E")
        assert sys.stdin.buffer.read(1) == b"E", "host did not finish the stream"
    assert recovered == [OUTAGE.stop + 1, OVER_BUDGET + 2] and discarded > 0
    skipped = {*OUTAGE, OUTAGE.stop, OVER_BUDGET, OVER_BUDGET + 1}
    assert received == [index for index in range(FRAMES) if index not in skipped]
    assert not encoder.encode(None)
    print(f"{codec} {mode} {WIDTH}x{HEIGHT}@{fps}: clean {FRAMES}/{FRAMES}, "
          f"dropped {discarded} datagrams, multi-block picture repaired at {REPAIRABLE}, "
          f"IDR recovery at {recovered}, {len(received)} matching pictures, "
          f"from first dropped frame to verified decode {decoded_ms:.1f} ms, "
          f"to host-confirmed test key cycle {input_ms:.1f} ms",
          file=sys.stderr, flush=True)


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("video verification requires Python assertions")
    run(sys.argv[1], int(sys.argv[2]), sys.argv[3], sys.argv[4])
