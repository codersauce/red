"""Reserve the foreground once per scripted test session, before any window opens."""

import subprocess
import time
from pathlib import Path


def countdown(binary: Path, windows: int):
    if b"LAB_FOREGROUND" not in binary.read_bytes():
        raise RuntimeError(
            "Rebuild the native probe before starting a foreground test."
        )
    print(
        f"Revide will use keyboard focus for {windows} test window(s). Ctrl-C cancels.",
        flush=True,
    )
    subprocess.run(["/usr/bin/afplay", "/System/Library/Sounds/Tink.aiff"], check=True)
    for remaining in range(5, 0, -1):
        print(f"Opening in {remaining}…", flush=True)
        time.sleep(1)
