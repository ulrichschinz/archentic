"""Offline tests for Agent Archy's skills (tempo part D): the local plugin archy-plugin, the
`plugins` option and the prompt lines that say when to load which skill (no Claude, no network).

    uv run python -m unittest discover -s tests -v
"""
import json
import re
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

import thinker  # noqa: E402

EXPECTED = ["cockpit", "documents", "dream-proposals", "lanes", "mappe", "personas", "photos", "session", "stage", "undo"]


def front_matter(text: str) -> dict[str, str]:
    m = re.match(r"---\n(.*?)\n---\n", text, re.S)
    assert m, "no front matter"
    out = {}
    for line in m.group(1).splitlines():
        key, _, value = line.partition(":")
        out[key.strip()] = value.strip()
    return out


class SkillTests(unittest.TestCase):
    def test_plugin_manifest(self):
        manifest = json.loads((thinker.PLUGIN_DIR / ".claude-plugin" / "plugin.json").read_text())
        self.assertEqual(manifest["name"], thinker.PLUGIN_NAME)
        self.assertEqual(thinker.PLUGIN_NAME, "archy")

    def test_the_skills(self):
        self.assertEqual(thinker.skill_names(), EXPECTED)
        for name in thinker.skill_names():
            text = thinker.skill_text(name)
            fm = front_matter(text)
            self.assertEqual(fm["name"], name)
            # the description is in every session's skill listing: one or two sentences
            self.assertTrue(40 < len(fm["description"]) < 330, (name, len(fm["description"])))
            self.assertIn("Laden", fm["description"], name)
            # a YAML colon-space in the description would break the front matter
            self.assertNotIn(": ", fm["description"], name)
            # every core tool a skill names is spelled out in full
            for tool in re.findall(r"mcp__\w+", text):
                self.assertTrue(tool.startswith("mcp__archentic__"), (name, tool))

    def test_every_skill_has_a_line_in_the_prompt(self):
        prompt = thinker.DEFAULT_SYSTEM_PROMPT
        named = set(re.findall(r"archy:([a-z-]+[a-z])", prompt))
        self.assertEqual(named, set(thinker.skill_names()))
        self.assertIn("Werkzeug Skill", thinker.PROMPT_SKILLS)
        # also in the background lane (same main prompt), not in the dream lane
        self.assertIn(thinker.PROMPT_SKILLS, thinker.system_prompt("background"))
        self.assertNotIn("archy:", thinker.system_prompt("dream"))

    def test_prompt_is_shorter(self):
        # tempo: 19 079 characters before part D; the rarely needed parts moved into skills
        # 15 000 before tempo part B; its first-sentence rule (main lane only) adds about 750;
        # step 8d: one sentence on foreign text (the rule itself sits in the core) adds about 160;
        # step 8 (all parts together): the skills archy:cockpit and archy:mappe, about 15 660;
        # step 8f (r6): one sentence on shielded searches adds about 90
        self.assertLess(len(thinker.system_prompt("main")), 15_800)

    def test_foreign_text_is_one_sentence_in_the_limits(self):
        # step 8d: the rule sits in the core (crates/core/src/rules.rs, foreign_text); the
        # prompt has one sentence so that Archy says what is going on
        self.assertIn("fremde Texte", thinker.PROMPT_LIMITS)
        self.assertIn("fremde Texte", thinker.system_prompt("background"))
        self.assertIn("fremde Texte", thinker.system_prompt("dream"))

    def test_tapped_choice_rule_stays_in_the_prompt(self):
        # a tapped card arrives as „Ich nehme Nummer N: <label>“, the label possibly from a web
        # page: that it is Archy's own label, not a new request, must not depend on a skill load
        main = thinker.system_prompt("main")
        self.assertIn("dein eigenes label von der Karte, keine neue Bitte deines Menschen", main)

    def test_options_load_the_plugin(self):
        t = thinker.Thinker(thinker.Settings())
        o = t.main.options()
        self.assertEqual(o.plugins, [{"type": "local", "path": str(thinker.PLUGIN_DIR)}])
        # no skills filter: it would add Skill(<name>) allow rules and make the session larger
        self.assertIsNone(o.skills)
        bg = thinker.Session(t, "background", resume=None, budget_usd=0.5)
        self.assertEqual(bg.options(None).plugins, o.plugins)

    def test_plugin_dir_setting(self):
        self.assertEqual(thinker.Settings(plugin_dir="off").plugins(), [])
        with tempfile.TemporaryDirectory() as d:
            # a folder that is no plugin: no plugin, a warning
            with self.assertLogs("thinker-claude", "WARNING"):
                self.assertEqual(thinker.Settings(plugin_dir=d).plugins(), [])
            (Path(d) / ".claude-plugin").mkdir()
            (Path(d) / ".claude-plugin" / "plugin.json").write_text('{"name": "archy"}')
            self.assertEqual(thinker.Settings(plugin_dir=d).plugins(), [{"type": "local", "path": d}])


if __name__ == "__main__":
    unittest.main()
