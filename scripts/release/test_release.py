import hashlib
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile
import unittest

from zig_driver import target_arguments


class ZigDriverTests(unittest.TestCase):
    def test_driver_replaces_host_targets_and_preserves_paths(self):
        sdk = Path("External SDK/MacOSX14.5.sdk")
        arguments = target_arguments(sdk, ["--target=aarch64-apple-darwin", "-target", "aarch64-apple-darwin",
                                          "-c", "path with space/source.c"])
        self.assertEqual(arguments[:4], ["-target", "aarch64-macos.13.0", "-isysroot", str(sdk)])
        self.assertIn(str(sdk / "System/Library/Frameworks"), arguments)
        self.assertEqual(arguments[-2:], ["-c", "path with space/source.c"])
        self.assertEqual(arguments.count("-target"), 1)

    def test_driver_rejects_missing_target_argument(self):
        with self.assertRaises(ValueError):
            target_arguments(Path("sdk"), ["--target"])


class WindowsSigningTests(unittest.TestCase):
    def test_signs_verified_setup_as_data(self):
        powershell = shutil.which("pwsh")
        openssl = shutil.which("openssl")
        if not openssl and os.name == "nt":
            git_openssl = Path(os.environ["ProgramFiles"]) / "Git/usr/bin/openssl.exe"
            if git_openssl.is_file():
                openssl = str(git_openssl)
        if not powershell or not openssl:
            self.skipTest("PowerShell and OpenSSL are required")

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            key, public, trusted = (root / name for name in ("key.der", "public.der", "trusted.txt"))
            source, output = root / "input.exe", root / "output.exe"
            subprocess.run([openssl, "genpkey", "-algorithm", "Ed25519", "-outform", "DER",
                            "-out", key], check=True, capture_output=True)
            subprocess.run([openssl, "pkey", "-in", key, "-inform", "DER", "-pubout", "-outform",
                            "DER", "-out", public], check=True, capture_output=True)
            trusted.write_text(public.read_bytes()[-32:].hex(), encoding="ascii")
            environment = {**os.environ, "RUSTYSHINE_CI_SIGNING_KEY": key.read_bytes().hex()}
            key.unlink()

            image = b"MZ fixture"
            name = b"rustyshine.exe"
            payload = (b"RSPK0001" + struct.pack("<IH", 1, len(name)) + name
                       + struct.pack("<Q", len(image)) + hashlib.sha256(image).digest() + image)
            digest = hashlib.sha256(payload).digest()
            manifest = json.dumps({"version": "0.1.0+test", "serial": 7,
                                   "payload_sha256": digest.hex()}).encode("ascii")
            unsigned = (image + payload + manifest + bytes(64)
                        + struct.pack("<IQ", len(manifest), len(payload)) + digest + b"RSSETUP2")
            source.write_bytes(unsigned)
            command = [powershell, "-NoProfile", "-File", Path(__file__).with_name("sign-windows.ps1"),
                       "-InputSetup", source, "-OutputSetup", output, "-OpenSsl", openssl,
                       "-TrustedKeys", trusted]
            result = subprocess.run(command, env=environment, capture_output=True)
            self.assertEqual(result.returncode, 0, result.stderr.decode(errors="replace"))
            signed = output.read_bytes()
            self.assertEqual(signed[:-116] + bytes(64) + signed[-52:], unsigned)
            message, signature = root / "manifest.bin", root / "signature.bin"
            message.write_bytes(b"rustyshine-setup-manifest-v1\0" + manifest)
            signature.write_bytes(signed[-116:-52])
            subprocess.run([openssl, "pkeyutl", "-verify", "-rawin", "-pubin", "-inkey", public,
                            "-keyform", "DER", "-in", message, "-sigfile", signature],
                           check=True, capture_output=True)

            output.unlink()
            source.write_bytes(b"MZ other!!" + unsigned[len(image):])
            result = subprocess.run(command, env=environment, capture_output=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(b"wrapper does not match", result.stderr)
            self.assertFalse(output.exists())

            missing_serial = manifest.replace(b'"serial": 7', b'"serial": 0')
            source.write_bytes(image + payload + missing_serial + bytes(64) + unsigned[-52:])
            result = subprocess.run(command, env=environment, capture_output=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(b"positive integer build serial", result.stderr)
            self.assertFalse(output.exists())

            source.write_bytes(unsigned)
            trusted.write_text(bytes(32).hex(), encoding="ascii")
            result = subprocess.run(command, env=environment, capture_output=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(b"absent from release-keys.txt", result.stderr)
            self.assertFalse(output.exists())


if __name__ == "__main__":
    unittest.main()
