"""Tests of lib/brain_fixture.py: the real fixture, broken copies of it, and the copy command.

    python3 -m unittest discover -s checks/lib -p 'test_*.py'
"""
from __future__ import annotations

import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import brain_fixture as bf  # noqa: E402

SCRIPT = HERE / "brain_fixture.py"


def run(*args: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, str(SCRIPT), *args], capture_output=True, text=True, check=False
    )


class FixtureTest(unittest.TestCase):
    def test_fixture_is_valid(self) -> None:
        errors, classes = bf.validate(bf.FIXTURE)
        self.assertEqual(errors, [])
        self.assertGreaterEqual(classes.get("confidential", 0), 1)
        self.assertGreaterEqual(classes.get("pii", 0), 1)

    def test_fixture_has_the_cockpit_layout(self) -> None:
        root = bf.FIXTURE
        for name in ("AGENTS.md", "USER.md", "STATUS.md"):
            self.assertTrue((root / name).is_file(), name)
        for d in ("journal", "decisions", "projects", "contacts", "knowledge", "inbox"):
            self.assertTrue(any((root / d).rglob("*.md")), d)
        for project in (root / "projects").iterdir():
            self.assertTrue((project / "PROJECT.md").is_file(), project)
            self.assertTrue((project / "LOG.md").is_file(), project)

    def test_fixture_has_nothing_the_core_writes(self) -> None:
        # skills/ and templates/ are skipped like by tools/mgmt check, not written by the core
        for name in bf.NATIVE - {"memory", "skills", "templates"}:
            self.assertFalse((bf.FIXTURE / name).exists(), name)
        # step 8: memory/ is the cockpit's own folder (like in the person's cockpit, with only a
        # README); Archy writes memory/archy/ in it
        self.assertEqual(
            sorted(p.name for p in (bf.FIXTURE / "memory").iterdir()), ["README.md"]
        )
        self.assertFalse((bf.FIXTURE / bf.MARKER).exists())

    def test_cli_validate(self) -> None:
        r = run("validate")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn("ok: ", r.stdout)


class ValidateTest(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.root = Path(self._tmp.name) / "brain"
        shutil.copytree(bf.FIXTURE, self.root)

    def tearDown(self) -> None:
        self._tmp.cleanup()

    def write(self, rel: str, text: str) -> None:
        p = self.root / rel
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text, encoding="utf-8")

    def errors(self) -> list[str]:
        return bf.validate(self.root)[0]

    def test_missing_frontmatter(self) -> None:
        self.write("knowledge/plain.md", "# Nur Text\n")
        self.assertEqual(self.errors(), ["knowledge/plain.md: no frontmatter (first line is not ---)"])

    def test_unclosed_frontmatter(self) -> None:
        self.write("knowledge/open.md", "---\ntype: note\n")
        self.assertIn("frontmatter not closed", self.errors()[0])

    def test_missing_required_fields(self) -> None:
        self.write("knowledge/x.md", "---\ntype: note\nstatus: draft\n---\n")
        self.assertEqual(
            self.errors(), ["knowledge/x.md: missing title", "knowledge/x.md: missing data_class"]
        )

    def test_invalid_data_class(self) -> None:
        self.write("knowledge/x.md", "---\ntype: note\ntitle: X\nstatus: draft\ndata_class: secret\n---\n")
        self.assertEqual(len(self.errors()), 1)
        self.assertIn("data_class 'secret' not one of", self.errors()[0])

    def test_status_required_and_checked(self) -> None:
        self.write("decisions/a.md", "---\ntype: decision\ntitle: A\ndata_class: internal\n---\n")
        self.write("decisions/b.md", "---\ntype: decision\ntitle: B\nstatus: maybe\ndata_class: internal\n---\n")
        errs = self.errors()
        self.assertIn("decisions/a.md: missing status (type decision)", errs)
        self.assertTrue(any(e.startswith("decisions/b.md: status 'maybe'") for e in errs), errs)

    def test_nested_frontmatter_rejected(self) -> None:
        self.write(
            "knowledge/x.md",
            "---\ntype: note\ntitle: X\nstatus: draft\ndata_class: internal\nmeta:\n  a: 1\n---\n",
        )
        self.assertIn("nested or continued value not allowed", " ".join(self.errors()))

    def test_broken_and_escaping_links(self) -> None:
        head = "---\ntype: note\ntitle: X\nstatus: draft\ndata_class: internal\n---\n"
        self.write(
            "knowledge/x.md",
            head
            + "[gibt es nicht](fehlt.md) [raus](../../draussen.md) [absolut](/etc/hosts)\n"
            + "[ok](../STATUS.md#lagebild) [web](https://example.org) [anker](#oben)\n"
            + "`[im code](fehlt-auch.md)`\n```\n[im block](fehlt-auch.md)\n```\n",
        )
        self.assertEqual(
            self.errors(),
            [
                "knowledge/x.md: link fehlt.md does not resolve",
                "knowledge/x.md: link ../../draussen.md leaves the brain",
                "knowledge/x.md: link /etc/hosts is not relative",
            ],
        )

    def test_native_core_files_are_skipped(self) -> None:
        self.write("memory/kaffee.md", "Max trinkt Kaffee schwarz.\n")
        self.write("requests/r1.md", "kein Frontmatter\n")
        self.write("lessons.md", "nichts\n")
        # a skill has its own front matter (name, description), like in the cockpit
        self.write("skills/waechter/SKILL.md", "---\nname: waechter\ndescription: x\n---\n")
        self.assertEqual(self.errors(), [])

    def test_non_ascii_path(self) -> None:
        self.write("knowledge/äpfel.md", "---\ntype: note\ntitle: X\nstatus: draft\ndata_class: internal\n---\n")
        self.assertEqual(self.errors(), ["knowledge/äpfel.md: path must be ASCII without spaces"])

    def test_cli_validate_fails(self) -> None:
        self.write("inbox/x.md", "kein Frontmatter\n")
        r = run("validate", str(self.root))
        self.assertEqual(r.returncode, 1)
        self.assertIn("inbox/x.md: no frontmatter", r.stderr)


class CopyTest(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.tmp = Path(self._tmp.name)
        self.target = self.tmp / "archentic-test" / "brain"

    def tearDown(self) -> None:
        self._tmp.cleanup()

    def files(self, root: Path) -> set[str]:
        return {str(p.relative_to(root)) for p in root.rglob("*") if p.is_file()}

    def test_copy_into_missing_target(self) -> None:
        bf.copy_fixture(self.target)
        self.assertEqual(self.files(self.target), self.files(bf.FIXTURE) | {bf.MARKER})
        self.assertEqual(
            (self.target / "USER.md").read_bytes(), (bf.FIXTURE / "USER.md").read_bytes()
        )
        self.assertEqual(bf.validate(self.target)[0], [])
        self.assertEqual([p.name for p in self.target.parent.iterdir()], ["brain"])

    def test_copy_replaces_an_earlier_copy(self) -> None:
        bf.copy_fixture(self.target)
        (self.target / "memory" / "archy").mkdir(parents=True)
        (self.target / "memory" / "archy" / "test.md").write_text("vom Prüflauf\n")
        (self.target / "USER.md").write_text("verändert\n")
        bf.copy_fixture(self.target)
        self.assertFalse((self.target / "memory" / "archy").exists())
        self.assertEqual(
            (self.target / "USER.md").read_bytes(), (bf.FIXTURE / "USER.md").read_bytes()
        )
        self.assertEqual([p.name for p in self.target.parent.iterdir()], ["brain"])

    def test_copy_into_empty_dir(self) -> None:
        self.target.mkdir(parents=True)
        bf.copy_fixture(self.target)
        self.assertTrue((self.target / bf.MARKER).is_file())

    def test_copy_refuses_foreign_dir(self) -> None:
        self.target.mkdir(parents=True)
        precious = self.target / "echt.md"
        precious.write_text("echte Daten\n")
        with self.assertRaises(bf.CopyRefused):
            bf.copy_fixture(self.target)
        self.assertEqual(precious.read_text(), "echte Daten\n")
        self.assertEqual([p.name for p in self.target.parent.iterdir()], ["brain"])

    def test_copy_refuses_invalid_source(self) -> None:
        source = self.tmp / "bad"
        source.mkdir()
        (source / "x.md").write_text("kein Frontmatter\n")
        with self.assertRaises(bf.CopyRefused):
            bf.copy_fixture(self.target, source)
        self.assertFalse(self.target.exists())

    def test_copy_refuses_target_inside_source(self) -> None:
        source = self.tmp / "src"
        shutil.copytree(bf.FIXTURE, source)
        with self.assertRaises(bf.CopyRefused):
            bf.copy_fixture(source / "inner", source)
        with self.assertRaises(bf.CopyRefused):
            bf.copy_fixture(source, source)

    def test_cli_copy(self) -> None:
        r = run("copy", str(self.target))
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertTrue((self.target / "AGENTS.md").is_file())
        foreign = self.tmp / "foreign"
        foreign.mkdir()
        (foreign / "a").write_text("x")
        r = run("copy", str(foreign))
        self.assertEqual(r.returncode, 1)
        self.assertIn("not a test brain", r.stderr)
        self.assertEqual(run("copy").returncode, 2)
        self.assertEqual(run("copy", str(self.target), "--source").returncode, 2)


if __name__ == "__main__":
    unittest.main()
