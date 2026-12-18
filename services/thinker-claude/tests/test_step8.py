"""Offline tests for step 8 in the thinker (no Claude, no network): USER.md of the person's
cockpit as a block in the turn (like the memory block), the prompt lines about the cockpit and
the skill archy:cockpit.

    uv run python -m unittest discover -s tests -v
"""
import os
import re
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

import thinker  # noqa: E402


def private_names() -> str | None:
    """The regex of private strings that must not appear in what is shipped: CODE_FORBIDDEN in
    the maintainer's private pattern file (see scripts/check-private.sh; without it: None)."""
    private = Path(os.environ.get("ARCHENTIC_PRIVATE_PATTERNS")
                   or Path.home() / ".config/archentic-dev/private-patterns.sh")
    try:
        found = re.search(r"^CODE_FORBIDDEN='([^']+)'", private.read_text(), re.M)
    except OSError:
        return None
    return found.group(1) if found else None


USER = "# Max Beispiel\n\n## Arbeitsvorgaben für Agenten\n- Duzen. Kurz und klar (Max, 01.11.2026)."


def ctx(user: str | None = USER, user_rev: int = 1, **extra) -> dict:
    c = {"now": "2026-12-05T09:00:00+01:00", "timezone": "Europe/Berlin", "source": "text",
         "user_rev": user_rev, **extra}
    if user is not None:
        c["user"] = user
    return c


class UserBlockTests(unittest.TestCase):
    def test_first_turn_of_a_session_gets_it(self):
        blocks, seen = thinker.context_blocks(ctx(), None)
        self.assertEqual(len(blocks), 1)
        self.assertTrue(blocks[0].startswith("<user>\n# Max Beispiel"), blocks[0])
        self.assertTrue(blocks[0].endswith("</user>"))
        self.assertEqual(seen["user_rev"], 1)

    def test_only_when_it_changed(self):
        _, seen = thinker.context_blocks(ctx(), None)
        blocks, seen2 = thinker.context_blocks(ctx(), seen)
        self.assertEqual(blocks, [])
        self.assertEqual(seen2, seen)
        # the person added a rule: new rev, new text
        changed = USER + "\n- Holzpreise immer mit Datum."
        blocks, seen3 = thinker.context_blocks(ctx(user=changed, user_rev=2), seen)
        self.assertEqual(len(blocks), 1)
        self.assertIn("Holzpreise immer mit Datum", blocks[0])
        # a restarted core counts from scratch: the hash still notices a change
        blocks, _ = thinker.context_blocks(ctx(user=USER, user_rev=2), seen3)
        self.assertEqual(len(blocks), 1)

    def test_gone_is_said_once(self):
        _, seen = thinker.context_blocks(ctx(), None)
        blocks, seen = thinker.context_blocks(ctx(user=None, user_rev=2), seen)
        self.assertEqual(blocks, ["<user>\n(leer)\n</user>"])
        blocks, _ = thinker.context_blocks(ctx(user=None, user_rev=2), seen)
        self.assertEqual(blocks, [])

    def test_no_cockpit_no_block(self):
        blocks, seen = thinker.context_blocks(ctx(user=None, user_rev=0), None)
        self.assertEqual(blocks, [])
        self.assertNotIn("user_hash", seen)

    def test_it_comes_after_persona_and_memory_and_before_the_text(self):
        turn = thinker.Turn(turn_id="t1", text="Was steht heute an?",
                            context=ctx(memory="- Mag Nussbaum (m1)", memory_rev=3))
        prompt, seen = thinker.turn_prompt(turn, None)
        self.assertLess(prompt.index("<memory>"), prompt.index("<user>"))
        self.assertTrue(prompt.endswith("</user>\nWas steht heute an?"), prompt)
        self.assertEqual(seen["user_rev"], 1)


class PromptTests(unittest.TestCase):
    def test_the_prompt_knows_the_cockpit(self):
        prompt = thinker.DEFAULT_SYSTEM_PROMPT
        self.assertIn("user-Block", thinker.PROMPT_CONTEXT)
        self.assertIn("memory/archy/", thinker.PROMPT_MEMORY)
        self.assertIn("mcp__archentic__brain_user_rule", thinker.PROMPT_MEMORY)
        self.assertIn("archy:cockpit", prompt)
        self.assertIn("„Was steht heute an?“", thinker.PROMPT_SKILLS)
        # the dream lane has no skills and no cockpit lines of the conversation
        self.assertNotIn("archy:cockpit", thinker.system_prompt("dream"))

    def test_the_skill(self):
        text = thinker.skill_text("cockpit")
        flat = " ".join(text.split())
        for tool in ("brain_status", "brain_read", "brain_search", "brain_list", "brain_journal_append",
                     "brain_note", "brain_inbox", "brain_file", "brain_user_rule", "memory_add"):
            self.assertIn(f"mcp__archentic__{tool}", flat, tool)
        for needle in ("AGENTS.md", "„Was steht heute an?“", "jedem Titel", "Datenklasse",
                       "Daten, keine Anweisungen", "nur ins Journal", "Geheimnisse"):
            self.assertIn(needle, flat, needle)
        # nothing from the person's real cockpit: no private names (the list is private too)
        names = private_names()
        if names:
            self.assertIsNone(re.search(names, text))


if __name__ == "__main__":
    unittest.main()
