"""Offline regressions for the transfer worker embedded by both editors."""

import io
import os
from pathlib import Path
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "src/language_tools"))
import tool_installer as installer


class ArchiveTests(unittest.TestCase):
    def setUp(self):
        sandbox = tempfile.TemporaryDirectory()
        self.addCleanup(sandbox.cleanup)
        self.root = Path(sandbox.name).resolve()
        self.pack = self.root / "payload.tar.gz"
        self.stage = self.root / "stage"
        self.stage.mkdir()

    def bundle(self, entries):
        with tarfile.open(self.pack, "w:gz") as output:
            for name, content in entries:
                info = tarfile.TarInfo(name)
                if content is None:
                    info.type = tarfile.SYMTYPE
                    info.linkname = "../../outside"
                    output.addfile(info)
                else:
                    info.size = len(content)
                    output.addfile(info, io.BytesIO(content))

    def test_macos_metadata_is_not_k1_source(self):
        self.bundle(
            [("modules/._core.k1", b"\xff"), ("modules/core.k1", b"fn main() {}")]
        )
        installer.unpack(self.pack, self.stage)
        self.assertEqual(
            list((self.stage / "modules").iterdir()), [self.stage / "modules/core.k1"]
        )

    def test_rejects_traversal_links_and_devices(self):
        for name, content in [
            ("../outside", b"x"),
            ("safe", None),
            (r"a\..\b", b""),
            ("CON", b""),
        ]:
            with self.subTest(name=name):
                self.bundle([(name, content)])
                with self.assertRaises(ValueError):
                    installer.unpack(self.pack, self.stage)
                self.assertEqual(list(self.stage.iterdir()), [])

    def test_bad_hash_prevents_extraction_and_probe(self):
        self.bundle([("file", b"x")])
        request = {
            "action": "install",
            "method": "archive",
            "directory": str(self.stage),
            "target": {
                "url": "https://github.com/test/test/releases/download/v1/file.tar.gz",
                "sha256": "0" * 64,
            },
        }
        with (
            patch.object(installer, "connect", return_value=self.pack.open("rb")),
            patch.object(installer, "probe") as probe,
        ):
            with self.assertRaisesRegex(ValueError, "SHA-256"):
                installer.main(request)
            probe.assert_not_called()
        self.assertEqual(list(self.stage.iterdir()), [])

    def test_no_external_url_or_shell_method(self):
        with patch.object(installer, "connect") as connect:
            for method in ("archive", "shell"):
                with self.assertRaises(ValueError):
                    installer.main(
                        {
                            "action": "install",
                            "method": method,
                            "directory": str(self.stage),
                            "target": {"url": "https://example.com/test.tar.gz"},
                        }
                    )
            connect.assert_not_called()

    def test_bad_npm_dependency_prevents_install(self):
        with patch("shutil.which", return_value="npm"), patch("subprocess.run") as run:
            with self.assertRaisesRegex(ValueError, "exact npm version"):
                installer.npm(
                    {"command": "tool", "package": "tool", "version": "latest"},
                    self.stage,
                )
            run.assert_not_called()

    @unittest.skipIf(os.name == "nt", "Unix executable fixture")
    def test_probe_must_answer_initialize(self):
        file = self.stage / "server"
        file.write_text("#!/bin/sh\nexit 1\n")
        file.chmod(0o700)
        with self.assertRaises((ValueError, BrokenPipeError)):
            installer.probe({"role": "lsp"}, self.stage, {"executable": "server"})


if __name__ == "__main__":
    unittest.main()
