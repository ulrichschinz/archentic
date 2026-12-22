"""Offline tests for thinker-claude (no Claude, no network).

    uv run python -m unittest discover -s tests -v
"""
import asyncio
import json
import shlex
import subprocess
import os
import sys
import tempfile
import unittest
from unittest import mock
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
    ToolUseBlock,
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


def with_skills(prompt: str | None = None) -> str:
    """Everything Agent Archy can read in a conversation: the main prompt plus every skill of her
    plugin (tempo part D moved rarely needed instructions there), whitespace collapsed so that a
    phrase wrapped in a SKILL.md still matches."""
    parts = [prompt if prompt is not None else thinker.DEFAULT_SYSTEM_PROMPT]
    parts += [thinker.skill_text(n) for n in thinker.skill_names()]
    return " ".join("\n\n".join(parts).split())


def block_start(kind: str) -> StreamEvent:
    return StreamEvent(uuid="u", session_id="s", event={"type": "content_block_start", "content_block": {"type": kind}})


def block_stop() -> StreamEvent:
    return StreamEvent(uuid="u", session_id="s", event={"type": "content_block_stop"})


def event(ev: dict) -> StreamEvent:
    return StreamEvent(uuid="u", session_id="s", event=ev)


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
        # (tempo part D: the details live in the skills stage, photos and documents)
        prompt = thinker.DEFAULT_SYSTEM_PROMPT
        everything = with_skills()
        for tool in ("stage_show", "stage_update", "stage_clear", "vision_look"):
            self.assertIn(f"mcp__archentic__{tool}", prompt)
        for tool in ("stage_state", "files_find", "documents_list", "documents_get", "documents_create",
                     "documents_edit", "documents_replace", "documents_pdf", "documents_print"):
            self.assertIn(f"mcp__archentic__{tool}", everything)
        # what nearly every turn with the stage or the camera needs stays in the prompt
        for needle in ("liest du nicht vor", "einen einzigen Satz", "kind choice", "höchstens sechs",
                       "Auf dem Bildschirm", "chosen", "von null an", "„Schau mal“", "„Was wollen die von mir?“",
                       "bis wann", "„Mach das weg“", "archy:stage", "archy:photos", "archy:documents"):
            self.assertIn(needle, prompt)
        for needle in ("kind gallery", "kind image", "kind document", "„Den zweiten“",
                       "Den Brief liest du nicht vor", "sieht, wie sich die Zeile ändert",
                       "richtest du es selbst ein", "Drucker", "in kurzen Sätzen", "every_year", "page"):
            self.assertIn(needle, everything)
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
                       "in einem einzigen Satz, was du geändert hast",
                       "Um Erlaubnis fragst du nicht selbst", "der Wächter", "ehrlich",
                       "Mach das rückgängig", "archy:undo", "Zeig mir, was du gemacht hast",
                       "mcp__archentic__action_log", "mcp__archentic__settings", "Sprich langsamer", "speed",
                       "mcp__archentic__desktop_", "Schrift überall", "nur lesen", "nvidia-smi", "erfindest du nicht"):
            self.assertIn(needle, prompt)
        # undo in detail: the skill undo (tempo part D)
        for needle in ("mcp__archentic__snapshots", "mcp__archentic__restore_from_snapshot", "„Mach das rückgängig“"):
            self.assertIn(needle, " ".join(thinker.skill_text("undo").split()))
        # the old rule "never without an explicit yes" is now the guardian's job
        self.assertNotIn("nie ohne ein ausdrückliches Ja", prompt)

    def test_system_prompt_keeps_time_questions_fast(self):
        # E1: other time zones are computed from the context line (no tool round trip), any tool
        # call gets a short lead-in first, and check turns are answered fresh every time
        prompt = thinker.DEFAULT_SYSTEM_PROMPT
        for needle in ("rechnest du daraus selbst aus", "ohne Werkzeug", "Brauchst du für die Antwort ein Werkzeug",
                       "Prüfprogramm", "jedes Mal frisch"):
            self.assertIn(needle, prompt)
        self.assertNotIn("auch in anderen Städten und Ländern, benutzt du das Werkzeug", prompt)
        # line continuations must not glue words together
        self.assertNotIn("  ", prompt)
        self.assertNotRegex(prompt, r"[a-zäöüß][A-ZÄÖÜ][a-zäöüß]+\s")

    def test_system_prompt_first_sentence_then_tools(self):
        # tempo part B: a short sentence with content before the first tool, not repeated after
        # it, an immediate answer when no tool is needed; right after "Wie du arbeitest"
        prompt = thinker.DEFAULT_SYSTEM_PROMPT
        for needle in ("Erst ein Satz, dann Werkzeuge", "als Allererstes", "mit Inhalt",
                       "„Ich stell das Theme auf hell.“", "„Ich schau nach, wie das Wetter morgen wird.“",
                       "„Moment“", "wiederholst du danach nicht", "beginnt gleich mit dem Ergebnis",
                       "antwortest du sofort", "memory-Block"):
            self.assertIn(needle, prompt)
        self.assertLess(prompt.index(thinker.PROMPT_WORK), prompt.index(thinker.PROMPT_FIRST_SENTENCE))
        self.assertLess(prompt.index(thinker.PROMPT_FIRST_SENTENCE), prompt.index(thinker.PROMPT_TIME))
        # the lead-in examples are no English notes the stream filter would drop
        for example in ("Ich stell das Theme auf hell.", "Ich schau nach, wie das Wetter morgen wird.",
                        "Ich schau nach, was den Grafikspeicher belegt."):
            self.assertFalse(thinker.looks_english(example), example)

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

    def test_config_path(self):
        # a test instance names its own file, or its own settings folder; XDG_CONFIG_HOME stays
        keep = {k: v for k, v in os.environ.items()
                if k not in ("ARCHENTIC_THINKER_CONFIG", "ARCHENTIC_CONFIG_DIR", "XDG_CONFIG_HOME")}
        with mock.patch.dict(os.environ, keep, clear=True):
            self.assertEqual(thinker.config_path(),
                             Path.home() / ".config" / "archentic" / "thinker-claude.toml")
            with mock.patch.dict(os.environ, {"XDG_CONFIG_HOME": "/x"}):
                self.assertEqual(thinker.config_path(), Path("/x/archentic/thinker-claude.toml"))
            with mock.patch.dict(os.environ, {"ARCHENTIC_CONFIG_DIR": "/t/cfg"}):
                self.assertEqual(thinker.config_path(), Path("/t/cfg/thinker-claude.toml"))
                with mock.patch.dict(os.environ, {"ARCHENTIC_THINKER_CONFIG": "/t/own.toml"}):
                    self.assertEqual(thinker.config_path(), Path("/t/own.toml"))

    def test_load_uses_config_path(self):
        with tempfile.TemporaryDirectory() as d:
            p = Path(d) / "own.toml"
            p.write_text('core_ws = "ws://127.0.0.1:8990/events"\n')
            env = {"ARCHENTIC_THINKER_CONFIG": str(p)}
            keep = {k: v for k, v in os.environ.items() if k not in ("ARCHENTIC_CORE_WS", "ARCHENTIC_MCP_URL")}
            with mock.patch.dict(os.environ, {**keep, **env}, clear=True):
                s = thinker.Settings.load()
        self.assertEqual(s.core_ws, "ws://127.0.0.1:8990/events")

    def test_options_route_tools_to_can_use_tool(self):
        t, _ = self.make()
        o = t.main.options()
        self.assertEqual(o.permission_mode, "default")
        self.assertEqual(o.allowed_tools, [])
        self.assertIsNotNone(o.can_use_tool)
        self.assertIn("PreToolUse", o.hooks)
        self.assertEqual(o.mcp_servers["archentic"], {"type": "http", "url": "http://127.0.0.1:8890/mcp?lane=main", "alwaysLoad": True})
        # tempo: nothing of the person's own Claude Code setup, only the core's MCP server
        self.assertEqual(o.setting_sources, [])
        self.assertTrue(o.strict_mcp_config)
        self.assertEqual(list(o.mcp_servers), ["archentic"])
        for tool in ("NotebookEdit", "CronCreate", "Workflow", "AskUserQuestion", "SendMessage"):
            self.assertIn(tool, o.disallowed_tools)
        for tool in ("Bash", "Read", "Write", "Edit", "Glob", "Grep", "WebFetch", "WebSearch", "Task",
                     "Agent", "Skill", "ToolSearch", "TaskStop", "McpTaskCheck"):
            self.assertNotIn(tool, o.disallowed_tools)

    def test_setting_sources_configurable(self):
        with tempfile.TemporaryDirectory() as d:
            p = Path(d) / "thinker-claude.toml"
            p.write_text('setting_sources = ["user", "bogus"]\n')
            with self.assertLogs("thinker-claude", "WARNING"):
                s = thinker.Settings.load(p)
        self.assertEqual(s.setting_sources, ["user"])
        t = thinker.Thinker(s)
        self.assertEqual(t.main.options().setting_sources, ["user"])

    def test_foreign_mcp_server_through_headers_helper(self):
        tables = {"runway": {"type": "http", "url": "https://runway.example/api/mcp",
                             "headers_env": {"X-Api-Key": "RUNWAY_API_KEY"}}}
        f = Path("/x/secrets.env")
        servers, problems = thinker.foreign_mcp_servers(tables, f, {"RUNWAY_API_KEY": "s3cr3t-value"})
        self.assertEqual(problems, [])
        # a helper command reads the secrets file; the value is not in the config, not in env
        helper = servers["runway"].pop("headersHelper")
        self.assertEqual(servers, {"runway": {"type": "http", "url": "https://runway.example/api/mcp"}})
        self.assertEqual(shlex.split(helper)[1:], ["-I", str(thinker.HEADERS_HELPER), "--file", str(f),
                                                   "X-Api-Key=RUNWAY_API_KEY"])
        self.assertNotIn("s3cr3t-value", helper)

    def test_foreign_mcp_server_without_variable_is_left_out(self):
        tables = {"runway": {"url": "https://runway.example/api/mcp",
                             "headers_env": {"X-Api-Key": "RUNWAY_API_KEY"}}}
        servers, problems = thinker.foreign_mcp_servers(tables, Path("/x/secrets.env"), {"RUNWAY_API_KEY": ""})
        self.assertEqual(servers, {})
        self.assertEqual(len(problems), 1)
        self.assertIn("X-Api-Key", problems[0])
        self.assertIn("secrets.env", problems[0])

    def test_key_written_into_headers_env_is_never_in_a_problem(self):
        # an easy slip: the key itself instead of the variable's name, with or without a dash
        for key in ("rw_live_abc-123XYZ", "rwliveabc123XYZ"):
            tables = {"runway": {"url": "https://runway.example/api/mcp", "headers_env": {"X-Api-Key": key}}}
            servers, problems = thinker.foreign_mcp_servers(tables, Path("/x/secrets.env"), {})
            self.assertEqual(servers, {})
            self.assertEqual(len(problems), 1)
            self.assertNotIn(key, "\n".join(problems))

    def test_foreign_mcp_server_checks(self):
        env = {"K": "v"}
        f = Path("/x/secrets.env")
        cases = {
            "archentic": {"url": "https://x"},           # the core's name
            "Bad Name": {"url": "https://x"},
            "stdio": {"type": "stdio", "url": "https://x"},
            "nourl": {"type": "http"},
            "badvar": {"url": "https://x", "headers_env": {"H": "not a var"}},
            "badheader": {"url": "https://x", "headers_env": {"X Api; rm": "K"}},
        }
        servers, problems = thinker.foreign_mcp_servers(cases, f, env)
        self.assertEqual(servers, {})
        self.assertEqual(len(problems), len(cases))
        servers, problems = thinker.foreign_mcp_servers(
            {"plain": {"url": "http://127.0.0.1:9000/mcp", "always_load": True, "extra": 1}}, f, env)
        self.assertEqual(servers, {"plain": {"type": "http", "url": "http://127.0.0.1:9000/mcp", "alwaysLoad": True}})
        self.assertEqual(len(problems), 1)     # the unknown key
        self.assertEqual(thinker.foreign_mcp_servers("x", f, env)[0], {})

    def test_headers_helper_reads_the_secrets_file(self):
        import mcp_headers
        with tempfile.TemporaryDirectory() as d:
            f = Path(d) / "secrets.env"
            f.write_text("# comment\n\nexport RUNWAY_API_KEY='abc-123 x'\nEMPTY=\nbad line\n")
            self.assertEqual(mcp_headers.read_secrets(f), {"RUNWAY_API_KEY": "abc-123 x", "EMPTY": ""})
            self.assertEqual(mcp_headers.read_secrets(Path(d) / "missing"), {})
            # run it the way Claude Code does: the command string through a shell, empty environment
            cmd = thinker.headers_helper(f, {"X-Api-Key": "RUNWAY_API_KEY"})
            out = subprocess.run(cmd, shell=True, capture_output=True, text=True, env={})
            self.assertEqual(out.returncode, 0, out.stderr)
            self.assertEqual(json.loads(out.stdout), {"X-Api-Key": "abc-123 x"})
            cmd = thinker.headers_helper(f, {"X-Api-Key": "EMPTY"})
            out = subprocess.run(cmd, shell=True, capture_output=True, text=True, env={})
            self.assertEqual(out.returncode, 1)
            self.assertEqual(out.stdout, "")
            self.assertIn("EMPTY", out.stderr)

    def test_foreign_servers_in_options_logged_once_and_key_kept_out_of_the_cli_environment(self):
        s = thinker.Settings(mcp_servers={
            "runway": {"url": "https://runway.example/api/mcp", "headers_env": {"X-Api-Key": "TEST_RUNWAY_KEY"}},
            "gone": {"url": "https://gone.example/mcp", "headers_env": {"X-Api-Key": "TEST_MISSING_KEY"}},
        })
        with tempfile.TemporaryDirectory() as d:
            f = Path(d) / "secrets.env"
            f.write_text("TEST_RUNWAY_KEY=very-secret\n")
            f.chmod(0o600)
            env = {k: v for k, v in os.environ.items() if k != "TEST_MISSING_KEY"}
            # an old unit that still loads secrets.env: the variable is in the thinker's environment
            with mock.patch.dict(os.environ, {**env, "TEST_RUNWAY_KEY": "very-secret",
                                              "ARCHENTIC_SECRETS_FILE": str(f)}, clear=True):
                with self.assertLogs("thinker-claude", "INFO") as logs:
                    t = thinker.Thinker(s)
                    o = t.main.options()
                    t.main.options()
                self.assertNotIn("TEST_RUNWAY_KEY", os.environ)
        text = "\n".join(logs.output)
        self.assertNotIn("very-secret", text)
        self.assertEqual(text.count("is not set in"), 1)
        self.assertEqual(set(o.mcp_servers), {"runway", "archentic"})
        self.assertIn("X-Api-Key=TEST_RUNWAY_KEY", o.mcp_servers["runway"]["headersHelper"])
        self.assertNotIn("headers", o.mcp_servers["runway"])
        self.assertNotIn("very-secret", json.dumps(o.mcp_servers))
        self.assertNotIn("very-secret", json.dumps(o.env))

    def test_example_runway_block_parses(self):
        # the commented runway example in the example file, uncommented, is a valid server
        text = (Path(thinker.__file__).parent / "thinker-claude.example.toml").read_text()
        block = text[text.index("# [mcp_servers.runway]"):]
        data = thinker.tomllib.loads("\n".join(line[2:] for line in block.splitlines() if line.startswith("# ")))
        servers, problems = thinker.foreign_mcp_servers(data["mcp_servers"], Path("/x/s.env"), {"RUNWAY_API_KEY": "x"})
        self.assertEqual(problems, [])
        self.assertEqual(servers["runway"]["url"], "https://runway.example.com/api/mcp")

    async def test_force_ask_hook(self):
        t, _ = self.make()
        out = await t.force_ask({}, "id", None)
        self.assertEqual(out["hookSpecificOutput"]["permissionDecision"], "ask")

    async def test_permission_request_names_the_folder_of_the_call(self):
        # addendum 8f: only the PreToolUse hook knows the working directory; matched by tool_use_id
        t, ws = self.make()
        t.main.current = thinker.Turn("turn-1", "x", {})
        hook = t.main.options().hooks["PreToolUse"][0].hooks[0]

        async def request(tool_use_id):
            ctx = ToolPermissionContext(tool_use_id=tool_use_id)
            task = asyncio.create_task(t.main.can_use_tool("Bash", {"command": "rg x"}, ctx))
            await asyncio.sleep(0.01)
            req = ws.sent[-1]
            await t.on_message(thinker.envelope("permission_decision", request_id=req["request_id"], allow=True))
            self.assertIsInstance(await task, PermissionResultAllow)
            return req

        for tool_use_id, cwd in (("a", "/home/emma"), ("b", "/home/emma/repo")):
            out = await hook({"cwd": cwd, "tool_name": "Bash"}, tool_use_id, None)
            self.assertEqual(out["hookSpecificOutput"]["permissionDecision"], "ask")
        self.assertEqual((await request("b"))["cwd"], "/home/emma/repo")
        self.assertEqual((await request("a"))["cwd"], "/home/emma")
        self.assertEqual(t.main.call_cwds, {})
        # unknown or odd: the field is left out, never the start folder instead
        self.assertNotIn("cwd", await request("never-seen"))
        self.assertNotIn("cwd", await request(None))
        for odd in ({}, {"cwd": None}, {"cwd": 3}, {"cwd": ""}, None):
            out = await hook(odd, "c", None)
            self.assertEqual(out["hookSpecificOutput"]["permissionDecision"], "ask")
            self.assertNotIn("cwd", await request("c"))
        # calls that never ask do not pile up
        for i in range(thinker.MAX_CALL_CWDS + 10):
            await hook({"cwd": "/x"}, f"n{i}", None)
        self.assertEqual(len(t.main.call_cwds), thinker.MAX_CALL_CWDS)

    async def test_the_folder_is_known_without_gate_all_tools(self):
        t, _ = self.make()
        t.settings.gate_all_tools = False
        hook = t.main.options().hooks["PreToolUse"][0].hooks[0]
        self.assertEqual(await hook({"cwd": "/x"}, "a", None), {})
        self.assertEqual(t.main.call_cwds, {"a": "/x"})

    async def test_runway_results_go_to_the_core(self):
        # step 8e: the core decides by runway's results whether foreign text came in
        t, ws = self.make()
        hooks = t.main.options().hooks
        self.assertEqual(hooks["PostToolUse"][0].matcher, "mcp__runway__.*")
        t.main.current = thinker.Turn("turn-1", "x", {})
        out = await t.main.tool_result({
            "tool_name": "mcp__runway__inbox_gtd_inbox_get",
            "tool_response": [{"type": "text", "text": '[{"description": "Brief"}]'}],
        }, "id", None)
        self.assertEqual(out, {})
        msg = ws.sent[-1]
        self.assertEqual(msg["type"], "think_tool_result")
        self.assertEqual((msg["turn_id"], msg["tool"]), ("turn-1", "mcp__runway__inbox_gtd_inbox_get"))
        self.assertEqual(msg["result"], '[{"description": "Brief"}]')
        # other tools are not reported
        n = len(ws.sent)
        await t.main.tool_result({"tool_name": "Read", "tool_response": "x"}, "id", None)
        self.assertEqual(len(ws.sent), n)
        self.assertEqual(thinker.result_text({"content": [{"type": "text", "text": "a"},
                                                          {"type": "text", "text": "b"}]}), "a\nb")
        self.assertEqual(thinker.result_text({"x": 1}), '{"x": 1}')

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

    async def test_permission_shielded_rewrite_is_passed_on(self):
        # r6: the guardian runs a search shielded; the thinker runs exactly that
        t, ws = self.make()
        t.main.current = thinker.Turn("turn-1", "x", {})
        original = {"command": "grep -r \"it's\" ~", "description": "Suche", "timeout": 5000}
        task = asyncio.create_task(t.main.can_use_tool("Bash", dict(original), ToolPermissionContext()))
        await asyncio.sleep(0.01)
        rid = ws.sent[-1]["request_id"]
        rewritten = dict(original, command=thinker.shield_prefix() + thinker.shell_quote(original["command"]))
        self.assertTrue(rewritten["command"].endswith("shield -- 'grep -r \"it'\\''s\" ~'"), rewritten)
        await t.on_message(thinker.envelope("permission_decision", request_id=rid, allow=True,
                                            updated_input=rewritten))
        res = await task
        self.assertIsInstance(res, PermissionResultAllow)
        self.assertEqual(res.updated_input, rewritten)

    def test_shield_prefix_follows_the_installation(self):
        # the same rule as crates/core/src/shield.rs, `archyctl_path`
        self.assertEqual(thinker.shield_prefix(Path("/usr/lib/archentic/thinker-claude/thinker.py")),
                         "/usr/bin/archyctl shield -- ")
        self.assertTrue(thinker.shield_prefix(Path("/srv/archentic/services/thinker-claude/thinker.py"))
                        .endswith("/.local/bin/archyctl shield -- "))

    async def test_permission_foreign_rewrite_is_denied(self):
        # anything but the shield around the same command is refused, never run
        original = {"command": "grep -r psk ~", "timeout": 5000}
        prefix = thinker.shield_prefix()
        quoted = thinker.shell_quote(original["command"])
        for bad in [
            {"command": "rm -rf ~", "timeout": 5000},
            {"command": prefix + thinker.shell_quote("grep -r psk /"), "timeout": 5000},
            {"command": prefix + "grep -r psk ~", "timeout": 5000},
            {"command": "/tmp/archyctl shield -- " + quoted, "timeout": 5000},
            {"command": prefix + quoted, "timeout": 1},
            {"command": prefix + quoted, "timeout": 5000, "dangerouslyDisableSandbox": True},
            {"command": prefix + quoted},
            "rm -rf ~",
        ]:
            t, ws = self.make()
            t.main.current = thinker.Turn("turn-1", "x", {})
            task = asyncio.create_task(t.main.can_use_tool("Bash", dict(original), ToolPermissionContext()))
            await asyncio.sleep(0.01)
            rid = ws.sent[-1]["request_id"]
            await t.on_message(thinker.envelope("permission_decision", request_id=rid, allow=True,
                                                updated_input=bad))
            res = await task
            self.assertIsInstance(res, PermissionResultDeny, bad)
        # and a rewrite of another tool
        self.assertFalse(thinker.is_shield_rewrite(
            "Read", {"file_path": "/x"}, {"file_path": prefix + thinker.shell_quote("/x")}))

    def test_hello_announces_updated_input(self):
        # r6: without the capability the core never rewrites a call
        msg = json.loads(thinker.hello_message())
        self.assertEqual((msg["type"], msg["role"]), ("hello", "thinker"))
        self.assertEqual(msg["capabilities"], ["updated_input"])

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
        self.assertAlmostEqual(t.main.total, 0.05)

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

    async def test_first_sentence_is_out_before_the_tool_runs(self):
        """Tempo part B: the lead-in goes to the core as soon as its text block ends, before the
        model writes the tool's input and before the tool is reported or runs; also a lead-in
        without a full stop (judged only at the end of its block)."""
        for lead_in, pieces in (("Ich schau nach, wie das Wetter morgen wird.",
                                 ["Ich schau nach,", " wie das Wetter", " morgen wird."]),
                                ("Ich schau nach dem Wetter", ["Ich schau", " nach dem Wetter"])):
            with self.subTest(lead_in=lead_in):
                FakeClient.instances.clear()
                t, ws = self.make()
                await t.main.ensure_client()
                c = FakeClient.instances[-1]
                turn = thinker.Turn("t1", "Wie wird das Wetter morgen?", {})
                task = await self.start(t, turn)
                await c.queue.put(UserMessage(content="…", uuid=c.prompts[-1]["uuid"]))
                await c.queue.put(event({"type": "message_start", "message": {}}))
                await c.queue.put(block_start("text"))
                for piece in pieces:
                    await c.queue.put(delta(piece))
                await c.queue.put(block_stop())
                await c.queue.put(AssistantMessage(content=[TextBlock(lead_in)], model="m"))
                await c.queue.put(block_start("tool_use"))
                await asyncio.sleep(0.01)
                # the tool's input is not written yet: the sentence and its line end are out
                self.assertEqual("".join(m["text"] for m in ws.sent if m["type"] == "think_delta"),
                                 lead_in + "\n")
                self.assertNotIn("think_tool", [m["type"] for m in ws.sent])
                await c.queue.put(event({"type": "content_block_delta",
                                         "delta": {"type": "input_json_delta", "partial_json": '{"query": "Wetter"}'}}))
                await c.queue.put(block_stop())
                await c.queue.put(AssistantMessage(
                    content=[ToolUseBlock(id="tu1", name="WebSearch", input={"query": "Wetter"})], model="m"))
                await c.queue.put(block_start("text"))
                await c.queue.put(delta("Morgen wird es sonnig."))
                await c.queue.put(block_stop())
                await c.queue.put(result(0.01, [turn.prompt_uuid]))
                await asyncio.wait_for(task, 1)
                types = [m["type"] for m in ws.sent]
                first_tool = types.index("think_tool")
                before = "".join(m.get("text", "") for m in ws.sent[:first_tool] if m["type"] == "think_delta")
                self.assertEqual(before, lead_in + "\n")
                self.assertEqual(turn.answer, lead_in + "\nMorgen wird es sonnig.")
                self.assertIsNotNone(turn.first_text)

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
