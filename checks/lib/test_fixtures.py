"""Tests of lib/fixtures.py: the settings and documents of the instance a check runs against
(Stufe 0: `archyctl check` sets ARCHENTIC_CONFIG_DIR and ARCHENTIC_DATA_DIR, normally to the
test instance), never the person's ~/.config/archentic.

    python3 -m unittest discover -s checks/lib -p 'test_*.py'
"""
from __future__ import annotations

import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent / "fixtures.py"


class FixturesTest(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.tmp = Path(self._tmp.name)
        self.config = self.tmp / "config-test"
        self.data = self.tmp / "data-test"
        self.state = self.tmp / "state"
        # where a run without the variables would look: must stay untouched
        self.xdg_config = self.tmp / "xdg-config"

    def tearDown(self) -> None:
        self._tmp.cleanup()

    def run_fixtures(self, *args: str) -> str:
        env = {k: v for k, v in os.environ.items()
               if not k.startswith("ARCHENTIC_") and k not in ("XDG_CONFIG_HOME", "XDG_DATA_HOME")}
        env |= {
            "ARCHENTIC_CONFIG_DIR": str(self.config),
            "ARCHENTIC_DATA_DIR": str(self.data),
            "XDG_CONFIG_HOME": str(self.xdg_config),
            "XDG_DATA_HOME": str(self.tmp / "xdg-data"),
        }
        p = subprocess.run([sys.executable, "-I", str(SCRIPT), *args], capture_output=True, text=True,
                           env=env, timeout=60)
        self.assertEqual(p.returncode, 0, f"{args}: {p.stdout} {p.stderr}")
        return p.stdout

    def test_vision_toml_of_the_instance(self) -> None:
        image = self.tmp / "letter.jpg"
        image.write_bytes(b"\xff\xd8")
        self.config.mkdir()
        (self.config / "vision.toml").write_text('device = "/dev/video0"\n')
        self.run_fixtures("vision-on", str(image), str(self.state))
        text = (self.config / "vision.toml").read_text()
        self.assertTrue(text.startswith(f'test_image = "{image}"'), text)
        self.assertFalse(self.xdg_config.exists())
        self.run_fixtures("vision-restore", str(self.state))
        self.assertEqual((self.config / "vision.toml").read_text(), 'device = "/dev/video0"\n')

    def test_documents_of_the_instance(self) -> None:
        docs = self.data / "documents"
        docs.mkdir(parents=True)
        (docs / "d1.md").write_text("alt")
        self.run_fixtures("documents-save", str(self.state))
        (docs / "d2.md").write_text("neu")
        (docs / "d2.html").write_text("neu")
        self.assertEqual(self.run_fixtures("documents-new", str(self.state)).strip(), str(docs / "d2.md"))
        self.run_fixtures("documents-remove-new", str(self.state))
        self.assertEqual(sorted(p.name for p in docs.iterdir()), ["d1.md"])


if __name__ == "__main__":
    unittest.main()
