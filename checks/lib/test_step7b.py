"""Tests of lib/step7b.py on temporary data and config directories with a fake archyctl.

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
import time
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
STEP7 = HERE / "step7.py"
STEP7B = HERE / "step7b.py"

sys.path.insert(0, str(HERE))
import step7b  # noqa: E402


def stamp(t: float) -> str:
    return dt.datetime.fromtimestamp(t).astimezone().isoformat(timespec="seconds")


def request(rid: str, title: str, state: str, history: list[str], background: bool = True) -> str:
    lines = "\n".join(f"- 2026-12-03 10:0{i} — {h}" for i, h in enumerate(history))
    return textwrap.dedent(f"""\
        +++
        id = "{rid}"
        title = "{title}"
        state = "{state}"
        created = "2026-12-03T10:00:00+01:00"
        updated = "2026-12-03T10:00:00+01:00"
        next_step = "x"
        background = {str(background).lower()}
        cost_usd = 0.0
        +++
        Text.

        ## Verlauf
        """) + lines + "\n"


class Step7bTest(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.tmp = Path(self._tmp.name)
        self.data = self.tmp / "data"
        self.config = self.tmp / "config" / "archentic"
        self.backup = self.tmp / "backup"
        (self.data / "requests").mkdir(parents=True)
        (self.data / "memory").mkdir()
        self.config.mkdir(parents=True)
        self.log = self.tmp / "archyctl.log"
        # fake archyctl: answers `<cmd> --json` from <tmp>/json-<cmd>, `requests` with a line,
        # `status --json` from <tmp>/json-status
        self.bin = self.tmp / "archyctl"
        self.bin.write_text(textwrap.dedent(f"""\
            #!/bin/sh
            echo "$@" >> {self.log}
            f={self.tmp}/json-$1
            [ "$2" = --json ] && [ -f "$f" ] && cat "$f" && exit 0
            [ "$1" = requests ] && echo "r1 läuft seit 10:01" && exit 0
            echo "unknown command $1" >&2; exit 2
            """))
        self.bin.chmod(0o755)

    def tearDown(self) -> None:
        self._tmp.cleanup()

    def env(self, **extra: str) -> dict[str, str]:
        env = {k: v for k, v in os.environ.items()
               if k not in ("ARCHENTIC_CORE_CONFIG", "ARCHENTIC_CONFIG_DIR", "ARCHYCTL_RESTART_COMMAND",
                            "ARCHENTIC_INSTANCE", "ARCHENTIC_UNIT_PREFIX", "ARCHYCTL_SYSTEMCTL")}
        return env | {
            "ARCHENTIC_DATA_DIR": str(self.data),
            "XDG_CONFIG_HOME": str(self.config.parent),
            "ARCHENTIC_CHECK_ARCHYCTL": str(self.bin),
        } | extra

    def run_script(self, script: Path, *args: str, **env: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run([sys.executable, "-I", str(script), *args], capture_output=True, text=True,
                              env=self.env(**env), timeout=60)

    def ok(self, *args: str, script: Path = STEP7B, **env: str) -> str:
        p = self.run_script(script, *args, **env)
        self.assertEqual(p.returncode, 0, f"{args}: {p.stdout} {p.stderr}")
        return p.stdout

    def bad(self, *args: str, **env: str) -> str:
        p = self.run_script(STEP7B, *args, **env)
        self.assertEqual(p.returncode, 1, f"{args}: {p.stdout} {p.stderr}")
        return p.stdout

    def save(self, *parts: str) -> None:
        self.ok("save", str(self.backup), *parts, script=STEP7)

    def write_request(self, rid: str, title: str, state: str, history: list[str]) -> None:
        (self.data / "requests" / f"{rid}.md").write_text(request(rid, title, state, history))

    # ---- settings ----

    def test_config_set_get_and_restore(self) -> None:
        core = self.config / "core.toml"
        core.write_bytes(b"# mine\nbackground_budget_usd = 0.5\n")
        self.ok("config-save", str(self.backup))
        self.ok("config-set", "core", "background_budget_usd", "0.01")
        self.ok("config-set", "lanes", "web", "false", "--section", "background")
        self.assertEqual(core.read_text(), "# mine\nbackground_budget_usd = 0.01\n")
        self.assertEqual((self.config / "lanes.toml").read_text(), "[background]\nweb = false\n")
        self.assertEqual(self.ok("config-get", "core", "background_budget_usd").strip(), "0.01")
        self.assertEqual(self.ok("config-get", "lanes", "web", "--section", "background").strip(), "false")
        self.assertEqual(self.ok("config-get", "core", "background_parallel", "--default", "3",
                                 "--at-least", "2").strip(), "3")
        self.assertIn("at least 4", self.bad("config-get", "core", "background_parallel", "--default", "3",
                                              "--at-least", "4"))
        self.assertIn("no TOML value", self.bad("config-set", "core", "x", "nicht toml"))
        # back byte for byte; lanes.toml did not exist and is removed again; no restart wanted
        out = self.ok("config-restore", str(self.backup))
        self.assertIn("restored", out)
        self.assertEqual(core.read_bytes(), b"# mine\nbackground_budget_usd = 0.5\n")
        self.assertFalse((self.config / "lanes.toml").exists())
        self.assertIn("settings as before", self.ok("config-restore", str(self.backup), "--restart"))

    def test_restore_restarts_the_core_only_when_core_toml_changed(self) -> None:
        marker = self.tmp / "restarted"
        restart = f"echo {{units}} >> {marker}"
        (self.tmp / "json-status").write_text(json.dumps({"thinker_connected": True}))
        self.ok("config-save", str(self.backup))
        self.ok("config-set", "lanes", "web", "true", "--section", "dream")
        self.ok("config-restore", str(self.backup), "--restart", ARCHYCTL_RESTART_COMMAND=restart)
        self.assertFalse(marker.exists(), "lanes.toml is read again by the core itself")
        self.ok("config-set", "core", "background_budget_usd", "0.01")
        out = self.ok("config-restore", str(self.backup), "--restart", ARCHYCTL_RESTART_COMMAND=restart)
        self.assertIn("core restarted", out)
        self.assertEqual(marker.read_text().strip(), "archentic-core")
        self.assertFalse((self.config / "core.toml").exists())
        # a restart that fails is reported
        self.ok("config-set", "core", "background_budget_usd", "0.01")
        out = self.bad("config-restore", str(self.backup), "--restart", ARCHYCTL_RESTART_COMMAND="exit 3")
        self.assertIn("did not come back", out)

    def test_notices_and_money_are_put_back_and_the_core_reads_them_again(self) -> None:
        marker = self.tmp / "restarted"
        restart = f"echo {{units}} >> {marker}"
        (self.tmp / "json-status").write_text(json.dumps({"thinker_connected": True}))
        (self.data / "notices.jsonl").write_text('{"id":"n1"}\n')
        (self.data / "background-spent.json").write_text('{"day":"2026-12-03","usd":0.5}\n')
        self.save("requests", "limits", "notices", "spent")
        # the test's runs: notices, money and a limit
        (self.data / "notices.jsonl").write_text('{"id":"n1"}\n{"id":"n2"}\n')
        (self.data / "background-spent.json").write_text('{"day":"2026-12-03","usd":1.2}\n')
        (self.data / "limits.jsonl").write_text('{"limit":"background_budget_usd"}\n')
        out = self.ok("restore", str(self.backup), "requests", "limits", "notices", "spent", "--restart-core",
                      script=STEP7, ARCHYCTL_RESTART_COMMAND=restart)
        self.assertIn("core restarted", out)
        self.assertEqual((self.data / "notices.jsonl").read_text(), '{"id":"n1"}\n')
        self.assertIn("0.5", (self.data / "background-spent.json").read_text())
        self.assertFalse((self.data / "limits.jsonl").exists())
        self.assertEqual(marker.read_text().strip(), "archentic-core")
        # nothing changed: no restart
        marker.unlink()
        out = self.ok("restore", str(self.backup), "requests", "limits", "notices", "spent", "--restart-core",
                      script=STEP7, ARCHYCTL_RESTART_COMMAND=restart)
        self.assertNotIn("core restarted", out)
        self.assertFalse(marker.exists())

    def test_against_the_test_instance_nothing_the_core_holds_is_put_back(self) -> None:
        # Stufe 0: its data folder is emptied at the next check run; no restart for it
        marker = self.tmp / "restarted"
        restart = f"echo {{units}} >> {marker}"
        (self.data / "notices.jsonl").write_text('{"id":"n1"}\n')
        self.save("memory", "requests", "limits", "notices", "spent")
        (self.data / "notices.jsonl").write_text('{"id":"n1"}\n{"id":"n2"}\n')
        (self.data / "limits.jsonl").write_text('{"limit":"background_budget_usd"}\n')
        (self.data / "requests" / "r9.md").write_text(request("r9", "Test", "open", ["eröffnet"]))
        out = self.ok("restore", str(self.backup), "memory", "requests", "limits", "notices", "spent",
                      "--restart-core", script=STEP7, ARCHYCTL_RESTART_COMMAND=restart,
                      ARCHENTIC_INSTANCE="test")
        self.assertIn("not put back (test instance", out)
        self.assertNotIn("core restarted", out)
        self.assertFalse(marker.exists())
        self.assertFalse((self.data / "requests" / "r9.md").exists(), "requests still put back")
        self.assertIn("n2", (self.data / "notices.jsonl").read_text())
        self.assertTrue((self.data / "limits.jsonl").exists())

    def test_the_restart_goes_to_the_target_instances_core(self) -> None:
        marker = self.tmp / "restarted"
        (self.tmp / "json-status").write_text(json.dumps({"thinker_connected": True}))
        self.ok("config-save", str(self.backup))
        self.ok("config-set", "core", "background_budget_usd", "0.01")
        # the default command: $ARCHYCTL_SYSTEMCTL --user restart <prefix>core
        fake = self.tmp / "systemctl"
        fake.write_text(f"#!/bin/sh\necho \"$@\" >> {marker}\n")
        fake.chmod(0o755)
        out = self.ok("config-restore", str(self.backup), "--restart", ARCHYCTL_SYSTEMCTL=str(fake),
                      ARCHENTIC_UNIT_PREFIX="archentic-test-")
        self.assertIn("core restarted", out)
        self.assertEqual(marker.read_text().strip(), "--user restart archentic-test-core")

    def test_settings_of_the_instance_from_archentic_config_dir(self) -> None:
        other = self.tmp / "archentic-test-config"
        other.mkdir()
        self.ok("config-set", "lanes", "web", "false", "--section", "background",
                ARCHENTIC_CONFIG_DIR=str(other))
        self.assertIn("web = false", (other / "lanes.toml").read_text())
        self.assertFalse((self.config / "lanes.toml").exists())
        # core.toml follows ARCHENTIC_CONFIG_DIR too when ARCHENTIC_CORE_CONFIG is not set
        self.ok("config-set", "core", "background_parallel", "2", ARCHENTIC_CONFIG_DIR=str(other))
        self.assertIn("background_parallel = 2", (other / "core.toml").read_text())

    def test_core_config_from_the_environment_and_brain_dir(self) -> None:
        other = self.tmp / "other-core.toml"
        brain = self.tmp / "brain"
        other.write_text(f'brain_dir = "{brain}"\n')
        (brain / "handover").mkdir(parents=True)
        self.ok("save", str(self.backup), "handover", script=STEP7, ARCHENTIC_CORE_CONFIG=str(other))
        saved = json.loads((self.backup / "files.json").read_text())
        self.assertIn(str(brain / "handover"), saved)
        self.ok("config-save", str(self.backup), ARCHENTIC_CORE_CONFIG=str(other))
        self.ok("config-set", "core", "background_parallel", "2", ARCHENTIC_CORE_CONFIG=str(other))
        self.assertIn("background_parallel = 2", other.read_text())

    # ---- background runs ----

    def test_runs_overlap_seen_live(self) -> None:
        self.save("requests")
        self.write_request("r1", "Pakete zählen", "open", ["angelegt", "Hintergrund-Lauf gestartet"])
        self.write_request("r2", "Ordner messen", "open", ["angelegt", "Hintergrund-Lauf gestartet"])
        out = self.ok("runs-overlap", str(self.backup), "--match", "paket", "--match", "ordner", "--wait", "1")
        self.assertIn("both runs (r1, r2) worked at", out)
        self.assertIn("r1 läuft seit", out)

    def test_runs_overlap_from_the_action_log(self) -> None:
        self.save("requests")
        t0 = float((self.backup / "t0").read_text())
        ms = int(t0 * 1000)
        self.write_request("r1", "Pakete zählen", "done",
                           ["angelegt", "Hintergrund-Lauf gestartet", "Hintergrund-Lauf fertig (0.10 $): Fertig."])
        self.write_request("r2", "Ordner messen", "done",
                           ["angelegt", "Hintergrund-Lauf gestartet", "Hintergrund-Lauf fertig (0.10 $): Fertig."])
        why = "tool use reported by the thinker (background lane)"

        def log(spans: list[tuple[str, str, int, int]]) -> None:
            entries = []
            for turn, rid, a, b in spans:
                entries.append({"ts_ms": ms + a, "turn_id": turn, "kind": "tool", "tool": "Bash",
                                "input": {"command": "ls"}, "decision": "info", "reason": why})
                entries.append({"ts_ms": ms + b, "turn_id": turn, "kind": "tool",
                                "tool": "mcp__archentic__request_close", "input": {"id": rid, "outcome": "x"},
                                "decision": "info", "reason": why})
            # the person's turn names r1 as well, much later: not part of the run
            entries.append({"ts_ms": ms + 90_000, "turn_id": "main", "kind": "mcp",
                            "tool": "mcp__archentic__request_get", "input": {"id": "r1"},
                            "decision": "allow", "reason": "read"})
            (self.data / "action-log.jsonl").write_text("".join(json.dumps(e) + "\n" for e in entries))

        log([("b1", "r1", 1000, 30_000), ("b2", "r2", 20_000, 40_000)])
        out = self.ok("runs-overlap", str(self.backup), "--match", "paket", "--match", "ordner", "--wait", "1")
        self.assertIn("the tool calls of both runs overlap", out)
        log([("b1", "r1", 1000, 10_000), ("b2", "r2", 20_000, 40_000)])
        out = self.bad("runs-overlap", str(self.backup), "--match", "paket", "--match", "ordner", "--wait", "1")
        self.assertIn("did not work at the same time", out)

    def test_runs_overlap_needs_both_requests(self) -> None:
        self.save("requests")
        self.write_request("r1", "Pakete zählen", "open", ["angelegt", "Hintergrund-Lauf gestartet"])
        out = self.bad("runs-overlap", str(self.backup), "--match", "paket", "--match", "ordner", "--wait", "0")
        self.assertIn("no new background request matching 'ordner'", out)

    def test_runs_done_and_noticed(self) -> None:
        self.save("requests")
        t0 = float((self.backup / "t0").read_text())
        self.write_request("r1", "Pakete zählen", "done",
                           ["angelegt", "Hintergrund-Lauf gestartet", "Hintergrund-Lauf fertig (0.10 $): Fertig."])
        self.write_request("r2", "Ordner messen", "open", ["angelegt", "Hintergrund-Lauf gestartet"])
        out = self.bad("runs-done", str(self.backup), "--match", "paket", "--match", "ordner",
                       "--state", "done,waiting")
        self.assertIn("r2 'Ordner messen': no finished run", out)
        self.write_request("r2", "Ordner messen", "waiting",
                           ["angelegt", "Hintergrund-Lauf gestartet", "Frage: welcher Ordner?",
                            "Hintergrund-Lauf fertig (0.05 $): Welchen Ordner?"])
        self.ok("runs-done", str(self.backup), "--match", "paket", "--match", "ordner", "--state", "done,waiting")
        notices = [{"notice_id": "n1", "text": "Fertig.", "priority": "normal", "request_id": "r1",
                    "created_ms": int(t0 * 1000) + 5, "delivered_ms": int(t0 * 1000) + 10}]
        (self.data / "notices.jsonl").write_text("".join(json.dumps(n) + "\n" for n in notices))
        out = self.bad("runs-done", str(self.backup), "--match", "paket", "--match", "ordner", "--noticed")
        self.assertIn("r2 'Ordner messen': no notice of it delivered", out)

    # ---- limits ----

    def test_limits_has(self) -> None:
        self.save("limits")
        now = time.time()
        old = {"ts": stamp(now - 3600), "limit": "background_budget_usd", "value": 0.5, "lane": "background",
               "detail": "alt"}
        (self.data / "limits.jsonl").write_text(json.dumps(old) + "\n")
        self.assertIn("no hit of background_budget_usd", self.bad("limits-has", str(self.backup),
                                                                    "background_budget_usd"))
        hits = [old,
                {"ts": stamp(now + 1), "limit": "background_budget_usd", "value": 0.01, "wanted": None,
                 "lane": "background", "request_id": "r4", "detail": "Das Geld für den Lauf ist aufgebraucht."},
                {"ts": stamp(now + 2), "limit": "lane_tool_denied", "value": "WebSearch", "lane": "background",
                 "detail": "Im Hintergrund darf ich nicht ins Netz."}]
        (self.data / "limits.jsonl").write_text("".join(json.dumps(h) + "\n" for h in hits) + "kaputt\n")
        out = self.ok("limits-has", str(self.backup), "lane_tool_denied", "--lane", "background")
        self.assertIn("value 'WebSearch'", out)
        self.assertIn("in lane dream", self.bad("limits-has", str(self.backup), "lane_tool_denied", "--lane", "dream"))
        # --cli: archyctl limits --json must name it, in whichever shape
        self.assertIn("archyctl limits --json failed", self.bad("limits-has", str(self.backup),
                                                                "background_budget_usd", "--cli"))
        for shape, good in [
            ([{"limit": "background_budget_usd", "count": 1, "last": "…", "value": 0.01}], True),
            ({"limits": [{"name": "background_budget_usd", "hits": 2}]}, True),
            ({"background_budget_usd": {"count": 1}}, True),
            ({"background_budget_usd": 0}, False),
            ([{"limit": "lane_tool_denied", "count": 1}], False),
        ]:
            (self.tmp / "json-limits").write_text(json.dumps(shape))
            p = self.run_script(STEP7B, "limits-has", str(self.backup), "background_budget_usd", "--cli")
            self.assertEqual(p.returncode == 0, good, f"{shape}: {p.stdout}")

    def test_names_limit(self) -> None:
        self.assertTrue(step7b.names_limit({"a": [{"limit": "x"}]}, "x"))
        self.assertFalse(step7b.names_limit({"a": [{"limit": "x", "count": 0}]}, "x"))
        self.assertFalse(step7b.names_limit("x", "x"))

    # ---- fresh session ----

    def test_wait_handover(self) -> None:
        (self.data / "handover").mkdir()
        (self.data / "handover" / "2026-12-01-0300.md").write_text("Alte Notiz über den Harz.")
        self.save("handover")
        self.assertIn("no new handover note", self.bad("wait-handover", str(self.backup), "--wait", "0"))
        (self.data / "handover" / "2026-12-03-1012.md").write_text(
            "Wir planen eine Wanderung auf den Brocken am Samstag.")
        out = self.ok("wait-handover", str(self.backup), "--match", "brocken", "--wait", "1")
        self.assertIn("2026-12-03-1012.md (9 words) matches 'brocken'", out)
        self.assertIn("does not match", self.bad("wait-handover", str(self.backup), "--match", "zugspitze"))
        (self.data / "handover" / "2026-12-03-1012.md").write_text("Brocken " * 2100)
        self.assertIn("more than the ~1500", self.bad("wait-handover", str(self.backup), "--match", "brocken"))
        # restore of the part removes the test's note and keeps the old one
        self.ok("restore", str(self.backup), "handover", script=STEP7)
        self.assertEqual([f.name for f in (self.data / "handover").iterdir()], ["2026-12-01-0300.md"])

    def test_session_switched(self) -> None:
        sessions = self.data / "thinker-sessions.json"
        sessions.write_text(json.dumps({"main": {"session_id": "sess-old"}, "seen": {}}))
        self.save("sessions")
        self.assertIn("still sess-old", self.bad("session-switched", str(self.backup)))
        sessions.write_text(json.dumps({"main": {"session_id": "sess-new"}, "previous": {"session_id": "x"}}))
        self.assertIn("expected the old main session sess-old", self.bad("session-switched", str(self.backup)))
        sessions.write_text(json.dumps({"main": {"session_id": "sess-new"},
                                        "previous": {"session_id": "sess-old", "replaced": "…"}}))
        self.assertIn("main session sess-new, previous sess-old", self.ok("session-switched", str(self.backup)))
        sessions.write_text(json.dumps({"main": None, "previous": {"session_id": "sess-old"}}))
        self.assertIn("no main session", self.bad("session-switched", str(self.backup)))

    def test_usage(self) -> None:
        p = self.run_script(STEP7B)
        self.assertEqual(p.returncode, 2)
        self.assertIn("runs-overlap", p.stdout)


if __name__ == "__main__":
    unittest.main()
