"""Validate both package classes per platform and recheck checksums after upload."""
import hashlib
from pathlib import Path
import re
from shutil import copyfile
import sys

PACKAGES = {
    "windows-x64": ("nsis/*.exe", "msi/*.msi"),
    "macos-aarch64": ("dmg/*.dmg", "dmg/*-portable.zip"),
}


def packages(platform, root, flat=False):
    for pattern in PACKAGES[platform]:
        found = sorted(root.glob(Path(pattern).name if flat else pattern))
        if not found:
            raise ValueError(f"Missing {platform} {pattern}")
        for path in found:
            if path.is_symlink() or not path.is_file() or not path.stat().st_size:
                raise ValueError(f"Invalid or empty package: {path}")
            if any(c in path.name for c in "\\\n\r"):
                raise ValueError(f"Unsafe checksum filename: {path.name!r}")
            yield path


def manifest(files):
    lines = []
    for path in sorted(files, key=lambda f: f.name):
        with path.open("rb") as stream:
            checksum = hashlib.file_digest(stream, "sha256").hexdigest()
        lines.append(f"{checksum}  {path.name}\n")
    return "".join(lines).encode("utf-8")


def stage(mode, root, out, tag=None):
    out.mkdir(parents=True, exist_ok=False)
    if mode == "publish":
        if not tag or not re.fullmatch(r"v[0-9A-Za-z._+-]+", tag):
            raise ValueError("Invalid release tag")
        files = []
        for platform in PACKAGES:
            artifact = root / f"translation-tool-{platform}"
            bundle = list(packages(platform, artifact, flat=True))
            if manifest(bundle) != (artifact / "SHA256SUMS.txt").read_bytes():
                raise ValueError(f"Checksum mismatch: {platform}")
            files.extend(bundle)
        sums = f"SHA256SUMS-{tag}.txt"
    else:
        files = list(packages(mode, root))
        sums = "SHA256SUMS.txt"
    for path in files:
        if (out / path.name).exists():
            raise ValueError(f"Duplicate package: {path.name}")
        copyfile(path, out / path.name)
    (out / sums).write_bytes(manifest(out.iterdir()))


if __name__ == "__main__":
    stage(sys.argv[1], Path(sys.argv[2]), Path(sys.argv[3]), *sys.argv[4:])
