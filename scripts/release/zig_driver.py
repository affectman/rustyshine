"""Invoke Zig's Darwin compiler with the externally supplied Apple SDK."""
import os
from pathlib import Path
import subprocess
import sys


def target_arguments(sdk, arguments):
    frameworks = str(sdk / "System/Library/Frameworks")
    result = ["-target", "aarch64-macos.13.0", "-isysroot", str(sdk),
              "-iframework", frameworks, "-isystem", str(sdk / "usr/include"),
              "-F" + frameworks, "-L" + str(sdk / "usr/lib")]
    incoming = iter(arguments)
    for argument in incoming:
        if argument in ("--target", "-target"):
            if next(incoming, None) is None:
                raise ValueError(f"Missing compiler argument after {argument}")
        elif not argument.startswith(("--target=", "-target=")):
            result.append(argument)
    return result


if __name__ == "__main__":
    compiler, *arguments = sys.argv[1:]
    sdk = Path(os.environ["SDKROOT"])
    command = [os.environ["RUSTYSHINE_RELEASE_ZIG"], compiler, *target_arguments(sdk, arguments)]
    sys.exit(subprocess.call(command))
