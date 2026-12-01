"""Check the host API against the latest published stable release."""

import argparse
import json
import re
import subprocess
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
SCHEMA = "src/plugin/host_api.json"
MANIFEST = "docs/plugin_api_changes.json"


def version(text: str) -> tuple[int, ...]:
    if re.fullmatch(r"\d+\.\d+\.\d+", text) is None:
        raise ValueError(f"invalid API version {text!r}")
    return tuple(map(int, text.split(".")))


def introductions(schema: dict) -> dict[tuple[str, str], str]:
    result = {}
    for call in schema["calls"]:
        key = call["kind"], call["name"]
        if key in result:
            raise ValueError(f"duplicate host call {key}")
        result[key] = call["introduced"]
    return result


def check(released: dict, schema: dict, manifest: dict) -> None:
    shipped = version(released["version"])
    current = schema["version"]
    if version(current) < shipped or current != manifest["api_version"]:
        raise ValueError("align host schema and change manifest versions with the release")
    pending = [item for item in manifest["changes"] if version(item["version"]) > shipped]
    expected = [current] if version(current) > shipped else []
    if [item["version"] for item in pending] != expected:
        raise ValueError(f"fold unshipped changes into one manifest entry for {current}")

    old, new = introductions(released), introductions(schema)
    for key, introduced in old.items():
        if new.get(key) != introduced:
            raise ValueError(f"preserve released call {key} introduced in {introduced}")
    for key in new.keys() - old.keys():
        if not pending or new[key] != current or key[1] not in pending[0]["symbols"]:
            raise ValueError(f"record new call {key} in the pending API and its change entry")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--released-tag", help="published stable release tag for offline checks")
    tag = parser.parse_args().released_tag
    if tag is None:
        tag = subprocess.check_output(
            ["gh", "api", "repos/{owner}/{repo}/releases/latest", "--jq", ".tag_name"],
            cwd=ROOT,
            text=True,
        ).strip()
    if re.fullmatch(r"v\d+\.\d+\.\d+", tag) is None:
        raise ValueError(f"expected a stable release tag, got {tag!r}")
    shipped = json.loads(subprocess.check_output(["git", "show", f"refs/tags/{tag}:{SCHEMA}"], cwd=ROOT))
    schema = json.loads((ROOT / SCHEMA).read_text())
    manifest = json.loads((ROOT / MANIFEST).read_text())
    check(shipped, schema, manifest)
    print(f"checked host API {schema['version']} against {tag} ({shipped['version']})")


if __name__ == "__main__":
    main()
