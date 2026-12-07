"""Signal the color conversion already performed upstream of OpenH264.

GStreamer's OpenH264 encoder in Ubuntu 24.04 drops the raw caps' colorimetry.
H.264 7.3.2.1.1 and Annex E place it in the SPS VUI. Only the SPS NAL changes.
"""
import re
from functools import lru_cache


START = re.compile(b"\x00\x00\x00?\x01")


class Bits:
    def __init__(self, payload):
        self.data = "".join(f"{byte:08b}" for byte in payload).rstrip("0")
        self.offset = 0

    def read(self, count):
        field = self.data[self.offset:self.offset + count]
        if len(field) != count:
            raise ValueError("Truncated H.264 SPS")
        self.offset += count
        return int(field, 2)

    def ue(self):
        end = self.data.find("1", self.offset)
        if end < 0 or end - self.offset > 31:
            raise ValueError("Invalid H.264 Exp-Golomb field")
        zeros = end - self.offset
        self.offset = end + 1
        return (1 << zeros) - 1 + (self.read(zeros) if zeros else 0)

    def se(self):
        code = self.ue()
        return (code + 1) // 2 if code & 1 else -(code // 2)

    def skip_scaling_list(self, size):
        last = predicted = 8
        for _ in range(size):
            if predicted:
                predicted = (last + self.se()) % 256
            if predicted:
                last = predicted

    def skip_sequence_parameters(self):
        profile = self.read(8)
        self.read(16)  # constraints and level
        self.ue()  # seq_parameter_set_id
        if profile in (100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135):
            chroma = self.ue()
            if chroma == 3:
                self.read(1)
            self.ue()
            self.ue()
            self.read(1)
            if self.read(1):
                for i in range(12 if chroma == 3 else 8):
                    if self.read(1):
                        self.skip_scaling_list(16 if i < 6 else 64)
        self.ue()  # log2_max_frame_num_minus4
        order = self.ue()
        if order == 0:
            self.ue()
        elif order == 1:
            self.read(1)
            self.se()
            self.se()
            for _ in range(self.ue()):
                self.se()
        self.ue()  # max_num_ref_frames
        self.read(1)
        self.ue()  # geometry in macroblocks
        self.ue()
        if not self.read(1):
            self.read(1)  # mb_adaptive_frame_field_flag
        self.read(1)  # direct_8x8_inference_flag
        if self.read(1):
            for _ in range(4):
                self.ue()


@lru_cache(maxsize=32)
def sdr_sps(ebsp, full_range, color_space):
    bits = Bits(ebsp.replace(b"\x00\x00\x03", b"\x00\x00"))
    bits.skip_sequence_parameters()
    start = bits.offset
    # video_signal_type_present, unspecified video_format, range,
    # colour_description_present, then primaries, transfer and matrix.
    # H.273 code 6 denotes SMPTE 170M/BT.601, code 1 BT.709.
    code = {"bt601": 6, "bt709": 1}[color_space]
    signal = "1101" + str(int(full_range)) + "1" + f"{code:08b}" * 3
    if bits.read(1):  # Preserve the rest of the existing VUI, including HRD/timing.
        if bits.read(1) and bits.read(8) == 255:
            bits.read(32)
        if bits.read(1):
            bits.read(1)
        start = bits.offset
        if bits.read(1):
            bits.read(4)
            if bits.read(1):
                bits.read(24)
        replacement = signal
    else:
        replacement = "100" + signal + "000000"
    output = bits.data[:start] + replacement + bits.data[bits.offset:]
    output += "0" * (-len(output) % 8)
    rbsp = int(output, 2).to_bytes(len(output) // 8, "big")
    escaped = bytearray()
    zeros = 0
    for byte in rbsp:
        if zeros == 2 and byte <= 3:
            escaped.append(3)
            zeros = 0
        escaped.append(byte)
        zeros = zeros + 1 if byte == 0 else 0
    return bytes(escaped)


def colorized_parts(access_unit, full_range, color_space):
    """Borrow slice data. The VCL NAL and all other encoded payloads are untouched."""
    view = memoryview(access_unit)
    current = START.search(access_unit)
    consumed = 0
    while current and current.end() < len(view):
        nal_type = view[current.end()] & 31
        if 1 <= nal_type <= 5:
            break
        following = START.search(access_unit, current.end() + 1)
        end = following.start() if following else len(view)
        if nal_type == 7:
            body = current.end() + 1
            yield view[consumed:body]
            yield sdr_sps(bytes(view[body:end]), full_range, color_space)
            consumed = end
        current = following
    yield view[consumed:]
