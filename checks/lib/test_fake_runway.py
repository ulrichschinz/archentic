"""Tests of lib/fake_runway.py (the fake runway MCP server of step 8).

    python3 -m unittest discover -s checks/lib -p 'test_*.py'
"""
from __future__ import annotations

import datetime as dt
import json
import subprocess
import sys
import tempfile
import threading
import unittest
import urllib.error
import urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import fake_runway  # noqa: E402


class FakeRunwayTest(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.tmp = Path(self._tmp.name)
        self.state = self.tmp / "fake-runway.json"
        self.server = fake_runway.make_server("127.0.0.1", 0, self.state, fake_runway.DEFAULT_SEED, quiet=True)
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}/mcp"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.n = 0

    def tearDown(self) -> None:
        self.server.shutdown()
        self.server.server_close()
        self._tmp.cleanup()

    def rpc(self, method: str, params: dict | None = None, headers: dict | None = None) -> dict:
        self.n += 1
        body = json.dumps({"jsonrpc": "2.0", "id": self.n, "method": method, "params": params or {}})
        req = urllib.request.Request(self.url, data=body.encode(), method="POST",
                                     headers={"Content-Type": "application/json",
                                              "Accept": "application/json, text/event-stream",
                                              **(headers or {})})
        with urllib.request.urlopen(req, timeout=5) as r:
            self.assertTrue(r.headers.get("Mcp-Session-Id"))
            return json.loads(r.read())

    def call(self, name: str, **args) -> object:
        r = self.rpc("tools/call", {"name": name, "arguments": args})["result"]
        value = json.loads(r["content"][0]["text"])
        if r["isError"]:
            raise AssertionError(value)
        return value

    def test_initialize_and_tools(self) -> None:
        init = self.rpc("initialize", {"protocolVersion": "2025-03-26"})["result"]
        self.assertEqual(init["protocolVersion"], "2025-03-26")
        names = [t["name"] for t in self.rpc("tools/list")["result"]["tools"]]
        for known in ("summary_gtd_summary_get", "inbox_gtd_inbox_get", "next_actions_gtd_next_get",
                      "tickler_gtd_tickler_get", "create_task_gtd_tasks_post"):
            self.assertIn(known, names)

    def test_seed_views_and_relative_dates(self) -> None:
        inbox = self.call("inbox_gtd_inbox_get")
        self.assertEqual({t["description"] for t in inbox},
                         {"Schleifpapier Körnung 120 nachkaufen", "Fotos vom Ladenbau für die Website sortieren"})
        summary = self.call("summary_gtd_summary_get")
        self.assertEqual(summary["inbox"], 2)
        self.assertGreaterEqual(summary["overdue"], 1)  # "today 16:00" may be past
        due = [t["description"] for t in self.call("due_gtd_due_get")]
        self.assertIn("Eichenplatten für die Theke beim Holzhandel bestellen", due)
        self.assertNotIn("Angebot Küchenregal schreiben", due)
        nxt = self.call("next_actions_gtd_next_get", context="@computer")
        self.assertEqual(len(nxt), 2)

    def test_write_cycle_and_call_log(self) -> None:
        t = self.call("create_task_gtd_tasks_post", description="Tee", tags=["archy"],
                      due="2026-12-05T15:00:00+01:00", annotation="von Archy")
        self.assertEqual(t["due"], "2026-12-05T14:00:00Z")
        uid = t["uuid"]
        t = self.call("modify_task_gtd_tasks__uuid__patch", uuid=uid, add_tags=["waiting"],
                      remove_tags=["archy"], due="")
        self.assertEqual(t["tags"], ["waiting"])
        self.assertNotIn("due", t)
        self.call("annotate_task_gtd_tasks__uuid__annotate_post", uuid=uid, text="Notiz")
        done = self.call("complete_task_gtd_tasks__uuid__done_post", uuid=uid)
        self.assertEqual(done["status"], "completed")
        self.assertEqual(len(done["annotations"]), 2)
        got = self.call("get_task_gtd_tasks__uuid__get", uuid=uid)
        self.assertEqual(got["status"], "completed")
        r = self.rpc("tools/call", {"name": "get_task_gtd_tasks__uuid__get", "arguments": {"uuid": "nope"}})
        self.assertTrue(r["result"]["isError"])
        state = json.loads(self.state.read_text())
        self.assertEqual([c["tool"] for c in state["calls"]],
                         ["create_task_gtd_tasks_post", "modify_task_gtd_tasks__uuid__patch",
                          "annotate_task_gtd_tasks__uuid__annotate_post",
                          "complete_task_gtd_tasks__uuid__done_post"])

    def test_notification_is_accepted(self) -> None:
        body = json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized"}).encode()
        req = urllib.request.Request(self.url, data=body, method="POST",
                                     headers={"Content-Type": "application/json"})
        with urllib.request.urlopen(req, timeout=5) as r:
            self.assertEqual(r.status, 202)

    def test_api_key(self) -> None:
        server = fake_runway.make_server("127.0.0.1", 0, self.state, None, api_key="test-key", quiet=True)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            self.url = f"http://127.0.0.1:{server.server_address[1]}/mcp"
            with self.assertRaises(urllib.error.HTTPError) as e:
                self.rpc("tools/list")
            self.assertEqual(e.exception.code, 401)
            self.assertIn("tools", self.rpc("tools/list", headers={"X-Api-Key": "test-key"})["result"])
        finally:
            server.shutdown()
            server.server_close()

    def test_cli_expect_task(self) -> None:
        start = fake_runway.iso(fake_runway.now_utc())
        due = (dt.datetime.now(dt.timezone.utc) + dt.timedelta(seconds=120)).isoformat()
        self.call("create_task_gtd_tasks_post", description="An den Tee denken", due=due)

        def run(*args: str) -> subprocess.CompletedProcess:
            return subprocess.run([sys.executable, str(HERE / "fake_runway.py"), *args,
                                   "--state", str(self.state)], capture_output=True, text=True)

        ok = run("expect-task", "--match", r"\btee", "--due-in", "120", "--tolerance", "30",
                 "--since", start, "--status", "pending")
        self.assertEqual(ok.returncode, 0, ok.stdout)
        bad = run("expect-task", "--match", r"\btee", "--status", "completed")
        self.assertEqual(bad.returncode, 1)
        self.assertIn("status pending", bad.stdout)
        self.assertEqual(run("expect-task", "--match", "kaffee").returncode, 1)
        self.assertEqual(run("expect-no-writes", "--since", start).returncode, 1)
        self.assertEqual(run("tasks").returncode, 0)

    def test_parse_time(self) -> None:
        self.assertEqual(fake_runway.parse_time("20261205T140000Z"), "2026-12-05T14:00:00Z")
        self.assertIsNone(fake_runway.parse_time(""))
        today = dt.date(2026, 12, 5)
        t = fake_runway.to_dt(fake_runway.parse_time("tomorrow 09:30", today))
        assert t is not None
        local = t.astimezone()
        self.assertEqual((local.date(), local.hour, local.minute), (dt.date(2026, 12, 6), 9, 30))
        with self.assertRaises(ValueError):
            fake_runway.parse_time("bald")


if __name__ == "__main__":
    unittest.main()
