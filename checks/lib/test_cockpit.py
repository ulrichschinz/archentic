"""Tests of lib/cockpit.py on a copy of the test brain (made-up data).

    python3 -m unittest discover -s checks/lib -p 'test_*.py'
"""
from __future__ import annotations

import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
COCKPIT = HERE / "cockpit.py"
STEP7 = HERE / "step7.py"

sys.path.insert(0, str(HERE))
import brain_fixture as bf  # noqa: E402
import cockpit  # noqa: E402

ENTRY = (
    "\n## 14:03 — Übergabe an die frische Sitzung (Archy)\n\n"
    "### Woran wir sind\n- Küchenregal: drei oder vier Böden.\n"
    "- **Lagebild:** geprüft, unverändert\n"
)


class CockpitTest(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.tmp = Path(self._tmp.name)
        self.brain = self.tmp / "data" / "brain"
        bf.copy_fixture(self.brain)
        self.config = self.tmp / "config"
        self.config.mkdir()
        (self.config / "core.toml").write_text(f'cockpit_dir = "{self.brain}"\n')
        self.env = {
            **os.environ,
            "ARCHENTIC_DATA_DIR": str(self.tmp / "data"),
            "ARCHENTIC_CONFIG_DIR": str(self.config),
            "ARCHENTIC_CORE_CONFIG": str(self.config / "core.toml"),
            "ARCHENTIC_CHECK_ARCHYCTL": "/nonexistent/archyctl",
        }

    def tearDown(self) -> None:
        self._tmp.cleanup()

    def run_tool(self, script: Path, *args: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run([sys.executable, str(script), *args], env=self.env, text=True,
                              capture_output=True, cwd=HERE.parent)

    def test_the_fixture_follows_the_conventions(self) -> None:
        self.assertEqual(cockpit.lint_dir(bf.FIXTURE), [])
        r = self.run_tool(COCKPIT, "lint")
        self.assertEqual(r.returncode, 0, r.stdout)

    def test_lint_finds_what_mgmt_check_finds(self) -> None:
        j = self.brain / "journal" / "2026" / "2026-12-01.md"
        j.write_text(j.read_text() + "\n## Feierabend\n- ohne Uhrzeit und Lagebild\n")
        (self.brain / "extra").mkdir()
        (self.brain / "STATUS.sync-conflict-20261205-101500-ABC.md").write_text("x")
        errors = cockpit.lint_dir(self.brain)
        self.assertTrue(any("heading must be" in e for e in errors), errors)
        self.assertTrue(any("Lagebild" in e for e in errors), errors)
        self.assertTrue(any("extra/ exists but is not on the map" in e for e in errors), errors)
        self.assertTrue(any("conflict copy" in e for e in errors), errors)

    def test_require_the_test_brain(self) -> None:
        self.assertEqual(self.run_tool(COCKPIT, "require-test-brain").returncode, 0)
        (self.brain / bf.MARKER).unlink()
        r = self.run_tool(COCKPIT, "require-test-brain")
        self.assertEqual(r.returncode, 1)
        self.assertIn("not a copy of the test brain", r.stdout)
        (self.config / "core.toml").write_text("")
        self.assertEqual(self.run_tool(COCKPIT, "require-test-brain").returncode, 1)

    def test_memory_file_wants_front_matter(self) -> None:
        mem = self.brain / "memory" / "archy"
        mem.mkdir(parents=True)
        (mem / "preferences.md").write_text(
            "---\ntype: note\ntitle: \"Archys Gedächtnis: Vorlieben\"\nstatus: draft\n"
            "data_class: confidential\n---\n\n- Trinkt Rooibos-Tee. <!-- id=m1 -->\n")
        r = self.run_tool(COCKPIT, "memory-file", "rooibos")
        self.assertEqual(r.returncode, 0, r.stdout)
        self.assertIn("preferences.md (data_class confidential)", r.stdout)
        self.assertEqual(self.run_tool(COCKPIT, "memory-file", "kaffee").returncode, 1)
        (mem / "preferences.md").write_text("- Trinkt Rooibos-Tee. <!-- id=m1 -->\n")
        r = self.run_tool(COCKPIT, "memory-file", "rooibos")
        self.assertEqual(r.returncode, 1)
        self.assertIn("front matter", r.stdout)

    def test_journal_entry_since_the_save(self) -> None:
        backup = self.tmp / "backup"
        r = self.run_tool(STEP7, "save", str(backup), "handover")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        # the old entries of the fixture do not count
        r = self.run_tool(COCKPIT, "journal-entry", str(backup), "--match", "Säge")
        self.assertEqual(r.returncode, 1)
        day = self.brain / "journal" / "2026" / "2026-12-05.md"
        day.write_text("---\ntype: journal\ntitle: \"Journal 2026-12-05\"\ndata_class: confidential\n---\n"
                       + ENTRY)
        r = self.run_tool(COCKPIT, "journal-entry", str(backup), "--match", "regal")
        self.assertEqual(r.returncode, 0, r.stdout)
        self.assertIn("Übergabe an die frische Sitzung (Archy)", r.stdout)
        self.assertEqual(cockpit.lint_dir(self.brain), [])
        # without the Lagebild line it fails
        day.write_text(day.read_text().replace("- **Lagebild:** geprüft, unverändert\n", ""))
        r = self.run_tool(COCKPIT, "journal-entry", str(backup), "--match", "regal")
        self.assertEqual(r.returncode, 1)

    def test_step7_follows_the_cockpit(self) -> None:
        r = subprocess.run([sys.executable, "-c",
                            "import step7; print(step7.memory_dir()); print(step7.handover_dir());"
                            "print(step7.dreams_dir()); print(step7.brain_dir())"],
                           env=self.env, text=True, capture_output=True, cwd=HERE)
        lines = r.stdout.split()
        self.assertEqual(lines[0], str(self.brain / "memory" / "archy"))
        self.assertEqual(lines[1], str(self.brain / "journal"))
        self.assertEqual(lines[2], str(self.brain / "memory" / "archy" / "dreaming"))
        self.assertEqual(lines[3], str(self.tmp / "data"))
        shutil.rmtree(self.brain)


if __name__ == "__main__":
    unittest.main()
