"""Offline tests for thinker-claude (no Claude, no network).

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
    CLIConnectionError,
    PermissionResultAllow,
    PermissionResultDeny,
    ResultMessage,
    TextBlock,
    ToolPermissionContext,
    UserMessage,
)
from claude_agent_sdk.types import StreamEvent  # noqa: E402


class FakeWs:
    def __init__(self):
        self.sent: list[dict] = []

    async def send(self, raw: str) -> None:
        self.sent.append(json.loads(raw))


def delta(text: str) -> StreamEvent:
    return StreamEvent(uuid="u", session_id="s",
                       event={"type": "content_block_delta", "delta": {"type": "text_delta", "text": text}})


def block_start(kind: str) -> StreamEvent:
    return StreamEvent(uuid="u", session_id="s", event={"type": "content_block_start", "content_block": {"type": kind}})


def result(total_cost: float, uuids: list[str] | None = None, text: str = "") -> ResultMessage:
    return ResultMessage(subtype="success", duration_ms=1, duration_api_ms=1, is_error=False, num_turns=1,
                         session_id="sess-1", total_cost_usd=total_cost, result=text,
                         usage={"input_tokens": 3, "output_tokens": 5, "cache_read_input_tokens": 7},
                         user_message_uuid=uuids[-1] if uuids else None, user_message_uuids=uuids)


class FakeClient:
    """Stands in for ClaudeSDKClient: a queue of messages, records prompts."""
    instances: list["FakeClient"] = []
    fail_next_query = False

    def __init__(self, options=None):
        self.queue: asyncio.Queue = asyncio.Queue()
        self.prompts: list[dict] = []
        self.closed = False
        FakeClient.instances.append(self)

    async def connect(self):
        pass

    async def disconnect(self):
        self.closed = True

    async def query(self, prompt):
        if FakeClient.fail_next_query:
            FakeClient.fail_next_query = False
            raise CLIConnectionError("Cannot write to terminated process (exit code: 143)")
        async for m in prompt:
            self.prompts.append(m)

    async def receive_messages(self):
        while True:
            m = await self.queue.get()
            if isinstance(m, Exception):
                raise m
            if m is None:
                return
            yield m


class ThinkerTests(unittest.IsolatedAsyncioTestCase):
    def make(self, **settings) -> tuple[thinker.Thinker, FakeWs]:
        t = thinker.Thinker(thinker.Settings(**settings))
        ws = FakeWs()
        t.ws = ws
        return t, ws

    def test_envelope(self):
        msg = json.loads(thinker.envelope("hello", role="thinker", name="thinker-claude"))
        self.assertEqual(msg["v"], 0)
        self.assertEqual(msg["type"], "hello")
        self.assertIsInstance(msg["ts_ms"], int)

    def test_context_line(self):
        line = thinker.context_line({"now": "2026-12-01T19:40:00+01:00", "timezone": "Europe/Berlin",
                                     "source": "voice"})
        self.assertIn("2026-12-01T19:40:00+01:00", line)
        self.assertIn("Europe/Berlin", line)
        self.assertIn("gesprochen", line)
        self.assertNotIn("Wohnort", line)
        line = thinker.context_line({"timezone": "Europe/Berlin"}, "Musterstadt")
        self.assertIn("Wohnort Musterstadt", line)

    def test_example_settings_parse(self):
        # every key of the example file must be a known setting (a table after a key would swallow it)
        data = thinker.tomllib.loads((Path(thinker.__file__).parent / "thinker-claude.example.toml").read_text())
        for key in data:
            self.assertTrue(hasattr(thinker.Settings(), key), key)

    def test_settings_file(self):
        with tempfile.TemporaryDirectory() as d:
            p = Path(d) / "thinker-claude.toml"
            p.write_text('model = "claude-test"\ncwd = "~"\nunknown_key = 1\n')
            s = thinker.Settings.load(p)
        self.assertEqual(s.model, "claude-test")
        self.assertEqual(s.cwd, str(Path.home()))
        self.assertTrue(s.gate_all_tools)

    def test_missing_settings_file(self):
        s = thinker.Settings.load(Path("/nonexistent/thinker-claude.toml"))
        self.assertEqual(s.model, "claude-opus-5-5")

    def test_options_route_tools_to_can_use_tool(self):
        t, _ = self.make()
        o = t.options()
        self.assertEqual(o.permission_mode, "default")
        self.assertEqual(o.allowed_tools, [])
        self.assertIsNotNone(o.can_use_tool)
        self.assertIn("PreToolUse", o.hooks)
        self.assertEqual(o.mcp_servers["archentic"], {"type": "http", "url": "http://127.0.0.1:8890/mcp", "alwaysLoad": True})
        self.assertEqual(o.setting_sources, ["user", "project"])

    async def test_force_ask_hook(self):
        t, _ = self.make()
        out = await t.force_ask({}, "id", None)
        self.assertEqual(out["hookSpecificOutput"]["permissionDecision"], "ask")

    async def test_permission_allowed(self):
        t, ws = self.make()
        t.current = thinker.Turn("turn-1", "x", {})
        task = asyncio.create_task(t.can_use_tool("Bash", {"command": "df -h /"}, ToolPermissionContext()))
        await asyncio.sleep(0.01)
        req = ws.sent[-1]
        self.assertEqual(req["type"], "permission_request")
        self.assertEqual(req["turn_id"], "turn-1")
        self.assertEqual(req["tool"], "Bash")
        await t.on_message(thinker.envelope("permission_decision", request_id=req["request_id"], allow=True))
        self.assertIsInstance(await task, PermissionResultAllow)

    async def test_permission_denied_with_message(self):
        t, ws = self.make()
        t.current = thinker.Turn("turn-1", "x", {})
        task = asyncio.create_task(t.can_use_tool("Read", {"file_path": "/x/secrets/a"}, ToolPermissionContext()))
        await asyncio.sleep(0.01)
        rid = ws.sent[-1]["request_id"]
        await t.on_message(thinker.envelope("permission_decision", request_id=rid, allow=False, message="nein"))
        res = await task
        self.assertIsInstance(res, PermissionResultDeny)
        self.assertEqual(res.message, "nein")

    async def test_permission_timeout_denies(self):
        t, _ = self.make(permission_timeout_s=0.05)
        t.current = thinker.Turn("turn-1", "x", {})
        res = await t.can_use_tool("Bash", {}, ToolPermissionContext())
        self.assertIsInstance(res, PermissionResultDeny)
        self.assertEqual(t.pending, {})

    async def test_permission_without_core_denies(self):
        t, _ = self.make()
        t.ws = None
        self.assertIsInstance(await t.can_use_tool("Bash", {}, ToolPermissionContext()), PermissionResultDeny)

    async def test_text_blocks_get_a_space(self):
        t, ws = self.make()
        turn = thinker.Turn("turn-1", "x", {})
        for ev in (block_start("text"), delta("Ich schaue nach."), block_start("tool_use"),
                   block_start("text"), delta("Es sind 968 GB frei.")):
            await t.on_stream_event(turn, ev)
        self.assertEqual(turn.answer, "Ich schaue nach. Es sind 968 GB frei.")
        self.assertEqual([m["type"] for m in ws.sent], ["think_delta", "think_delta"])
        self.assertIsNotNone(turn.first_text)

    async def test_cost_per_turn(self):
        t, ws = self.make()
        await t.finish(thinker.Turn("a", "x", {}), result(0.10))
        await t.finish(thinker.Turn("b", "x", {}), result(0.13))
        done = [m for m in ws.sent if m["type"] == "think_done"]
        self.assertAlmostEqual(done[0]["cost_usd"], 0.10)
        self.assertAlmostEqual(done[1]["cost_usd"], 0.03)
        self.assertEqual(done[1]["usage"], {"input_tokens": 3, "output_tokens": 5, "cache_read_tokens": 7})
        self.assertEqual(done[1]["session_id"], "sess-1")
        self.assertFalse(done[1]["cancelled"])

    async def test_interrupt_queued_turn(self):
        t, ws = self.make()
        await t.on_message(thinker.envelope("think", turn_id="q1", text="x", context={}))
        await t.interrupt("q1")
        self.assertIn("q1", t.cancelled_ids)
        self.assertTrue(ws.sent[-1]["cancelled"])


class SessionTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        FakeClient.instances = []
        FakeClient.fail_next_query = False
        self.orig = thinker.ClaudeSDKClient
        thinker.ClaudeSDKClient = FakeClient

    def tearDown(self):
        thinker.ClaudeSDKClient = self.orig

    def make(self) -> tuple[thinker.Thinker, FakeWs]:
        t = thinker.Thinker(thinker.Settings())
        t.ws = FakeWs()
        return t, t.ws

    async def start(self, t: thinker.Thinker, turn: thinker.Turn) -> asyncio.Task:
        t.current = turn
        task = asyncio.create_task(t.think(turn))
        for _ in range(50):
            await asyncio.sleep(0)
            if turn.done is not None and FakeClient.instances[-1].prompts:
                break
        return task

    async def test_background_turn_does_not_shift_answers(self):
        """Reproduces the review finding: a turn the CLI starts on its own between questions."""
        t, ws = self.make()
        await t.ensure_client()
        c = FakeClient.instances[-1]
        # between questions: a background task finished and the CLI answered on its own
        await c.queue.put(AssistantMessage(content=[TextBlock("Hintergrund fertig XYZ")], model="m"))
        await c.queue.put(result(0.05, ["bg"], "Hintergrund fertig XYZ"))
        await asyncio.sleep(0.01)
        self.assertEqual(ws.sent, [])
        self.assertAlmostEqual(t.cost_so_far, 0.05)

        turn = thinker.Turn("t1", "Hauptstadt von Frankreich?", {})
        task = await self.start(t, turn)
        prompt_uuid = c.prompts[-1]["uuid"]
        self.assertEqual(turn.prompt_uuid, prompt_uuid)
        # output before the CLI took our prompt in belongs to someone else
        await c.queue.put(delta("fremd"))
        await c.queue.put(UserMessage(content="…", uuid=prompt_uuid))
        await c.queue.put(delta("Paris"))
        await c.queue.put(result(0.08, [prompt_uuid]))
        await asyncio.wait_for(task, 1)
        self.assertEqual(turn.answer, "Paris")
        done = [m for m in ws.sent if m["type"] == "think_done"]
        self.assertEqual(len(done), 1)
        self.assertEqual(done[0]["turn_id"], "t1")
        self.assertAlmostEqual(done[0]["cost_usd"], 0.03)

    async def test_result_of_other_prompt_does_not_finish_turn(self):
        t, ws = self.make()
        await t.ensure_client()
        c = FakeClient.instances[-1]
        turn = thinker.Turn("t1", "x", {})
        task = await self.start(t, turn)
        await c.queue.put(result(0.01, ["someone-else"]))
        await asyncio.sleep(0.01)
        self.assertFalse(task.done())
        await c.queue.put(UserMessage(content="x", uuid=turn.prompt_uuid))
        await c.queue.put(result(0.02, []))  # interrupted turn: empty uuid list, prompt taken in
        await asyncio.wait_for(task, 1)

    async def test_reconnects_when_cli_died_while_idle(self):
        t, ws = self.make()
        first = await t.ensure_client()
        await first.queue.put(RuntimeError("Command failed with exit code 143"))
        await asyncio.sleep(0.01)
        self.assertTrue(t.reader.done())
        second = await t.ensure_client()
        self.assertIsNot(first, second)
        self.assertTrue(first.closed)

    async def test_query_on_dead_cli_retries_once(self):
        t, ws = self.make()
        await t.ensure_client()
        FakeClient.fail_next_query = True
        turn = thinker.Turn("t1", "x", {})
        task = await self.start(t, turn)
        self.assertEqual(len(FakeClient.instances), 2)
        c = FakeClient.instances[-1]
        await c.queue.put(UserMessage(content="x", uuid=turn.prompt_uuid))
        await c.queue.put(delta("acht"))
        await c.queue.put(result(0.01, [turn.prompt_uuid]))
        await asyncio.wait_for(task, 1)
        self.assertEqual(turn.answer, "acht")
        self.assertFalse(any(m["type"] == "think_error" for m in ws.sent))

    async def test_session_end_fails_running_turn(self):
        t, ws = self.make()
        await t.ensure_client()
        c = FakeClient.instances[-1]
        turn = thinker.Turn("t1", "x", {})
        task = await self.start(t, turn)
        await c.queue.put(UserMessage(content="x", uuid=turn.prompt_uuid))
        await c.queue.put(RuntimeError("Command failed with exit code 137"))
        with self.assertRaises(thinker.SessionEnded):
            await asyncio.wait_for(task, 1)

    async def test_session_end_before_prompt_taken_in_resends(self):
        t, ws = self.make()
        await t.ensure_client()
        c = FakeClient.instances[-1]
        turn = thinker.Turn("t1", "x", {})
        task = await self.start(t, turn)
        await c.queue.put(RuntimeError("Command failed with exit code 143"))
        for _ in range(50):
            await asyncio.sleep(0.001)
            if len(FakeClient.instances) == 2 and FakeClient.instances[-1].prompts:
                break
        c2 = FakeClient.instances[-1]
        self.assertIsNot(c, c2)
        self.assertEqual(c2.prompts[-1]["uuid"], turn.prompt_uuid)
        await c2.queue.put(UserMessage(content="x", uuid=turn.prompt_uuid))
        await c2.queue.put(result(0.01, [turn.prompt_uuid]))
        await asyncio.wait_for(task, 1)

    async def test_permission_outside_a_question_is_denied(self):
        t, ws = self.make()
        self.assertIsInstance(await t.can_use_tool("Bash", {}, ToolPermissionContext()), PermissionResultDeny)
        t.current = thinker.Turn("t1", "x", {}, cancelled=True)
        self.assertIsInstance(await t.can_use_tool("Bash", {}, ToolPermissionContext()), PermissionResultDeny)
        self.assertEqual(ws.sent, [])


if __name__ == "__main__":
    unittest.main()
