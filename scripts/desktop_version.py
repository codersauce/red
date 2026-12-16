"""Keep the Red and Revide packages in lockstep during release preparation."""
import argparse
import re
import tomllib
from pathlib import Path

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--set", dest="version")
args = parser.parse_args()
root = Path("Cargo.toml")
version = args.version or tomllib.loads(root.read_text())["package"]["version"]
if not re.fullmatch(r"\d+\.\d+\.\d+", version):
    raise SystemExit("Desktop releases require a stable numeric version")

for path, names in [(root, ["red"]), (Path("crates/revide/Cargo.toml"), ["revide"]),
                    (Path("Cargo.lock"), ["red", "revide"])]:
    contents = path.read_text()
    for name in names:
        pattern = rf'(?m)^(name = "{name}"\nversion = ")[^"]+"$'
        contents, count = re.subn(pattern, rf'\g<1>{version}"', contents)
        if count != 1:
            raise SystemExit(f"Expected a single {name} package in {path}")
    if args.version:
        path.write_text(contents)
    elif path.read_text() != contents:
        raise SystemExit(f"{path} is out of sync with Red {version}")
print(version)
