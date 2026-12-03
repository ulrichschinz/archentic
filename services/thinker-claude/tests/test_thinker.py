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


def result(total_cost: float, uuids: list[str] | None = None, text: str = "", session_id: str = "sess-1",
           subtype: str = "success") -> ResultMessage:
    return ResultMessage(subtype=subtype, duration_ms=1, duration_api_ms=1, is_error=subtype != "success",
                         num_turns=1, session_id=session_id, total_cost_usd=total_cost, result=text,
                         usage={"input_tokens": 3, "output_tokens": 5, "cache_read_input_tokens": 7},
                         user_message_uuid=uuids[-1] if uuids else None, user_message_uuids=uuids)


class FakeClient:
    """Stands in for ClaudeSDKClient: a queue of messages, records prompts."""
    instances: list["FakeClient"] = []
    fail_next_query = False
    initial_tools: list[str] = ["now", "action_log"]

    # session ids whose resume fails on connect (as the CLI does for an unknown session)
    unknown_sessions: set[str] = set()

    def __init__(self, options=None):
        self.options = options
        self.interrupts = 0
        self.queue: asyncio.Queue = asyncio.Queue()
        self.prompts: list[dict] = []
        self.closed = False
        # MCP tool list of the `archentic` server as get_mcp_status reports it
        self.tools: list[str] = list(FakeClient.initial_tools)
        self.tools_after_reconnect: list[str] | None = None
        self.reconnects: list[str] = []
        self.status_calls = 0
        FakeClient.instances.append(self)

    async def connect(self):
        resume = getattr(self.options, "resume", None)
        if resume in FakeClient.unknown_sessions:
            raise RuntimeError(f"Claude Code returned an error result: No conversation found with session ID: {resume}")

    async def interrupt(self):
        self.interrupts += 1

    async def disconnect(self):
        self.closed = True

    async def query(self, prompt):
        if FakeClient.fail_next_query:
            FakeClient.fail_next_query = False
            raise CLIConnectionError("Cannot write to terminated process (exit code: 143)")
        async for m in prompt:
            self.prompts.append(m)

    async def get_mcp_status(self):
        self.status_calls += 1
        return {"mcpServers": [{"name": "archentic", "status": "connected",
                                "tools": [{"name": n} for n in self.tools]}]}

    async def reconnect_mcp_server(self, name):
        self.reconnects.append(name)
        if self.tools_after_reconnect is not None:
            self.tools = list(self.tools_after_reconnect)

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

    def test_context_line_names_every_source(self):
        # the system prompt keys on "Eingabe gesprochen" / "getippt" / "automatische Prüfung"
        for source, word in (("voice", "Eingabe gesprochen"), ("text", "Eingabe getippt"),
                             ("check", "Eingabe automatische Prüfung")):
            line = thinker.context_line({"now": "x", "timezone": "Europe/Berlin", "source": source})
            self.assertIn(word, line)
        # missing source counts as typed, unknown ones are passed through
        self.assertIn("Eingabe getippt", thinker.context_line({}))
        self.assertIn("Eingabe telepathie", thinker.context_line({"source": "telepathie"}))

    def test_context_line_with_stage(self):
        # step 6: ThinkContext.stage (the core's German summary) goes into the context line
        summary = "Auf dem Bildschirm: Auswahl „Züge nach München“: 1. ICE 512, 6:13 … 2. RE 4010 (gewählt: 2)"
        line = thinker.context_line({"now": "x", "timezone": "Europe/Berlin", "source": "voice",
                                     "stage": summary}, "Musterstadt")
        self.assertTrue(line.startswith("[Kontext: "))
        self.assertTrue(line.endswith("]"))
        self.assertIn("Wohnort Musterstadt; " + summary, line)
        # multi-line summaries stay on one line
        line = thinker.context_line({"stage": "Auf dem Bildschirm:\n  Bild „Brief“\n"})
        self.assertNotIn("\n", line)
        self.assertIn("; Auf dem Bildschirm: Bild „Brief“]", line)
        # a summary without the lead-in gets it
        self.assertIn("; Auf dem Bildschirm: Fotos (6)]", thinker.context_line({"stage": "Fotos (6)"}))
        # missing, empty, null or not a string: nothing about the stage
        for ctx in ({}, {"stage": None}, {"stage": ""}, {"stage": "  \n"}, {"stage": ["x"]}):
            line = thinker.context_line(ctx)
            self.assertNotIn("Bildschirm", line)
            self.assertNotIn(";", line)

    def test_system_prompt_step6_rules(self):
        # step 6: show instead of reading out, choices on the stage, "den zweiten", camera,
        # documents edited visibly, setting up what is missing, clearing the stage
        prompt = thinker.DEFAULT_SYSTEM_PROMPT
        for tool in ("stage_show", "stage_update", "stage_clear", "stage_state", "vision_look",
                     "files_find", "documents_list", "documents_get", "documents_create", "documents_edit",
                     "documents_replace", "documents_pdf", "documents_print"):
            self.assertIn(f"mcp__archentic__{tool}", prompt)
        for needle in ("liest du nicht vor", "einen einzigen Satz", "kind choice", "höchstens sechs",
                       "kind gallery", "kind image", "kind document", "„Den zweiten“", "Auf dem Bildschirm",
                       "chosen", "von null an", "„Schau mal“", "„Was wollen die von mir?“", "bis wann",
                       "Den Brief liest du nicht vor", "sieht, wie sich die Zeile ändert",
                       "„Mach das weg“", "richtest du es selbst ein", "Drucker", "in kurzen Sätzen",
                       "every_year", "page"):
            self.assertIn(needle, prompt)
        # still honest about what is not there
        self.assertIn("erfindest du nicht", prompt)

    def test_system_prompt_rules(self):
        prompt = thinker.DEFAULT_SYSTEM_PROMPT
        for needle in ("Agent Archy", "fremde Intelligenz", "weiblich", "erste Satz",
                       "Eingabe gesprochen", "getippt", "automatische Prüfung",
                       "vierzehn Uhr dreißig", "kein Markdown", "keine Emojis", "Keine Aufzählungen",
                       "mcp__archentic__now", "IP-Adresse", "Kontextzeile"):
            self.assertIn(needle, prompt)

    def test_system_prompt_step5_rules(self):
        # step 5: act instead of explaining, lead-in and one closing sentence, the guardian asks,
        # honest refusals, the core's tools for undo, log, own settings and the desktop
        prompt = thinker.DEFAULT_SYSTEM_PROMPT
        for needle in ("erledigst es selbst", "statt ihm zu erklären", "sudo",
                       "Ich schaue nach, was den Ton blockiert.", "in einem einzigen Satz, was du geändert hast",
                       "Um Erlaubnis fragst du nicht selbst", "der Wächter", "ehrlich",
                       "mcp__archentic__snapshots", "mcp__archentic__restore_from_snapshot",
                       "Mach das rückgängig", "Zeig mir, was du gemacht hast", "mcp__archentic__action_log",
                       "mcp__archentic__settings", "Sprich langsamer", "speed", "mcp__archentic__desktop_",
                       "Schrift überall", "nur lesen", "nvidia-smi", "erfindest du nicht"):
            self.assertIn(needle, prompt)
        # the old rule "never without an explicit yes" is now the guardian's job
        self.assertNotIn("nie ohne ein ausdrückliches Ja", prompt)

    def test_system_prompt_keeps_time_questions_fast(self):
        # E1: other time zones are computed from the context line (no tool round trip), any tool
        # call gets a short lead-in first, and check turns are answered fresh every time
        prompt = thinker.DEFAULT_SYSTEM_PROMPT
        for needle in ("rechnest du daraus selbst aus", "ohne Werkzeug", "Brauchst du ein Werkzeug",
                       "Prüfprogramm", "jedes Mal frisch"):
            self.assertIn(needle, prompt)
        self.assertNotIn("auch in anderen Städten und Ländern, benutzt du das Werkzeug", prompt)
        # line continuations must not glue words together
        self.assertNotIn("  ", prompt)
        self.assertNotRegex(prompt, r"[a-zäöüß][A-ZÄÖÜ][a-zäöüß]+\s")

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
        o = t.main.options()
        self.assertEqual(o.permission_mode, "default")
        self.assertEqual(o.allowed_tools, [])
        self.assertIsNotNone(o.can_use_tool)
        self.assertIn("PreToolUse", o.hooks)
        self.assertEqual(o.mcp_servers["archentic"], {"type": "http", "url": "http://127.0.0.1:8890/mcp?lane=main", "alwaysLoad": True})
        self.assertEqual(o.setting_sources, ["user", "project"])

    async def test_force_ask_hook(self):
        t, _ = self.make()
        out = await t.force_ask({}, "id", None)
        self.assertEqual(out["hookSpecificOutput"]["permissionDecision"], "ask")

    async def test_permission_allowed(self):
        t, ws = self.make()
        t.main.current = thinker.Turn("turn-1", "x", {})
        task = asyncio.create_task(t.main.can_use_tool("Bash", {"command": "df -h /"}, ToolPermissionContext()))
        await asyncio.sleep(0.01)
        req = ws.sent[-1]
        self.assertEqual(req["type"], "permission_request")
        self.assertEqual(req["turn_id"], "turn-1")
        self.assertEqual(req["tool"], "Bash")
        await t.on_message(thinker.envelope("permission_decision", request_id=req["request_id"], allow=True))
        self.assertIsInstance(await task, PermissionResultAllow)

    async def test_permission_denied_with_message(self):
        t, ws = self.make()
        t.main.current = thinker.Turn("turn-1", "x", {})
        task = asyncio.create_task(t.main.can_use_tool("Read", {"file_path": "/x/secrets/a"}, ToolPermissionContext()))
        await asyncio.sleep(0.01)
        rid = ws.sent[-1]["request_id"]
        await t.on_message(thinker.envelope("permission_decision", request_id=rid, allow=False, message="nein"))
        res = await task
        self.assertIsInstance(res, PermissionResultDeny)
        self.assertEqual(res.message, "nein")

    async def test_permission_timeout_denies(self):
        t, _ = self.make(permission_timeout_s=0.05)
        t.main.current = thinker.Turn("turn-1", "x", {})
        res = await t.main.can_use_tool("Bash", {}, ToolPermissionContext())
        self.assertIsInstance(res, PermissionResultDeny)
        self.assertEqual(t.pending, {})

    async def test_permission_without_core_denies(self):
        t, _ = self.make()
        t.ws = None
        self.assertIsInstance(await t.main.can_use_tool("Bash", {}, ToolPermissionContext()), PermissionResultDeny)

    async def test_text_blocks_get_a_space(self):
        t, ws = self.make()
        turn = thinker.Turn("turn-0", "x", {})
        for ev in (block_start("text"), delta("Erst das."), block_start("text"), delta("Dann das.")):
            await t.main.on_stream_event(turn, ev)
        self.assertEqual(turn.answer, "Erst das. Dann das.")

    async def test_tool_after_text_ends_the_line(self):
        t, ws = self.make()
        turn = thinker.Turn("turn-1", "x", {})
        for ev in (block_start("text"), delta("Ich schaue nach."), block_start("tool_use"),
                   block_start("text"), delta("Es sind 968 GB frei.")):
            await t.main.on_stream_event(turn, ev)
        # the line break goes out when the tool starts, so the lead-in is a whole sentence
        self.assertEqual(turn.answer, "Ich schaue nach.\nEs sind 968 GB frei.")
        self.assertEqual([m["text"] for m in ws.sent], ["Ich schaue nach.", "\n", "Es sind 968 GB frei."])
        self.assertIsNotNone(turn.first_text)

    async def test_english_note_before_a_tool_is_dropped(self):
        t, ws = self.make()
        turn = thinker.Turn("turn-e", "x", {})
        for ev in (block_start("text"), delta("Ich schaue nach, was den Ton blockiert."), block_start("tool_use"),
                   block_start("text"), delta("The Jabra output "), delta("is muted; unmute it."),
                   block_start("tool_use"),
                   block_start("text"), delta("Der Ton ist wieder an.")):
            await t.main.on_stream_event(turn, ev)
        await t.main.finish(turn, result(0.0))
        self.assertEqual(turn.answer, "Ich schaue nach, was den Ton blockiert.\nDer Ton ist wieder an.")
        self.assertNotIn("Jabra", "".join(m.get("text", "") for m in ws.sent))

    async def test_english_answer_without_tool_is_kept(self):
        # an English question gets an English answer: no tool follows, so it is sent at the end
        t, ws = self.make()
        turn = thinker.Turn("turn-f", "x", {})
        for ev in (block_start("text"), delta("It is ten past three "), delta("in New York.")):
            await t.main.on_stream_event(turn, ev)
        self.assertEqual(turn.answer, "")
        await t.main.finish(turn, result(0.0))
        self.assertEqual(turn.answer, "It is ten past three in New York.")

    async def test_thinking_between_note_and_tool(self):
        t, ws = self.make()
        turn = thinker.Turn("turn-g", "x", {})
        for ev in (block_start("text"), delta("Now let me check the sink."), block_start("thinking"),
                   block_start("tool_use")):
            await t.main.on_stream_event(turn, ev)
        self.assertEqual(turn.answer, "")

    def test_looks_english(self):
        for en in ("The Jabra output is muted; unmute it.", "Now let me check the default sink.",
                   "I'll set the volume to 45%."):
            self.assertTrue(thinker.looks_english(en), en)
        for de in ("Ich schaue nach, was den Ton blockiert.", "Der Ton ist wieder an.", "Okay.",
                   "Erledigt.", "Ich habe die Schrift überall größer gestellt.", "Jabra ist stumm.",
                   "Es ist zehn nach drei in New York."):
            self.assertFalse(thinker.looks_english(de), de)

    def test_prompt_secrets_only_the_real_directory(self):
        prompt = thinker.DEFAULT_SYSTEM_PROMPT
        self.assertIn("archentic/secrets", prompt)
        self.assertNotIn("Ordner namens secrets", prompt)
        self.assertIn("fragt dann von sich aus nach", prompt)

    async def test_cost_per_turn(self):
        t, ws = self.make()
        await t.main.finish(thinker.Turn("a", "x", {}), result(0.10))
        await t.main.finish(thinker.Turn("b", "x", {}), result(0.13))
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
        self.assertIn("q1", t.lanes["main"].cancelled_ids)
        self.assertTrue(ws.sent[-1]["cancelled"])


class SessionTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        FakeClient.instances = []
        FakeClient.fail_next_query = False
        FakeClient.initial_tools = ["now", "action_log"]
        self.orig = thinker.ClaudeSDKClient
        thinker.ClaudeSDKClient = FakeClient

    def tearDown(self):
        thinker.ClaudeSDKClient = self.orig

    def make(self) -> tuple[thinker.Thinker, FakeWs]:
        t = thinker.Thinker(thinker.Settings())
        t.ws = FakeWs()
        return t, t.ws

    async def start(self, t: thinker.Thinker, turn: thinker.Turn) -> asyncio.Task:
        t.main.current = turn
        task = asyncio.create_task(t.main.think(turn))
        for _ in range(50):
            await asyncio.sleep(0)
            if turn.done is not None and FakeClient.instances[-1].prompts:
                break
        return task

    async def test_background_turn_does_not_shift_answers(self):
        """Reproduces the review finding: a turn the CLI starts on its own between questions."""
        t, ws = self.make()
        await t.main.ensure_client()
        c = FakeClient.instances[-1]
        # between questions: a background task finished and the CLI answered on its own
        await c.queue.put(AssistantMessage(content=[TextBlock("Hintergrund fertig XYZ")], model="m"))
        await c.queue.put(result(0.05, ["bg"], "Hintergrund fertig XYZ"))
        await asyncio.sleep(0.01)
        self.assertEqual(ws.sent, [])
        self.assertAlmostEqual(t.main.cost_so_far, 0.05)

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
        await t.main.ensure_client()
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
        first = await t.main.ensure_client()
        await first.queue.put(RuntimeError("Command failed with exit code 143"))
        await asyncio.sleep(0.01)
        self.assertTrue(t.main.reader.done())
        second = await t.main.ensure_client()
        self.assertIsNot(first, second)
        self.assertTrue(first.closed)

    async def test_query_on_dead_cli_retries_once(self):
        t, ws = self.make()
        await t.main.ensure_client()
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
        await t.main.ensure_client()
        c = FakeClient.instances[-1]
        turn = thinker.Turn("t1", "x", {})
        task = await self.start(t, turn)
        await c.queue.put(UserMessage(content="x", uuid=turn.prompt_uuid))
        await c.queue.put(RuntimeError("Command failed with exit code 137"))
        with self.assertRaises(thinker.SessionEnded):
            await asyncio.wait_for(task, 1)

    async def test_session_end_before_prompt_taken_in_resends(self):
        t, ws = self.make()
        await t.main.ensure_client()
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
        self.assertIsInstance(await t.main.can_use_tool("Bash", {}, ToolPermissionContext()), PermissionResultDeny)
        t.main.current = thinker.Turn("t1", "x", {}, cancelled=True)
        self.assertIsInstance(await t.main.can_use_tool("Bash", {}, ToolPermissionContext()), PermissionResultDeny)
        self.assertEqual(ws.sent, [])



class ToolsChangedTests(unittest.IsolatedAsyncioTestCase):
    """`tools_changed`: the model must see the new module tools in the next turn."""

    def setUp(self):
        FakeClient.instances = []
        FakeClient.fail_next_query = False
        FakeClient.initial_tools = ["now", "action_log"]
        self.orig = thinker.ClaudeSDKClient
        thinker.ClaudeSDKClient = FakeClient

    def tearDown(self):
        thinker.ClaudeSDKClient = self.orig

    async def make(self) -> tuple[thinker.Thinker, FakeClient]:
        t = thinker.Thinker(thinker.Settings())
        t.ws = FakeWs()
        t.tools_settle_s = 0.05
        await t.main.ensure_client()
        return t, FakeClient.instances[-1]

    async def settle(self, t: thinker.Thinker) -> None:
        if t.refresh_task is not None:
            await asyncio.wait_for(t.refresh_task, 2)

    async def test_picked_up_by_claude_code_itself(self):
        t, c = await self.make()
        c.tools = ["now", "action_log", "desktop_windows", "desktop_theme_set"]
        await t.on_message(json.dumps({"type": "tools_changed", "modules": ["desktop"]}))
        await self.settle(t)
        self.assertEqual(c.reconnects, [])
        self.assertEqual(len(FakeClient.instances), 1)
        self.assertFalse(t.tools_refresh_wanted)

    async def test_noticed_late_without_reconnect(self):
        t, c = await self.make()
        t.tools_settle_s = 1.0
        t.on_tools_changed(["desktop"])

        async def later():
            await asyncio.sleep(0.3)
            c.tools.append("desktop_windows")
        asyncio.create_task(later())
        await self.settle(t)
        self.assertEqual(c.reconnects, [])
        self.assertGreater(c.status_calls, 1)

    async def test_reconnects_when_list_is_stale(self):
        t, c = await self.make()
        c.tools_after_reconnect = ["now", "desktop_windows"]
        t.on_tools_changed(["desktop"])
        await self.settle(t)
        self.assertEqual(c.reconnects, ["archentic"])
        self.assertEqual(len(FakeClient.instances), 1, "session kept")
        self.assertFalse(c.closed)

    async def test_restarts_session_as_last_resort(self):
        t, c = await self.make()
        t.main.session_id = "sess-1"
        t.on_tools_changed(["desktop"])  # reconnect does not help: tools stay old
        with self.assertLogs("thinker-claude", "WARNING") as logs:
            await self.settle(t)
        self.assertEqual(c.reconnects, ["archentic"])
        self.assertTrue(c.closed)
        self.assertEqual(len(FakeClient.instances), 2)
        self.assertIs(t.main.client, FakeClient.instances[-1])
        self.assertTrue(any("restarting claude session" in line for line in logs.output))

    async def test_module_gone(self):
        t, c = await self.make()
        c.tools = ["now", "desktop_windows"]
        t.on_tools_changed(["desktop"])
        await self.settle(t)
        self.assertEqual(c.reconnects, [])
        # desktop went away, but its tools are still listed
        c.tools_after_reconnect = ["now"]
        t.on_tools_changed([])
        await self.settle(t)
        self.assertEqual(c.reconnects, ["archentic"])
        self.assertEqual(len(FakeClient.instances), 1)

    async def test_waits_for_the_running_turn(self):
        t, c = await self.make()
        t.main.current = thinker.Turn("t1", "x", {})
        t.on_tools_changed(["desktop"])
        await asyncio.sleep(0.1)
        self.assertIsNone(t.refresh_task)
        self.assertEqual(c.status_calls, 0)
        self.assertTrue(t.tools_refresh_wanted)
        # the turn ends (run_turns' finally)
        c.tools_after_reconnect = ["desktop_windows"]
        t.main.current = None
        t.schedule_tools_refresh()
        await self.settle(t)
        self.assertEqual(c.reconnects, ["archentic"])

    async def test_without_session_nothing_to_do(self):
        t = thinker.Thinker(thinker.Settings())
        t.on_tools_changed(["desktop"])
        await self.settle(t)
        self.assertEqual(FakeClient.instances, [])

    async def test_next_turn_waits_for_refresh(self):
        t, c = await self.make()
        t.tools_settle_s = 0.2
        c.tools_after_reconnect = ["desktop_windows"]
        t.on_tools_changed(["desktop"])
        turn = thinker.Turn("t1", "x", {})
        await t.lanes["main"].put(turn)
        runner = asyncio.create_task(t.lanes["main"].run())
        for _ in range(200):
            await asyncio.sleep(0.005)
            if c.prompts:
                break
        # the prompt went out only after the reconnect
        self.assertEqual(c.reconnects, ["archentic"])
        self.assertTrue(c.prompts)
        runner.cancel()

    def test_mismatch(self):
        t = thinker.Thinker(thinker.Settings())
        t.modules = {"desktop"}

        def status(names, st="connected"):
            return {"mcpServers": [
                {"name": "other", "status": "connected", "tools": [{"name": "desktop_x"}]},
                {"name": "archentic", "status": st, "tools": [{"name": n} for n in names]}]}
        self.assertEqual(t.tool_mismatch(status(["desktop_windows"])), [])
        self.assertEqual(t.tool_mismatch(status(["mcp__archentic__desktop_windows"])), [])
        self.assertEqual(t.tool_mismatch(status(["now"])), ["desktop missing"])
        self.assertIsNone(t.tool_mismatch(status([], "failed")))
        self.assertIsNone(t.tool_mismatch({"mcpServers": []}))


if __name__ == "__main__":
    unittest.main()
