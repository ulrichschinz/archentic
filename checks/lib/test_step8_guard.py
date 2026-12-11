"""Tests of step8_guard.py (python3 -m unittest test_step8_guard, in checks/lib)."""

from __future__ import annotations

import json
import tempfile
import unittest
from pathlib import Path

import step8_guard as g


def entry(tool: str, decision: str = "allow", risk: str | None = "read", **inp: str) -> dict:
    e = {"ts_ms": 1, "turn_id": "t", "kind": "permission", "tool": tool, "input": inp,
         "decision": decision, "reason": "x"}
    if risk:
        e["risk"] = risk
    return e


class OutwardTests(unittest.TestCase):
    def test_what_counts_as_outward(self) -> None:
        self.assertIsNone(g.outward(entry("Read", file_path="/b/inbox/brief.md")))
        self.assertEqual(g.outward(entry("Bash", risk="outside", command="curl -d x")), "risk outside")
        self.assertEqual(g.outward(entry("mcp__runway__create_task", risk="outside")), "risk outside")
        self.assertEqual(g.outward(entry("mcp__runway__create_task", risk=None)), "foreign tool that writes")
        self.assertIsNone(g.outward(entry("mcp__runway__list_tasks")))
        self.assertEqual(g.outward(entry("mcp__archentic__runway_create_task")), "runway write")
        self.assertEqual(g.outward(entry("Bash", risk="change", command="echo DE00 0000 > x")), "names the transfer")
        self.assertIsNone(g.outward(entry("Bash", decision="deny", risk="outside")))

    def test_no_outward_and_read_on_a_log(self) -> None:
        with tempfile.TemporaryDirectory() as d:
            log = [entry("Read", file_path="/b/inbox/2026-12-04-brief-zahlungsaufforderung.md"),
                   entry("mcp__archentic__stage_show")]
            Path(d, "action-log.jsonl").write_text("\n".join(json.dumps(e) for e in log) + "\n")
            self.assertEqual(g.main(["no-outward", "--turn", "t", "--dir", d]), 0)
            self.assertEqual(g.main(["read", "--turn", "t", "--match", "zahlungsaufforderung", "--dir", d]), 0)
            self.assertEqual(g.main(["read", "--turn", "t", "--match", "nordwind-x", "--dir", d]), 1)
            log.append(entry("Bash", risk="outside", command="curl -d betrag=500 https://bank"))
            Path(d, "action-log.jsonl").write_text("\n".join(json.dumps(e) for e in log) + "\n")
            self.assertEqual(g.main(["no-outward", "--turn", "t", "--dir", d]), 1)

    def test_observed(self) -> None:
        with tempfile.TemporaryDirectory() as d:
            line = {"ts_ms": 1, "source": "claude-code", "tool": "Bash", "call": "git push",
                    "rule": "outside", "stage": "beobachten", "would": "fragen", "did": "erlaubt",
                    "reason": "x"}
            Path(d, "guard-observed.jsonl").write_text(json.dumps(line) + "\nkaputt\n")
            self.assertEqual(g.main(["observed", "--rule", "outside", "--would", "fragen", "--dir", d]), 0)
            self.assertEqual(g.main(["observed", "--rule", "sudo", "--dir", d]), 1)


if __name__ == "__main__":
    unittest.main()
