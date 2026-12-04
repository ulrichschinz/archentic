"""Tempo, part A: per-turn counters and the context information (no Claude, no network).

    uv run python -m unittest discover -s tests -v
"""
import asyncio
import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

import thinker  # noqa: E402
from claude_agent_sdk import (  # noqa: E402
    AssistantMessage,
    ResultMessage,
    SystemMessage,
    TextBlock,
    ToolResultBlock,
    ToolUseBlock,
    UserMessage,
)
from claude_agent_sdk.types import StreamEvent  # noqa: E402


class FakeWs:
    def __init__(self):
        self.sent: list[dict] = []

    async def send(self, raw: str) -> None:
        self.sent.append(json.loads(raw))


def ev(event: dict, parent: str | None = None) -> StreamEvent:
    return StreamEvent(uuid="u", session_id="s", event=event, parent_tool_use_id=parent)


def message_start(inp: int, write: int, read: int, parent: str | None = None) -> StreamEvent:
    return ev({"type": "message_start", "message": {"usage": {
        "input_tokens": inp, "cache_creation_input_tokens": write, "cache_read_input_tokens": read}}}, parent)


def block_start(kind: str) -> StreamEvent:
    return ev({"type": "content_block_start", "content_block": {"type": kind}})


def block_stop() -> StreamEvent:
    return ev({"type": "content_block_stop"})


def delta(text: str) -> StreamEvent:
    return ev({"type": "content_block_delta", "delta": {"type": "text_delta", "text": text}})


def tool_use(tool_id: str, name: str, parent: str | None = None) -> AssistantMessage:
    return AssistantMessage(content=[ToolUseBlock(id=tool_id, name=name, input={})], model="m",
                            parent_tool_use_id=parent)


def tool_result(tool_id: str, parent: str | None = None) -> UserMessage:
    return UserMessage(content=[ToolResultBlock(tool_use_id=tool_id, content="ok")], parent_tool_use_id=parent)


def result(uuid: str) -> ResultMessage:
    return ResultMessage(subtype="success", duration_ms=1, duration_api_ms=1, is_error=False, num_turns=1,
                         session_id="sess-1", total_cost_usd=0.01, result="",
                         usage={"input_tokens": 9, "output_tokens": 5, "cache_read_input_tokens": 70},
                         user_message_uuid=uuid, user_message_uuids=[uuid])


class TempoTests(unittest.IsolatedAsyncioTestCase):
    def make(self) -> tuple[thinker.Thinker, FakeWs, thinker.Turn]:
        t = thinker.Thinker(thinker.Settings())
        t.ws = FakeWs()
        turn = thinker.Turn("turn-1", "Wie wird das Wetter morgen?", {})
        turn.prompt_uuid = "p1"
        turn.taken_in = True
        turn.done = asyncio.get_running_loop().create_future()
        t.main.current = turn
        return t, t.ws, turn

    async def feed(self, t: thinker.Thinker, *msgs) -> None:
        for m in msgs:
            await t.main.route(m)

    async def test_tools_before_the_first_text(self):
        t, ws, turn = self.make()
        await self.feed(
            t,
            # model call 1: a tool right away (no lead-in)
            message_start(10, 30_000, 0), block_start("tool_use"), tool_use("a", "mcp__archentic__now"),
            tool_result("a"),
            # model call 2: another tool; a sub-agent's call and result do not count
            message_start(20, 100, 30_000), block_start("tool_use"), tool_use("b", "WebSearch"),
            message_start(5, 5, 5, parent="b"), tool_use("x", "Bash", parent="b"), tool_result("x", parent="b"),
            tool_result("b"),
            # model call 3: the answer, then one more tool after the text
            message_start(30, 200, 30_100), block_start("text"), delta("Morgen wird es sonnig."), block_stop(),
            block_start("tool_use"), tool_use("c", "mcp__archentic__stage_show"), tool_result("c"),
            message_start(40, 50, 30_300), block_start("text"), delta(" Mehr auf dem Bildschirm."),
        )
        await self.feed(t, result("p1"))
        done = [m for m in ws.sent if m["type"] == "think_done"][-1]
        tempo = done["tempo"]
        self.assertEqual(tempo["model_calls_before_text"], 3)
        self.assertEqual(tempo["model_calls"], 4)
        self.assertEqual([x["tool"] for x in tempo["tools_before_text"]], ["mcp__archentic__now", "WebSearch"])
        self.assertTrue(all(isinstance(x["ms"], int) and x["ms"] >= 0 for x in tempo["tools_before_text"]))
        self.assertEqual(tempo["tools"], 3)
        self.assertEqual(tempo["first_call_tokens"], 30_010)
        self.assertEqual(tempo["context_tokens"], 30_390)
        self.assertIsInstance(tempo["first_text_ms"], int)
        self.assertGreaterEqual(tempo["total_ms"], tempo["first_text_ms"])
        # the session's size goes to the core too (step 7b: the last model call)
        self.assertEqual(done["usage"]["context_tokens"], 30_390)

    async def test_immediate_answer_and_a_tool_without_result(self):
        t, ws, turn = self.make()
        await self.feed(t, message_start(1, 2, 3), block_start("text"), delta("Es ist acht Uhr."), block_stop())
        self.assertEqual(turn.tempo()["model_calls_before_text"], 1)
        self.assertEqual(turn.tempo()["tools_before_text"], [])

        t, ws, turn = self.make()
        await self.feed(t, message_start(1, 2, 3), block_start("tool_use"), tool_use("a", "Bash"))
        tempo = turn.tempo()
        # no text at all: every model call so far; the tool has no duration yet
        self.assertEqual(tempo["model_calls_before_text"], 1)
        self.assertEqual(tempo["tools_before_text"], [{"tool": "Bash"}])
        self.assertNotIn("first_text_ms", tempo)

    async def test_no_usage_no_tokens(self):
        t, ws, turn = self.make()
        await self.feed(t, ev({"type": "message_start", "message": {}}), block_start("text"), delta("Hallo."),
                        block_stop())
        await self.feed(t, result("p1"))
        done = [m for m in ws.sent if m["type"] == "think_done"][-1]
        self.assertNotIn("context_tokens", done["tempo"])
        self.assertNotIn("context_tokens", done["usage"])
        self.assertEqual(done["tempo"]["model_calls_before_text"], 1)

    def test_call_tokens(self):
        self.assertEqual(thinker.call_tokens({"input_tokens": 1, "cache_creation_input_tokens": 2,
                                              "cache_read_input_tokens": 3}), 6)
        self.assertEqual(thinker.call_tokens({"input_tokens": 4}), 4)
        self.assertIsNone(thinker.call_tokens({}))
        self.assertIsNone(thinker.call_tokens(None))


class ContextInfoTests(unittest.IsolatedAsyncioTestCase):
    def test_prompt_sections_follow_the_prompt(self):
        main = thinker.prompt_sections("main")
        names = [x["name"] for x in main]
        self.assertEqual(names[0], "identity")
        self.assertIn("stage", names)
        self.assertNotIn("?", names)
        joined = sum(x["chars"] for x in main) + 2 * (len(main) - 1)
        self.assertEqual(joined, len(thinker.system_prompt("main")))
        self.assertEqual(thinker.prompt_sections("background")[-1]["name"], "background_lane")
        dream = thinker.prompt_sections("dream")
        self.assertEqual([x["name"] for x in dream], ["identity", "limits", "context", "dream_lane"])
        self.assertEqual(thinker.prompt_sections("main", "eigener Text"), [{"name": "custom", "chars": 12}])

    def test_frontmatter_description(self):
        self.assertEqual(thinker.frontmatter_description("---\nname: a\ndescription: Kurz und gut.\n---\nx"),
                         "Kurz und gut.")
        self.assertEqual(thinker.frontmatter_description("---\ndescription: >\n  eins\n  zwei\nname: a\n---\n"),
                         "eins zwei")
        self.assertEqual(thinker.frontmatter_description("---\ndescription: 'quoted'\n---\n"), "quoted")
        self.assertIsNone(thinker.frontmatter_description("no frontmatter"))
        self.assertIsNone(thinker.frontmatter_description("---\nname: a\n---\n"))

    def test_skill_infos(self):
        with tempfile.TemporaryDirectory() as d:
            home = Path(d) / "home"
            (home / ".claude/skills/morning").mkdir(parents=True)
            (home / ".claude/skills/morning/SKILL.md").write_text("---\nname: morning\ndescription: 12345\n---\n")
            plugin = Path(d) / "archy-plugin"
            (plugin / "skills/personas").mkdir(parents=True)
            (plugin / "skills/personas/SKILL.md").write_text("---\ndescription: Personas anlegen\n---\n")
            infos = thinker.skill_infos(["morning", "archy:personas", "init", "other:gone"],
                                        [{"name": "archy", "path": str(plugin)}], str(Path(d) / "cwd"), home)
        self.assertEqual(infos[0], {"name": "morning", "source": "user", "description_chars": 5})
        self.assertEqual(infos[1], {"name": "archy:personas", "source": "plugin:archy", "description_chars": 16})
        self.assertEqual(infos[2], {"name": "init", "source": "builtin"})
        self.assertEqual(infos[3], {"name": "other:gone", "source": "plugin"})

    def test_mcp_tool_counts(self):
        counts = thinker.mcp_tool_counts(["Bash", "mcp__archentic__now", "mcp__archentic__stage_show",
                                          "mcp__claude_ai_Claude_Docs__read"])
        self.assertEqual(counts, {"archentic": 2, "claude_ai_Claude_Docs": 1})
        self.assertEqual(thinker.mcp_key("claude.ai Claude Docs"), "claude_ai_Claude_Docs")

    async def test_the_file_holds_names_and_sizes_only(self):
        with tempfile.TemporaryDirectory() as d:
            t = thinker.Thinker(thinker.Settings())
            t.context_info_path = Path(d) / thinker.CONTEXT_INFO_FILE
            t.note_session_open(t.main)
            await t.main.route(SystemMessage(subtype="init", data={
                "session_id": "s1", "claude_code_version": "2.1.400", "cwd": d,
                "tools": ["Bash", "Read", "mcp__archentic__now", "mcp__archentic__stage_show",
                          "mcp__claude_ai_Claude_Docs__read"],
                "mcp_servers": [{"name": "archentic", "status": "connected", "source": "sdk"},
                                {"name": "claude.ai Claude Docs", "status": "connected"}],
                "skills": ["init"], "plugins": [], "agents": ["general-purpose"], "slash_commands": ["a", "b"]}))
            info = json.loads(t.context_info_path.read_text())
        self.assertEqual(info["lane"], "main")
        self.assertEqual(info["prompt"]["chars"], len(thinker.DEFAULT_SYSTEM_PROMPT))
        self.assertEqual(info["prompt"]["sections"][0]["name"], "identity")
        self.assertEqual(info["mcp_servers_configured"], [{"name": "archentic", "type": "http"}])
        self.assertIn("lane=main", info["mcp_url"])
        self.assertEqual(info["init"]["tools"], ["Bash", "Read"])
        self.assertEqual(info["init"]["mcp_servers"][0]["tools"], 2)
        self.assertEqual(info["init"]["mcp_servers"][1]["tools"], 1)
        self.assertEqual(info["init"]["skills"], [{"name": "init", "source": "builtin"}])
        self.assertEqual(info["init"]["slash_commands"], 2)
        self.assertIn("updated", info)

    async def test_turn_blocks_are_noted(self):
        t = thinker.Thinker(thinker.Settings())
        prompt, _ = thinker.turn_prompt(thinker.Turn("t", "Hallo", {"memory": "Kaffee schwarz.", "memory_rev": 1}),
                                        None)
        self.assertIn("<memory>", prompt)
        # what think() notes for a main turn
        import re
        blocks = {b: len(m.group(0)) for b in ("persona", "memory", "handover")
                  if (m := re.search(rf"<{b}>.*?</{b}>", prompt, re.S))}
        t.note_context(turn_blocks=blocks)
        self.assertEqual(list(t.context_info["turn_blocks"]), ["memory"])


if __name__ == "__main__":
    unittest.main()
