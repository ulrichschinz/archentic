"""Offline tests for the person's shared skills in the thinker (no Claude, no network): the
overview from the core as a block in the turn, and nothing of the folders loaded as a plugin.

    uv run python -m unittest discover -s tests -v
"""
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

import thinker  # noqa: E402

SKILLS = "Gemeinsame Anleitungen …\n- cockpit:giessen: Pflanzen giessen."


def ctx(skills: str | None = SKILLS) -> dict:
    c = {"now": "2026-12-05T09:00:00+01:00", "timezone": "Europe/Berlin", "source": "text"}
    if skills is not None:
        c["skills"] = skills
    return c


class SharedSkillsTests(unittest.TestCase):
    def test_a_fresh_session_gets_the_overview_once(self):
        blocks, seen = thinker.context_blocks(ctx(), None)
        self.assertEqual(blocks, [f"<skills>\n{SKILLS}\n</skills>"])
        self.assertEqual(thinker.context_blocks(ctx(), seen), ([], seen))
        # another session has not seen it yet
        self.assertEqual(len(thinker.context_blocks(ctx(), None)[0]), 1)

    def test_a_change_and_the_end_are_said(self):
        _, seen = thinker.context_blocks(ctx(), None)
        blocks, seen = thinker.context_blocks(ctx(SKILLS + "\n- extra-1:packen: Koffer."), seen)
        self.assertIn("extra-1:packen", blocks[0])
        blocks, seen = thinker.context_blocks(ctx(None), seen)
        self.assertEqual(blocks, ["<skills>\n(keine mehr)\n</skills>"])
        self.assertEqual(thinker.context_blocks(ctx(None), seen)[0], [])

    def test_without_skills_nothing_changes(self):
        blocks, seen = thinker.context_blocks(ctx(None), None)
        self.assertEqual(blocks, [])
        self.assertNotIn("skills_hash", seen)

    def test_only_the_own_plugin_is_loaded(self):
        # the shared folders are text through the core's skill_read: no plugin, no settings
        # source, so no hooks, allow rules or MCP servers of theirs
        t = thinker.Thinker(thinker.Settings())
        o = t.main.options()
        self.assertEqual([p["path"] for p in o.plugins], [str(thinker.PLUGIN_DIR)])
        self.assertEqual(o.setting_sources, [])
        self.assertEqual(list(o.mcp_servers), [thinker.CORE_MCP_NAME])


if __name__ == "__main__":
    unittest.main()
