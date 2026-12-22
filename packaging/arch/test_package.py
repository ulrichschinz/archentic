"""Tests of the package's scripts: python3 -m unittest discover -s packaging/arch"""

import os
import subprocess
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]


class Units(unittest.TestCase):
    def test_no_unit_points_to_a_checkout_or_the_home_programs(self):
        with tempfile.TemporaryDirectory() as d:
            subprocess.run([HERE / "render-units.sh", d], check=True)
            units = {p.name: p.read_text() for p in Path(d).iterdir()}
        self.assertFalse([u for u in units if u.startswith("archentic-test")])
        want = {p.name for p in (REPO / "systemd").iterdir() if not p.name.startswith("archentic-test")}
        self.assertEqual(set(units), want | {"stt.service"})
        for name, text in units.items():
            self.assertNotIn("@REPO@", text, name)
            self.assertNotIn(str(REPO), text, name)
        core = units["archentic-core.service"]
        self.assertIn("\nExecStartPre=/usr/lib/archentic/init-home\nExecStart=/usr/bin/archentic-core\n", core)
        thinker = units["archentic-thinker-claude.service"]
        self.assertIn("ExecStart=/usr/lib/archentic/thinker-claude/.venv/bin/python "
                      "/usr/lib/archentic/thinker-claude/thinker.py\n", thinker)
        self.assertIn("ExecStart=-/usr/bin/archyctl guard device", units["archentic-dream.service"])
        self.assertIn("\nConditionPathExists=", units["stt.service"])


class InitHome(unittest.TestCase):
    def run_it(self, home: Path):
        env = {"PATH": os.environ["PATH"], "HOME": str(home), "ARCHENTIC_SHARE": str(REPO)}
        subprocess.run([HERE / "init-home"], check=True, env=env)

    def test_creates_what_is_missing_and_keeps_what_is_there(self):
        with tempfile.TemporaryDirectory() as d:
            home = Path(d)
            self.run_it(home)
            c = home / ".config/archentic"
            for name in ("audio", "shell", "lanes", "persona", "guardian", "personas/archy", "modules.d/core"):
                self.assertTrue((c / f"{name}.toml").is_file(), name)
            self.assertFalse(list(c.rglob("*.new")))
            mine = {"lanes.toml": "# mine\n", "guardian.toml": "secret_dirs = [\"~/x\"]\n",
                    "personas/archy.toml": "# mine\n", "persona.toml": "active = \"kalle\"\n"}
            for name, text in mine.items():
                (c / name).write_text(text)
            (c / "modules.d/core.toml").write_text("old")
            (c / "modules.d/own.toml").write_text("own")
            self.run_it(home)
            for name, text in mine.items():
                self.assertEqual((c / name).read_text(), text, name)
            self.assertEqual((c / "modules.d/core.toml").read_text(),
                             (REPO / "config/modules.d/core.toml").read_text())
            self.assertEqual((c / "modules.d/own.toml").read_text(), "own")


if __name__ == "__main__":
    unittest.main()
