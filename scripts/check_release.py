#!/usr/bin/env python3
"""Check a release build before it is published.

    check_release.py program PROGRAM    the program's size and the glibc it needs
    check_release.py package DIRECTORY  the same, and the third-party notices beside it
    check_release.py glibc PROGRAM      only the glibc it needs, for Revide
"""

import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]

# MAX_BINARY_BYTES in src/update.rs. Raising it there does not help the versions people
# have installed: their updaters refuse a larger program.
MAX_PROGRAM_BYTES = 128 * 1024 * 1024

# The DEB and RPM packages in packaging/linux require this version, and Rocky Linux 9 has it.
# Revide for Linux supports the same systems.
OLDEST_GLIBC = (2, 34)

# The terminal engine that the notices below were copied for. After an update of
# ghostty-vt, compare them with the sources that its GHOSTTY.lock names: `url` holds
# Ghostty and simdutf, `deps` holds the rest.
ENGINE = "0.9.0+ghostty-vt.1.0.1"
ENGINE_NOTICES = [
    "ghostty-MIT.txt",  # libghostty-vt 1.0.1
    "highway-BSD-3-Clause.txt",  # 1.2.0
    "simdutf-MIT.txt",  # 9.0.0
    "uucode.txt",  # 0.2.0, with the two licenses its own repository keeps apart
    "wuffs.txt",  # 0.4.0-alpha.10
    "zig-MIT.txt",  # 0.17.1, the standard library and compiler_rt
]
NOTICES = [
    "fff-MIT.txt",
    "helix-MPL-2.0.txt",
    "leaf-MIT.txt",
    "lua-MIT.txt",
    "mlua-MIT.txt",
    "neovim.txt",
    "tree-sitter-blood-MIT.txt",
    *ENGINE_NOTICES,
]


def locked_engine(lock: str) -> str:
    """The version of ghostty-vt-sys in the text of a Cargo.lock."""
    lines = iter(lock.splitlines())
    for line in lines:
        if line == 'name = "ghostty-vt-sys"':
            return next(lines).split('"')[1]
    raise ValueError("Cargo.lock has no ghostty-vt-sys")


def glibc_errors(listing: str) -> list[str]:
    """What in the output of `readelf -W --dyn-syms --version-info` needs a newer glibc."""
    oldest = ".".join(map(str, OLDEST_GLIBC))
    versions = re.findall(r"Name: (GLIBC_\S+) +Flags: (\w+)", listing)
    if not versions:
        return ["readelf lists no glibc versions, so nobody knows which one Red needs"]
    errors = []
    for version, flags in versions:
        number = re.fullmatch(r"GLIBC_(\d+(?:\.\d+)+)", version)
        if number and tuple(map(int, number[1].split("."))) <= (*OLDEST_GLIBC, 0):
            continue
        # The program starts without a weak version. Rust's standard library then does
        # without the function.
        if flags == "WEAK":
            continue
        symbols = re.findall(rf" UND (\S+?)@+{re.escape(version)}(?!\S)", listing)
        errors.append(
            f"{', '.join(sorted(set(symbols))) or 'The program'} needs {version}, but "
            f"releases support glibc {oldest}. It would not start there. See src/glibc.rs."
        )
    return errors


def linked_glibc_errors(program: Path) -> list[str]:
    with program.open("rb") as file:
        if file.read(4) != b"\x7fELF":
            return []
    command = ["readelf", "-W", "--dyn-syms", "--version-info", str(program)]
    listing = subprocess.run(command, check=True, capture_output=True, text=True).stdout
    return glibc_errors(listing)


def program_errors(program: Path) -> list[str]:
    size = program.stat().st_size
    print(f"{program}: {size / 2**20:.1f} of {MAX_PROGRAM_BYTES / 2**20:.0f} MiB")
    errors = linked_glibc_errors(program)
    if size <= MAX_PROGRAM_BYTES:
        return errors
    return errors + [
        f"{program} has {size} bytes, and the updaters people have installed accept at "
        f"most {MAX_PROGRAM_BYTES}. They could not update to this release. Make the "
        "program smaller."
    ]


def notice_errors(package: Path, licenses: Path = ROOT / "licenses") -> list[str]:
    errors = []
    for name in sorted({*NOTICES, *(path.name for path in licenses.glob("*.txt"))}):
        original, packaged = licenses / name, package / name
        if not original.is_file() or not original.read_bytes().strip():
            errors.append(f"licenses/{name} is missing or empty")
        elif not packaged.is_file():
            errors.append(f"{name} is missing from the package")
        elif packaged.read_bytes() != original.read_bytes():
            errors.append(f"{name} in the package differs from licenses/{name}")
    return errors


def engine_errors(lock: str) -> list[str]:
    version = locked_engine(lock)
    if version == ENGINE:
        return []
    return [
        f"ghostty-vt-sys is {version}, but its notices in licenses/ are for {ENGINE}. "
        "Compare them and update ENGINE in scripts/check_release.py."
    ]


def main() -> int:
    if len(sys.argv) != 3 or sys.argv[1] not in ("program", "package", "glibc"):
        print(__doc__, file=sys.stderr)
        return 2
    path = Path(sys.argv[2])
    if sys.argv[1] == "program":
        errors = program_errors(path)
    elif sys.argv[1] == "glibc":
        errors = linked_glibc_errors(path)
    else:
        program = path / ("red.exe" if (path / "red.exe").is_file() else "red")
        lock = (ROOT / "Cargo.lock").read_text(encoding="utf-8")
        errors = program_errors(program) + notice_errors(path) + engine_errors(lock)
    for error in errors:
        print(f"::error::{error}")
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
