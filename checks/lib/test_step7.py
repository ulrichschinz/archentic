"""Tests of lib/step7.py on temporary data and config directories with a fake archyctl.

    python3 -m unittest discover -s checks/lib -p 'test_*.py'
"""
from __future__ import annotations

import datetime as dt
import json
import os
import subprocess
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
SCRIPT = HERE / "step7.py"


class Step7Test(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.tmp = Path(self._tmp.name)
        self.data = self.tmp / "data"
        self.config = self.tmp / "config" / "archentic"
        self.backup = self.tmp / "backup"
        (self.data / "memory").mkdir(parents=True)
        (self.data / "requests").mkdir()
        (self.data / "dreams").mkdir()
        (self.config / "personas").mkdir(parents=True)
        self.log = self.tmp / "archyctl.log"
        # fake archyctl: logs its arguments; `persona X` switches persona.toml; JSON answers
        # come from files <tmp>/json-<command> if present, else it fails (files are read then)
        self.bin = self.tmp / "archyctl"
        self.bin.write_text(
            textwrap.dedent(
                f"""\
                #!/bin/sh
                echo "$@" >> {self.log}
                if [ "$1" = persona ] && [ -n "$2" ] && [ "$2" != --json ]; then
                  printf 'active = "%s"\\n' "$2" > {self.config}/persona.toml; exit 0
                fi
                if [ "$1" = stage ]; then cat {self.tmp}/stage.json; exit $?; fi
                f={self.tmp}/json-$1
                [ -f "$f" ] && cat "$f" && exit 0
                echo "unknown command $1" >&2; exit 2
                """
            )
        )
        self.bin.chmod(0o755)
        self.write_personas()

    def tearDown(self) -> None:
        self._tmp.cleanup()

    def run_step7(self, *args: str, answer: str = "") -> subprocess.CompletedProcess[str]:
        env = {
            **{k: v for k, v in os.environ.items()
               if k not in ("ARCHENTIC_CONFIG_DIR", "ARCHENTIC_CORE_CONFIG", "ARCHENTIC_INSTANCE",
                            "ARCHENTIC_UNIT_PREFIX", "ARCHYCTL_SYSTEMCTL", "ARCHYCTL_RESTART_COMMAND")},
            "ARCHENTIC_DATA_DIR": str(self.data),
            "XDG_CONFIG_HOME": str(self.config.parent),
            "ARCHENTIC_CHECK_ARCHYCTL": str(self.bin),
            "ARCHENTIC_CHECK_ANSWER": answer,
        }
        return subprocess.run(
            [sys.executable, "-I", str(SCRIPT), *args],
            capture_output=True,
            text=True,
            env=env,
            timeout=60,
        )

    def ok(self, *args: str, answer: str = "") -> str:
        p = self.run_step7(*args, answer=answer)
        self.assertEqual(p.returncode, 0, f"{args}: {p.stdout} {p.stderr}")
        return p.stdout

    def bad(self, *args: str, answer: str = "") -> str:
        p = self.run_step7(*args, answer=answer)
        self.assertEqual(p.returncode, 1, f"{args}: {p.stdout} {p.stderr}")
        return p.stdout

    def write_personas(self) -> None:
        (self.config / "persona.toml").write_text('active = "archy"\n')
        (self.config / "personas/archy.toml").write_text(
            'name = "Agent Archy"\nspoken_name = "Eydschent Artschi"\nvoice = "vivian"\n'
            'speed = 1.0\nkind = "default"\n'
        )
        (self.config / "personas/greta.toml").write_text(
            'name = "Greta"\nspoken_name = "Greta"\nvoice = "sohee"\nspeed = 0.95\n'
            'description = "Sachlich, präzise, keine Scherze."\n'
        )
        (self.config / "personas/kalle.toml").write_text(
            'name = "Kalle"\nspoken_name = "Kalle"\nvoice = "ryan"\nspeed = 1.1\nkind = "cheeky"\n'
        )
        (self.config / "audio.toml").write_text('voice = "vivian"\nspeed = 1.0\n')

    def request(self, rid: str, title: str, **head: object) -> None:
        lines = [f'id = "{rid}"', f'title = "{title}"']
        for k, v in head.items():
            lines.append(f"{k} = {json.dumps(v)}")
        history = head.pop("_history", None)
        body = "\n## Verlauf\n- 2026-12-02 15:04 — angelegt\n"
        if history:
            body += f"- 2026-12-02 15:09 — {history}\n"
        (self.data / f"requests/{rid}.md").write_text(
            "+++\n" + "\n".join(l for l in lines if not l.startswith("_history")) + "\n+++\n" + body
        )

    # ---- tests ----

    def test_save_and_restore_byte_for_byte(self) -> None:
        mem = self.data / "memory/preferences.md"
        mem.write_bytes(b"- Mag Tee <!-- id=m1 since=2026-12-01 source=conversation -->\n\xff\n")
        self.request("r1", "Alt", state="open")
        self.ok("save", str(self.backup))
        mem.write_text("- anders\n")
        (self.data / "memory/people.md").write_text("- neu\n")
        self.request("r2", "Neu", state="open")
        (self.data / "lessons.md").write_text("- Lehre\n")
        out = self.ok("restore", str(self.backup), "memory", "requests", "lessons")
        self.assertIn("removed", out)
        self.assertEqual(
            mem.read_bytes(), b"- Mag Tee <!-- id=m1 since=2026-12-01 source=conversation -->\n\xff\n"
        )
        self.assertFalse((self.data / "memory/people.md").exists())
        self.assertFalse((self.data / "requests/r2.md").exists())
        self.assertTrue((self.data / "requests/r1.md").exists())
        self.assertFalse((self.data / "lessons.md").exists())
        self.assertIn("nothing to restore", self.ok("restore", str(self.backup), "memory"))
        self.bad("restore", str(self.tmp / "nothing"))

    def test_new_request_with_wake_at_and_background(self) -> None:
        self.request("r1", "Alt", state="open")
        self.ok("save", str(self.backup), "requests")
        t0 = float((self.backup / "t0").read_text())
        wake = dt.datetime.fromtimestamp(t0 + 125).astimezone().isoformat(timespec="seconds")
        self.request("r2", "Tabletten", state="open", wake_at=wake, remind="Denk an deine Tabletten.")
        out = self.ok("new-request", str(self.backup), "--match", "tablette", "--wake-in", "120")
        self.assertIn("r2", out)
        out = self.bad("new-request", str(self.backup), "--match", "tablette", "--wake-in", "60")
        self.assertIn("expected 60±30", out)
        self.bad("new-request", str(self.backup), "--match", "kaffee")
        self.bad("new-request", str(self.backup), "--match", "tablette", "--background")
        self.request(
            "r3", "Wertstoffhof Nürnberg", state="waiting", background=True, _history="Frage: welcher?"
        )
        self.ok(
            "new-request", str(self.backup), "--match", "wertstoff", "--background",
            "--state", "done,waiting", "--note",
        )
        # the old request is not new
        self.bad("new-request", str(self.backup), "--match", "alt")
        # sleeping until shortly before it is due: wake_at is 125 s away, too long
        self.request("r4", "Tee", state="open", wake_at=dt.datetime.now().astimezone().isoformat())
        out = self.ok("sleep-until-due", str(self.backup), "--match", "tee", "--before", "5")
        self.assertIn("slept 0.0 s", out)

    def test_requests_from_the_cli_when_it_has_them(self) -> None:
        self.ok("save", str(self.backup), "requests")
        (self.tmp / "json-requests").write_text(
            json.dumps({"requests": [{"id": "r9", "title": "Aus der CLI", "state": "open",
                                      "background": False, "history": ["angelegt", "Notiz"]}]})
        )
        out = self.ok("new-request", str(self.backup), "--match", "cli", "--note")
        self.assertIn("r9", out)
        self.assertIn("requests --all --json", self.log.read_text())

    def test_open_requests_are_named(self) -> None:
        (self.tmp / "stage.json").write_text(json.dumps({"cards": [{"kind": "text", "items": [
            {"text": "Wertstoffhof: Frage offen"}]}]}))
        self.request("r1", "Wertstoffhof Nürnberg", state="waiting")
        self.request("r2", "Erledigtes", state="done")
        self.ok("open-listed")
        self.request("r3", "Fahrrad reparieren", state="open")
        self.assertIn("Fahrrad", self.bad("open-listed"))
        self.ok("open-listed", answer="Offen sind der Wertstoffhof und das Fahrrad.")

    def test_memory(self) -> None:
        (self.data / "memory/preferences.md").write_text(
            "# Vorlieben\n- Trinkt Kaffee mit Milch <!-- id=m1 since=2026-11-01 source=conversation -->\n"
            "- Mag Kaffee schwarz <!-- id=m2 since=2026-11-01 source=conversation outdated=2026-11-20 -->\n"
        )
        self.ok("save", str(self.backup), "memory")
        self.bad("memory-has", "kaffee.*schwarz")  # only an outdated one
        (self.data / "memory/preferences.md").write_text(
            (self.data / "memory/preferences.md").read_text()
            + "- Trinkt Kaffee am liebsten schwarz <!-- id=m3 since=2026-12-02 source=conversation -->\n"
        )
        self.ok("memory-has", "kaffee.*schwarz", "--new", str(self.backup))
        self.bad("memory-has", "milch", "--new", str(self.backup))
        self.ok("memory-has", "milch")
        self.ok("memory-lacks", "milch", "--new", str(self.backup))
        self.bad("memory-lacks", "schwarz")
        self.ok("memory-inject", "routines", "Gießt die Tomaten sonntags.", "Sonntags Tomaten gießen.")
        text = (self.data / "memory/routines.md").read_text()
        self.assertIn("id=mtest2", text)
        # the CLI's JSON wins when it is there
        (self.tmp / "json-memory").write_text(json.dumps(
            {"topics": {"person": [{"id": "m7", "fact": "Heißt Emma"}]}}))
        self.ok("memory-has", "emma")
        self.bad("memory-has", "tomate")

    def test_personas(self) -> None:
        self.ok("save", str(self.backup), "persona", "audio")
        self.bad("persona-is", "--not", "archy")
        self.ok("persona-is", "--id", "archy")
        self.assertEqual(self.ok("persona-count").strip(), "3")
        # the switch, as the core would do it
        (self.config / "persona.toml").write_text('active = "greta"\n')
        (self.config / "audio.toml").write_text('voice = "sohee"\nspeed = 0.95\n')
        out = self.ok("persona-is", "--not", "archy", "--kind", "serious")
        self.assertIn("greta", out)
        self.ok("audio-follows-persona")
        self.ok("answer-names-persona", answer="Ich bin Greta.")
        self.bad("answer-names-persona", answer="Ich bin Kalle.")
        (self.config / "persona.toml").write_text('active = "kalle"\n')
        self.assertIn("kind 'cheeky'", self.bad("persona-is", "--kind", "serious"))
        self.assertIn("voice", self.bad("audio-follows-persona"))
        # restore switches back through archyctl, then puts the files back
        out = self.ok("restore", str(self.backup), "persona", "audio")
        self.assertIn("archyctl persona archy: exit 0", out)
        self.assertIn("persona archy", self.log.read_text())
        self.assertEqual((self.config / "audio.toml").read_text(), 'voice = "vivian"\nspeed = 1.0\n')
        self.ok("answer-names-persona", answer="Ich bin Archy, wie immer.")
        # the CLI's list wins, kind comes from the files
        (self.tmp / "json-persona").write_text(json.dumps(
            {"active": {"id": "greta"}, "personas": [{"id": "archy"}, {"id": "greta", "name": "Greta"}]}))
        self.ok("persona-is", "--id", "greta", "--kind", "serious")
        self.assertEqual(self.ok("persona-count").strip(), "2")

    def test_personas_in_the_cockpit(self) -> None:
        # step 8: brain_dir set and personas/*.md there: those count, the TOML files not
        brain = self.tmp / "cockpit"
        (brain / "personas").mkdir(parents=True)
        (self.config / "core.toml").write_text(f'brain_dir = "{brain}"\n')
        self.bad("persona-in-cockpit")
        fixture = HERE.parent / "fixtures" / "brain" / "personas"
        for f in fixture.glob("*.md"):
            (brain / "personas" / f.name).write_text(f.read_text())
        self.assertEqual(self.ok("persona-count").strip(), "6")
        self.ok("persona-in-cockpit")
        (self.config / "persona.toml").write_text('active = "greta"\n')
        self.ok("persona-is", "--kind", "serious")
        (self.config / "audio.toml").write_text('voice = "sohee"\nspeed = 1.0\n')
        self.ok("audio-follows-persona")
        self.ok("answer-names-persona", answer="Hier ist Greta.")
        self.ok("save", str(self.backup), "persona")
        (brain / "personas" / "greta.md").write_text("kaputt")
        self.ok("restore", str(self.backup), "persona")
        self.assertIn("type: persona", (brain / "personas" / "greta.md").read_text())
        (self.tmp / "json-persona").write_text(json.dumps({"active": "greta", "in_cockpit": False, "personas": [{"id": "greta"}]}))
        self.assertIn("in_cockpit is false", self.bad("persona-in-cockpit"))

    def test_dream_check(self) -> None:
        (self.data / "memory/routines.md").write_text(
            "- Gießt die Tomaten sonntags <!-- id=mtest1 since=2026-12-02 source=check -->\n"
            "- Sonntags Tomaten gießen <!-- id=mtest2 since=2026-12-02 source=check -->\n"
        )
        (self.data / "dreams/2026-12-01.md").write_text("alt\n")
        self.ok("save", str(self.backup), "memory", "lessons", "dreams")
        self.assertIn("no new dream report", self.bad("dream-check", str(self.backup)))
        (self.data / "dreams/2026-12-02.md").write_text(
            "# Traum\n## Gedächtnis\n- Tomaten zusammengeführt\n## Vorschläge\n"
            "- [ ] Bei Ortsnamen nachfragen <!-- id=d20261202-1 kind=lesson -->\n"
            "Kosten: 0,42 $\n"
        )
        out = self.bad("dream-check", str(self.backup), "--merged", "tomate")
        self.assertIn("2 active memory entries match", out)
        (self.data / "memory/routines.md").write_text(
            "- Gießt die Tomaten sonntags <!-- id=mtest1 since=2026-12-02 source=check -->\n"
            "- Sonntags Tomaten gießen <!-- id=mtest2 since=2026-12-02 source=check outdated=2026-12-02 -->\n"
        )
        out = self.ok("dream-check", str(self.backup), "--merged", "tomate", "--max-cost", "1.0")
        self.assertIn("1 proposal(s), cost 0.42 $", out)
        self.assertIn("cost 0.42 $ > 0.3 $", self.bad("dream-check", str(self.backup), "--max-cost", "0.3"))
        (self.data / "lessons.md").write_text("- Lehre ohne Bestätigung\n")
        self.assertIn("lessons.md changed", self.bad("dream-check", str(self.backup)))


if __name__ == "__main__":
    unittest.main()
