"""Tests of lib/mappe.py on a temporary test brain (no core needed).

    python3 -m unittest discover -s checks/lib -p 'test_*.py'
"""
from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
MAPPE = HERE / "mappe.py"


class MappeTest(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        root = Path(self.tmp.name)
        self.cockpit = root / "brain"
        self.cockpit.mkdir()
        (self.cockpit / ".archentic-test-brain").write_text("test\n")
        self.config = root / "config"
        self.config.mkdir()
        (self.config / "core.toml").write_text(f'cockpit_dir = "{self.cockpit}"\n')
        self.check_tmp = root / "check"
        self.check_tmp.mkdir()
        self.env = dict(
            os.environ,
            ARCHENTIC_CONFIG_DIR=str(self.config),
            ARCHENTIC_DATA_DIR=str(root / "data"),
            ARCHENTIC_CHECK_TMP=str(self.check_tmp),
        )
        self.env.pop("ARCHENTIC_CORE_CONFIG", None)

    def tearDown(self) -> None:
        self.tmp.cleanup()

    def run_mappe(self, *args: str) -> subprocess.CompletedProcess:
        return subprocess.run([sys.executable, str(MAPPE), *args], env=self.env,
                              capture_output=True, text=True)

    def test_put_and_status(self) -> None:
        r = self.run_mappe("put", "a", "--path", "knowledge/x.md", "--content", "Hallo „Welt“")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        card_id = r.stdout.strip()
        f = self.cockpit / "proposals" / f"{card_id}.md"
        text = f.read_text()
        self.assertTrue(text.startswith("---\ntype: proposal\n"))
        self.assertIn('"path": "knowledge/x.md"', text)
        self.assertIn("## Antworten\n\n- ", text)
        self.assertEqual(self.run_mappe("status", "a", "--expect", "open").returncode, 0)
        self.assertEqual(self.run_mappe("status", "a", "--expect", "done").returncode, 1)
        # the core answers: status and a chronicle line
        f.write_text(text.replace("status: open", "status: done") + "- 05.12.2026 08:00 — Ja (archyctl)\n")
        self.assertEqual(
            self.run_mappe("status", "a", "--expect", "done", "--chronicle", r"Ja \(archyctl\)").returncode, 0)
        self.assertEqual(self.run_mappe("no-duplicates").returncode, 0)

    def test_refuses_a_cockpit_that_is_not_the_test_brain(self) -> None:
        (self.cockpit / ".archentic-test-brain").unlink()
        r = self.run_mappe("put", "a", "--path", "knowledge/x.md", "--content", "x")
        self.assertEqual(r.returncode, 1)
        self.assertIn("refused", r.stdout)
        self.assertFalse((self.cockpit / "proposals").exists())

    def test_revised_freigabe_kinds_duplicates(self) -> None:
        card_id = self.run_mappe("put", "a", "--path", "knowledge/x.md", "--content", "x").stdout.strip()
        save = Path(self.tmp.name) / "save"
        self.assertEqual(self.run_mappe("save", str(save)).returncode, 0)
        d = self.cockpit / "proposals"
        old = d / f"{card_id}.md"
        old.write_text(old.read_text().replace("status: open", "status: revise"))

        def card(name: str, **meta: str) -> None:
            head = "\n".join(f"{k}: {v}" for k, v in meta.items())
            payload = json.dumps({"tool": "add_task", "arguments": {"description": "Holzlieferung prüfen"}},
                                 ensure_ascii=False)
            (d / f"{name}.md").write_text(
                f"---\ntype: proposal\n{head}\n---\n\n# T\n\n**Frage:** Holzpflege?\n\n"
                f"## Nutzlast\n\n```json\n{payload}\n```\n\n## Antworten\n\n- x\n")

        card("n1", status="open", round="1", revises=card_id, kind="durchsehen", source="check/a")
        card("n2", status="open", round="0", kind="freigabe", action="runway.create", source="requests/r1")
        card("n3", status="open", round="0", kind="entscheidung", source="decisions/d.md")
        self.assertEqual(self.run_mappe("revised", "a", "--match", "holzpflege").returncode, 0)
        self.assertEqual(self.run_mappe("revised", "a", "--match", "zitrone").returncode, 1)
        self.assertEqual(
            self.run_mappe("freigabe", "--action", r"^runway\.", "--payload", "Holzlieferung").returncode, 0)
        self.assertEqual(self.run_mappe("freigabe", "--action", r"^tool\.call").returncode, 1)
        self.assertEqual(self.run_mappe("kinds", str(save), "--need", "entscheidung,freigabe").returncode, 0)
        self.assertEqual(self.run_mappe("kinds", str(save), "--need", "eingang").returncode, 1)
        card("n4", status="open", round="0", kind="entscheidung", source="decisions/d.md")
        r = self.run_mappe("no-duplicates")
        self.assertEqual(r.returncode, 1)
        self.assertIn("decisions/d.md", r.stdout)


if __name__ == "__main__":
    unittest.main()
