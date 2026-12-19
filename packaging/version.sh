#!/bin/sh
# Prints Wheelguard's version, and stops with an error unless every place that says it agrees:
# wheelguard/__init__.py (the one the release follows), the service's rust/Cargo.toml, the panel
# extension's metadata.json, the RPM spec and the newest <release> in the AppStream file.
# The tag (v<version>) and the packages follow it.
#   packaging/version.sh     (from anywhere; finds the repository by itself)
set -eu
root="$(cd "$(dirname "$0")/.." && pwd)"
python3 -I - "$root" <<'PY'
import json, re, sys
from pathlib import Path

root = Path(sys.argv[1])


def grab(path, pattern):
    m = re.search(pattern, (root / path).read_text(), re.M)
    if not m:
        sys.exit(f"no version in {path}")
    return m.group(1)


found = {
    "wheelguard/__init__.py": grab("wheelguard/__init__.py", r'^__version__ = "([0-9.]+)"'),
    "rust/Cargo.toml": grab("rust/Cargo.toml", r'^version = "([0-9.]+)"'),
    "gnome-extension/metadata.json": str(json.loads((root / "build-aux/gnome-extension/metadata.json").read_text())["version-name"]),
    "packaging/wheelguard.spec": grab("packaging/wheelguard.spec", r"^Version:\s+([0-9.]+)\s*$"),
    "metainfo.xml": grab("build-aux/io.github.djshiye.Wheelguard.metainfo.xml", r'<release version="([0-9.]+)"'),
}
want = found["wheelguard/__init__.py"]
if not re.fullmatch(r"[0-9]+(\.[0-9]+)*", want) or any(v != want for v in found.values()):
    sys.exit("the version differs between files: " + ", ".join(f"{k} {v}" for k, v in found.items()))
print(want)
PY
