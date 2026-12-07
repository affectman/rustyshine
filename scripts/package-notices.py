"""Copy the dependency notices for one release target into its package."""
import json
import shutil
import subprocess
import sys
from pathlib import Path


def collect(target, destination):
    packages = json.loads(subprocess.check_output([
        "cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", target
    ]))["packages"]
    for package in packages:
        if not package["source"]:
            continue
        root = Path(package["manifest_path"]).parent
        folder = destination / f"{package['name']}-{package['version']}"
        for path in sorted(root.iterdir()):
            if path.is_file() and path.name.upper().startswith(("LICENSE", "COPYING", "NOTICE", "COPYRIGHT")):
                folder.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(path, folder / path.name)
        if package["name"] == "opusic-sys":
            notice = next(iter(sorted(root.rglob("COPYING"))), None)
            if notice is None:
                raise FileNotFoundError(f"libopus COPYING not found in {root}")
            destination.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(notice, destination / "libopus-COPYING.txt")


if __name__ == "__main__":
    collect(sys.argv[1], Path(sys.argv[2]))
