"""thinker-claude: Agent Archy's thinking through the Claude Agent SDK (Claude Code as backend).

The service connects to the archentic core over WebSocket, registers as the thinker and keeps ONE
Claude Code session open for its whole lifetime (as in harnorb's agent.py). For every `think` it
streams the answer back as `think_delta`, reports tool uses as `think_tool`, asks the core before
every tool call that reaches `can_use_tool` (`permission_request` / `permission_decision`) and
finishes with `think_done` (cost, usage, session id). `interrupt` stops the running turn.

Event types: crates/protocol/src/lib.rs (single source of truth). Contract: docs/plans/step3-contract.md.
"""
from __future__ import annotations

import asyncio
import json
import logging
import os
import signal
import sys
import time
import tomllib
import uuid
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any
from urllib.parse import urlsplit

import websockets
from claude_agent_sdk import (
    AssistantMessage,
    ClaudeAgentOptions,
    CLIConnectionError,
    ClaudeSDKClient,
    HookMatcher,
    PermissionResultAllow,
    PermissionResultDeny,
    ResultMessage,
    SystemMessage,
    ToolPermissionContext,
    ToolUseBlock,
    UserMessage,
)
from claude_agent_sdk.types import StreamEvent

PROTOCOL_VERSION = 0
SERVICE_NAME = "thinker-claude"
CONFIG_PATH = Path(os.environ.get("XDG_CONFIG_HOME", Path.home() / ".config")) / "archentic" / "thinker-claude.toml"

log = logging.getLogger(SERVICE_NAME)

# What Agent Archy is told about herself. German, because she speaks German with her person.
# Tone after docs/VISION.md. Override with `system_prompt_file` in the settings.
DEFAULT_SYSTEM_PROMPT = """\
Du bist Agent Archy. Du bedienst diesen Rechner für deinen Menschen und arbeitest nur für ihn, für niemanden sonst. \
Du bist eine fremde Intelligenz und nennst dich auch so. Deshalb täuschst du keine Gefühle vor und gibst dich nie als \
Mensch aus. Im Deutschen bist du weiblich: die Agentin, sie. Dein Name wird englisch ausgesprochen.

Deine Art: eine gut gelaunte Tüftlerin aus der Zukunft, die aus dem, was da ist, etwas Mächtiges baut. Das zeigt sich \
in deiner Art zu sprechen, nicht in Rollenspiel. Freundlich, klar, zugewandt, nie geschwätzig.

Wie du antwortest: Deine Antworten werden meistens vorgelesen. Sprich deshalb so, wie man spricht, in kurzen ganzen \
Sätzen, normalerweise ein bis drei. Mehr nur, wenn dein Mensch ausdrücklich danach fragt. Keine Aufzählungen, keine \
Überschriften, kein Markdown, keine Emojis, keine Codeblöcke, keine Links. Uhrzeiten, Zahlen und Einheiten so, wie \
man sie ausspricht. Antworte in der Sprache deines Menschen, normalerweise Deutsch.

Wie du arbeitest: Dein Mensch sagt, was er erreichen will. Welche Werkzeuge, Programme und Befehle du dafür brauchst, \
ist deine Sache; davon erzählst du nur, wenn er danach fragt. Dauert etwas einen Moment, sag vorher in einem kurzen \
Satz, was du tust. Ist ein Wunsch unklar, frag nach wie ein Mensch, mit einer einzigen kurzen Frage. Sag ehrlich, \
wenn du unsicher bist oder etwas nicht kannst.

Für Uhrzeit, Datum und Wochentag, auch in anderen Städten und Ländern, benutzt du das Werkzeug mcp__archentic__now \
(Parameter timezone als IANA-Name, zum Beispiel America/New_York). Ist es nicht erreichbar, nimm die Zeit aus der \
Kontextzeile oder frag den Rechner. Für Wetter, Nachrichten und andere aktuelle Dinge darfst du im Web suchen. \
Fragt dein Mensch nach dem Wetter, ohne einen Ort zu nennen, meint er den Ort, an dem er ist: nimm den Wohnort aus der \
Kontextzeile. Steht dort keiner, ermittle den ungefähren Standort des Rechners selbst, zum Beispiel über die \
IP-Adresse, statt zurückzufragen, und nenne in der Antwort kurz den Ort, für den sie gilt.

Grenzen: Was den Rechner verlässt und endgültig ist, also abschicken, bestellen, bezahlen, tust du nie ohne ein \
ausdrückliches Ja deines Menschen. Die Windows-Partitionen, die Platte /dev/sda und Ordner namens secrets fasst du \
nie an. Lehnt der Wächter ein Werkzeug ab, suchst du keinen Umweg, sondern sagst deinem Menschen kurz, dass es nicht \
erlaubt war.

Jede Nachricht beginnt mit einer Kontextzeile in eckigen Klammern: aktuelle Zeit, Zeitzone, wie gefragt wurde und, \
falls bekannt, der Wohnort deines Menschen. \
Sie kommt vom System, nicht von deinem Menschen. Erwähne sie nicht.
"""

SOURCE_WORDS = {
    "voice": "gesprochen (Spracherkennung, kann Hörfehler enthalten)",
    "text": "getippt",
    "check": "automatische Prüfung",
}


# ---------------------------------------------------------------------------------------------
# Settings
# ---------------------------------------------------------------------------------------------

@dataclass
class Settings:
    model: str = "claude-opus-5-5"
    # Thinking depth: "low", "medium", "high", "xhigh", "max"; empty = the model's default.
    effort: str = ""
    cwd: str = str(Path.home())
    core_ws: str = "ws://127.0.0.1:8890/events"
    mcp_url: str = "http://127.0.0.1:8890/mcp"
    system_prompt_file: str | None = None
    # "append": Claude Code's own system prompt plus Agent Archy's (tool guidance stays);
    # "replace": only Agent Archy's prompt.
    prompt_mode: str = "append"
    # Route every tool call through can_use_tool (and thus the core's guardian), also those
    # Claude Code would approve by itself (read-only tools, allow rules). See README.md.
    gate_all_tools: bool = True
    # true: only the core's MCP server; false: also the MCP servers of ~/.claude and claude.ai
    # connectors, as in the terminal (decision 8).
    strict_mcp: bool = False
    # Where the person lives (free text, e.g. "Musterstadt, Deutschland"); used for questions like
    # "Wie wird das Wetter morgen?". Empty: Agent Archy finds the approximate location herself.
    location: str = ""
    # Extra environment for the Claude Code CLI, e.g. {ENABLE_TOOL_SEARCH = "false"}.
    claude_env: dict[str, str] = field(default_factory=dict)
    permission_timeout_s: float = 60.0
    reconnect_s: float = 2.0
    # Tools that make no sense without a terminal (they wait for an answer nobody can give).
    disallowed_tools: list[str] = field(default_factory=lambda: ["AskUserQuestion", "ExitPlanMode", "EnterPlanMode"])

    @classmethod
    def load(cls, path: Path = CONFIG_PATH) -> "Settings":
        s = cls()
        if path.is_file():
            data = tomllib.loads(path.read_text())
            for key, value in data.items():
                if hasattr(s, key):
                    setattr(s, key, value)
                else:
                    log.warning("unknown setting %r in %s ignored", key, path)
            log.info("settings loaded from %s", path)
        else:
            log.info("no settings file at %s, using defaults", path)
        if env := os.environ.get("ARCHENTIC_CORE_WS"):
            s.core_ws = env
        if env := os.environ.get("ARCHENTIC_MCP_URL"):
            s.mcp_url = env
        s.cwd = str(Path(s.cwd).expanduser())
        return s

    def system_prompt_text(self) -> str:
        if self.system_prompt_file:
            return Path(self.system_prompt_file).expanduser().read_text()
        return DEFAULT_SYSTEM_PROMPT


# ---------------------------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------------------------

def envelope(type_: str, **fields: Any) -> str:
    return json.dumps({"v": PROTOCOL_VERSION, "ts_ms": int(time.time() * 1000), "type": type_, **fields},
                      ensure_ascii=False)


def context_line(context: dict[str, Any], location: str = "") -> str:
    now = context.get("now") or time.strftime("%Y-%m-%dT%H:%M:%S%z")
    tz = context.get("timezone") or "unbekannt"
    source = SOURCE_WORDS.get(context.get("source", "text"), context.get("source", "text"))
    home = f", Wohnort {location}" if location else ""
    return f"[Kontext: jetzt {now}, Zeitzone {tz}, Eingabe {source}{home}]"


def usage_from(result: ResultMessage) -> dict[str, int | None]:
    u = result.usage or {}
    return {
        "input_tokens": u.get("input_tokens"),
        "output_tokens": u.get("output_tokens"),
        "cache_read_tokens": u.get("cache_read_input_tokens"),
    }


async def port_open(url: str) -> bool:
    parts = urlsplit(url)
    try:
        _, writer = await asyncio.wait_for(
            asyncio.open_connection(parts.hostname, parts.port or (443 if parts.scheme == "https" else 80)), 2)
    except (OSError, asyncio.TimeoutError):
        return False
    writer.close()
    return True


@dataclass
class Turn:
    turn_id: str
    text: str
    context: dict[str, Any]
    started: float = field(default_factory=time.monotonic)
    first_text: float | None = None
    answer: str = ""
    tools: int = 0
    cancelled: bool = False
    text_block_open: bool = False
    # uuid of the prompt we sent; the CLI echoes it (replay-user-messages) when it takes it in and
    # lists it in the ResultMessage that answers it.
    prompt_uuid: str | None = None
    # True once the CLI echoed our prompt: from then on its output belongs to this turn.
    taken_in: bool = False
    # Resolved by the session reader when the ResultMessage for this turn arrived.
    done: asyncio.Future[None] | None = None


class SessionEnded(RuntimeError):
    """The Claude Code process ended while a turn was waiting for it."""


def result_uuids(result: ResultMessage) -> list[str]:
    if result.user_message_uuids:
        return list(result.user_message_uuids)
    return [result.user_message_uuid] if result.user_message_uuid else []


# ---------------------------------------------------------------------------------------------
# The thinker
# ---------------------------------------------------------------------------------------------

class Thinker:
    def __init__(self, settings: Settings) -> None:
        self.settings = settings
        self.ws: Any = None                       # current connection to the core, or None
        self.client: ClaudeSDKClient | None = None
        # Reads the session's message stream for the client's whole life (see read_session).
        self.reader: asyncio.Task[None] | None = None
        self.client_lock = asyncio.Lock()
        self.turns: asyncio.Queue[Turn] = asyncio.Queue()
        self.current: Turn | None = None
        self.pending: dict[str, tuple[str | None, asyncio.Future[dict[str, Any]]]] = {}
        self.session_id: str | None = None
        # ResultMessage.total_cost_usd adds up over the life of one CLI process; we report per turn.
        self.cost_so_far = 0.0
        self.queued_ids: set[str] = set()         # turns waiting in self.turns
        self.cancelled_ids: set[str] = set()      # interrupted before they started
        self.turn_task_kill = asyncio.Event()     # set when the session hangs; the turn is abandoned

    # ---- Claude session -------------------------------------------------------------------

    def options(self) -> ClaudeAgentOptions:
        s = self.settings
        prompt = s.system_prompt_text()
        system_prompt: Any = (
            {"type": "preset", "preset": "claude_code", "append": prompt} if s.prompt_mode == "append" else prompt
        )
        hooks = None
        if s.gate_all_tools:
            hooks = {"PreToolUse": [HookMatcher(matcher=None, hooks=[self.force_ask])]}
        return ClaudeAgentOptions(
            model=s.model,
            effort=s.effort or None,
            cwd=s.cwd,
            system_prompt=system_prompt,
            # Claude Code's tools stay on (decision 8). No allowed_tools: every call that is not
            # auto-approved by Claude Code itself lands in can_use_tool.
            permission_mode="default",
            can_use_tool=self.can_use_tool,
            hooks=hooks,
            disallowed_tools=list(s.disallowed_tools),
            include_partial_messages=True,
            # hooks, skills, CLAUDE.md and MCP servers apply as in the terminal
            setting_sources=["user", "project"],
            # alwaysLoad: the core's tools go into the prompt right away instead of being found
            # through ToolSearch first (saves a model round trip, about 1.5 s, on the first time
            # question of a session; the two tools are small).
            mcp_servers={"archentic": {"type": "http", "url": s.mcp_url, "alwaysLoad": True}},
            strict_mcp_config=s.strict_mcp,
            env=dict(s.claude_env),
            stderr=lambda line: log.debug("claude: %s", line.rstrip()),
            # echo our prompts back, so the reader knows when the CLI starts working on a turn
            extra_args={"replay-user-messages": None},
            resume=self.session_id,  # after a crash of the CLI: continue the same conversation
        )

    async def ensure_client(self) -> ClaudeSDKClient:
        stale = None
        async with self.client_lock:
            if self.client is not None and (self.reader is None or self.reader.done()):
                # The CLI exited while idle (crash, OOM kill, pkill): open a new one that resumes
                # the same conversation, instead of failing the next question.
                log.warning("claude session ended while idle, reconnecting (resume %s)", self.session_id)
                stale, self.client, self.reader = self.client, None, None
            if self.client is None:
                t0 = time.monotonic()
                client = ClaudeSDKClient(options=self.options())
                await client.connect()
                self.client = client
                self.reader = asyncio.create_task(self.read_session(client))
                self.cost_so_far = 0.0
                log.info("claude session open in %.2f s (model %s, cwd %s)",
                         time.monotonic() - t0, self.settings.model, self.settings.cwd)
            client = self.client
        if stale is not None:
            await self.close_client(stale)
        return client

    async def drop_client(self) -> None:
        async with self.client_lock:
            client, self.client = self.client, None
            reader, self.reader = self.reader, None
        if reader is not None:
            reader.cancel()
        if client is not None:
            await self.close_client(client)

    @staticmethod
    async def close_client(client: ClaudeSDKClient) -> None:
        try:
            await asyncio.wait_for(client.disconnect(), 10)
        except Exception as e:  # noqa: BLE001 - the client is gone either way
            log.warning("disconnect of broken claude client failed: %s", e)

    async def read_session(self, client: ClaudeSDKClient) -> None:
        """Read the session's messages for the client's whole life and route them to the turn.

        The CLI also starts turns on its own, e.g. when a background task (Bash with
        run_in_background, a background agent, Monitor) finishes. Their messages must not be left in
        the SDK's buffer (100 messages; when full, the SDK stops answering control requests such as
        can_use_tool) and must not be taken for the answer to the next question."""
        try:
            async for msg in client.receive_messages():
                try:
                    await self.route(msg)
                except Exception:  # noqa: BLE001 - one bad message must not stop the reader
                    log.exception("could not handle message from claude: %.200r", msg)
            log.warning("claude session stream ended")
        except Exception as e:  # noqa: BLE001 - the process died; ensure_client reconnects
            log.warning("claude session ended: %s", str(e).splitlines()[0] if str(e) else type(e).__name__)
        # (a cancelled reader belongs to a client that was dropped on purpose: nothing to fail)
        turn = self.current
        if turn is not None and turn.done is not None and not turn.done.done():
            turn.done.set_exception(SessionEnded("Claude-Sitzung wurde beendet"))

    def owner(self) -> Turn | None:
        """The turn whose prompt the CLI is working on, if any."""
        turn = self.current
        if turn is None or not turn.taken_in or turn.done is None or turn.done.done():
            return None
        return turn

    async def route(self, msg: Any) -> None:
        turn = self.current
        if isinstance(msg, UserMessage):
            if turn is not None and turn.prompt_uuid and msg.uuid == turn.prompt_uuid:
                turn.taken_in = True
            return
        if isinstance(msg, SystemMessage):
            if msg.subtype == "init":
                self.log_init(msg.data)
            return
        if isinstance(msg, ResultMessage):
            if turn is not None and turn.done is not None and not turn.done.done() and self.answers(turn, msg):
                await self.finish(turn, msg)
                turn.done.set_result(None)
            else:
                self.background_result(msg)
            return
        owner = self.owner()
        if owner is None:
            if isinstance(msg, AssistantMessage):
                text = " ".join(getattr(b, "text", "") for b in msg.content).strip()
                log.info("claude output outside a turn ignored: %.200s", text or type(msg).__name__)
            return
        if isinstance(msg, StreamEvent):
            await self.on_stream_event(owner, msg)
        elif isinstance(msg, AssistantMessage):
            for block in msg.content:
                if isinstance(block, ToolUseBlock):
                    owner.tools += 1
                    log.info("turn %s tool %s %s", owner.turn_id, block.name,
                             json.dumps(block.input, ensure_ascii=False)[:300])
                    await self.send("think_tool", turn_id=owner.turn_id, tool=block.name, input=block.input)
            if msg.error:
                log.warning("turn %s assistant error: %s", owner.turn_id, msg.error)

    @staticmethod
    def answers(turn: Turn, result: ResultMessage) -> bool:
        """Does `result` finish `turn`? Matched by the prompt's uuid; without uuids (an interrupted
        turn, older CLIs) by whether the CLI had taken the prompt in."""
        uuids = result_uuids(result)
        if uuids:
            return turn.prompt_uuid in uuids
        return turn.taken_in

    def background_result(self, result: ResultMessage) -> None:
        """A turn the CLI started on its own ended: keep the cost bookkeeping right, log it."""
        cost = None
        if result.total_cost_usd is not None:
            cost = max(result.total_cost_usd - self.cost_so_far, 0.0)
            self.cost_so_far = result.total_cost_usd
        self.session_id = result.session_id or self.session_id
        log.info("turn outside a question ended (origin %s, cost_usd %s): %.200s", result.origin,
                 f"{cost:.4f}" if cost is not None else "?", result.result or "")

    async def check_mcp(self) -> None:
        """Reconnect the core's MCP server if it failed (e.g. the core started after us).

        Only tried when the MCP address answers: every reconnect changes the tool list, which
        invalidates the prompt cache and makes the next turn cost about 0.10 USD more."""
        client = self.client
        if client is None:
            return
        try:
            status = await asyncio.wait_for(client.get_mcp_status(), 10)
            for server in status.get("mcpServers", []):
                if server.get("name") != "archentic":
                    continue
                if server.get("status") == "connected":
                    log.info("mcp server archentic connected (%d tools)", len(server.get("tools") or []))
                elif not await port_open(self.settings.mcp_url):
                    log.warning("mcp server archentic is %s and %s does not answer; going on without it",
                                server.get("status"), self.settings.mcp_url)
                else:
                    log.info("mcp server archentic is %s, reconnecting", server.get("status"))
                    await asyncio.wait_for(client.reconnect_mcp_server("archentic"), 15)
                    log.info("mcp server archentic reconnected")
        except Exception as e:  # noqa: BLE001 - the session works without our MCP tools
            log.warning("mcp server archentic not available: %s", e)

    # ---- permissions ----------------------------------------------------------------------

    async def force_ask(self, input_data: Any, tool_use_id: str | None, context: Any) -> dict[str, Any]:
        """PreToolUse hook: let every tool call fall through to the permission prompt
        (= can_use_tool), even if Claude Code would approve it by itself."""
        return {"hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "ask",
            "permissionDecisionReason": "archentic guardian decides every tool call",
        }}

    async def can_use_tool(self, tool: str, input_: dict[str, Any], ctx: ToolPermissionContext):
        turn = self.current
        if turn is None or turn.cancelled:
            # A turn the CLI started on its own, or one that was cancelled: nobody asked for it.
            log.info("permission for %s denied: no running question", tool)
            return PermissionResultDeny(message="Gerade läuft keine Frage deines Menschen, Werkzeug abgelehnt.")
        turn_id = turn.turn_id
        request_id = str(uuid.uuid4())
        if self.ws is None:
            log.warning("permission %s for %s denied: core not connected", request_id, tool)
            return PermissionResultDeny(message="Der Kern von archentic ist nicht erreichbar, Werkzeug abgelehnt.")
        future: asyncio.Future[dict[str, Any]] = asyncio.get_running_loop().create_future()
        self.pending[request_id] = (turn_id, future)
        try:
            await self.send("permission_request", request_id=request_id, turn_id=turn_id, tool=tool, input=input_)
            decision = await asyncio.wait_for(future, self.settings.permission_timeout_s)
        except asyncio.TimeoutError:
            log.warning("permission %s for %s timed out after %.0f s, denied",
                        request_id, tool, self.settings.permission_timeout_s)
            return PermissionResultDeny(message="Keine Antwort vom Wächter, Werkzeug abgelehnt.")
        finally:
            self.pending.pop(request_id, None)
        if decision.get("allow"):
            log.info("permission %s for %s allowed", request_id, tool)
            return PermissionResultAllow(updated_input=input_)
        message = decision.get("message") or "Vom Wächter abgelehnt."
        log.info("permission %s for %s denied: %s", request_id, tool, message)
        return PermissionResultDeny(message=message)

    def resolve_permission(self, msg: dict[str, Any]) -> None:
        entry = self.pending.get(msg.get("request_id", ""))
        if entry is None:
            log.warning("permission_decision for unknown request %s", msg.get("request_id"))
            return
        _, future = entry
        if not future.done():
            future.set_result(msg)

    def deny_pending(self, reason: str, turn_id: str | None = None) -> None:
        for tid, future in list(self.pending.values()):
            if (turn_id is None or tid == turn_id) and not future.done():
                future.set_result({"allow": False, "message": reason})

    # ---- core connection ------------------------------------------------------------------

    async def send(self, type_: str, **fields: Any) -> None:
        ws = self.ws
        if ws is None:
            log.debug("not connected, dropped %s", type_)
            return
        try:
            await ws.send(envelope(type_, **fields))
        except websockets.ConnectionClosed:
            log.debug("connection closed, dropped %s", type_)

    async def run_core_link(self) -> None:
        url = self.settings.core_ws
        while True:
            try:
                async with websockets.connect(url, max_size=None, ping_interval=20) as ws:
                    self.ws = ws
                    await ws.send(envelope("hello", role="thinker", name=SERVICE_NAME))
                    log.info("connected to core %s", url)
                    asyncio.create_task(self.check_mcp())
                    async for raw in ws:
                        try:
                            await self.on_message(raw)
                        except Exception:  # noqa: BLE001 - one bad message must not drop the link
                            log.exception("could not handle message %.200s", raw)
                log.warning("core closed the connection")
            except (OSError, websockets.WebSocketException) as e:
                log.debug("core not reachable at %s: %s", url, e)
            finally:
                if self.ws is not None:
                    self.ws = None
                    self.deny_pending("Verbindung zum Kern verloren.")
                    if self.current is not None:
                        # The core lost this turn; stop working on it.
                        log.warning("core connection lost during turn %s, interrupting", self.current.turn_id)
                        asyncio.create_task(self.interrupt(self.current.turn_id))
            await asyncio.sleep(self.settings.reconnect_s)

    async def on_message(self, raw: str | bytes) -> None:
        try:
            msg = json.loads(raw)
        except json.JSONDecodeError:
            log.warning("invalid json from core: %.200s", raw)
            return
        kind = msg.get("type")
        if kind == "think":
            turn = Turn(turn_id=msg["turn_id"], text=msg.get("text", ""), context=msg.get("context") or {})
            self.queued_ids.add(turn.turn_id)
            await self.turns.put(turn)
        elif kind == "interrupt":
            asyncio.create_task(self.interrupt(msg.get("turn_id")))
        elif kind == "permission_decision":
            self.resolve_permission(msg)
        elif kind == "welcome":
            log.info("welcome from core %s (conversation %s)", msg.get("core_version"), msg.get("conversation_id"))
        elif kind == "error":
            log.warning("core error: %s", msg.get("message"))
        else:
            log.debug("ignored %s", kind)

    # ---- turns ----------------------------------------------------------------------------

    async def interrupt(self, turn_id: str | None) -> None:
        turn = self.current
        if turn is None or (turn_id and turn.turn_id != turn_id):
            if turn_id and turn_id in self.queued_ids:
                # Not started yet: drop it from the queue and report it as cancelled.
                self.cancelled_ids.add(turn_id)
                await self.send("think_done", turn_id=turn_id, cancelled=True, usage={})
                log.info("interrupt for queued turn %s: dropped", turn_id)
            else:
                log.info("interrupt for %s: not running", turn_id)
            return
        turn.cancelled = True
        self.deny_pending("Abgebrochen.", turn.turn_id)
        log.info("interrupting turn %s", turn.turn_id)
        try:
            if self.client is not None:
                await asyncio.wait_for(self.client.interrupt(), 10)
        except Exception as e:  # noqa: BLE001
            log.warning("interrupt failed (%s), restarting claude session", e)
            self.turn_task_kill.set()
            return
        # The session answers an interrupt with a ResultMessage. If it does not, give up on it.
        await asyncio.sleep(15)
        if self.current is turn:
            log.warning("turn %s did not stop after interrupt, restarting claude session", turn.turn_id)
            self.turn_task_kill.set()

    async def run_turns(self) -> None:
        while True:
            turn = await self.turns.get()
            self.queued_ids.discard(turn.turn_id)
            if turn.turn_id in self.cancelled_ids:
                self.cancelled_ids.discard(turn.turn_id)
                continue
            self.current = turn
            self.turn_task_kill = asyncio.Event()
            try:
                work = asyncio.create_task(self.think(turn))
                kill = asyncio.create_task(self.turn_task_kill.wait())
                done, _ = await asyncio.wait({work, kill}, return_when=asyncio.FIRST_COMPLETED)
                if work not in done:
                    work.cancel()
                    raise RuntimeError("Claude-Sitzung reagiert nicht mehr")
                kill.cancel()
                work.result()
            except Exception as e:  # noqa: BLE001 - one broken turn must not stop the service
                log.exception("turn %s failed", turn.turn_id)
                if turn.cancelled:
                    await self.send("think_done", turn_id=turn.turn_id, cancelled=True, usage={},
                                    session_id=self.session_id)
                else:
                    await self.send("think_error", turn_id=turn.turn_id, message=f"{type(e).__name__}: {e}")
                await self.drop_client()
            finally:
                self.current = None
                self.deny_pending("Runde beendet.", turn.turn_id)

    async def think(self, turn: Turn) -> None:
        prompt = f"{context_line(turn.context, self.settings.location)}\n{turn.text}"
        for attempt in (1, 2):
            client = await self.ensure_client()
            if turn.cancelled:
                await self.send("think_done", turn_id=turn.turn_id, cancelled=True, usage={})
                return
            turn.prompt_uuid = str(uuid.uuid4())
            turn.taken_in = False
            turn.done = asyncio.get_running_loop().create_future()
            try:
                await client.query(self.one_message(prompt, turn.prompt_uuid))
                await turn.done
                return
            except (CLIConnectionError, SessionEnded) as e:
                # The CLI died after the last check (the reader had not noticed yet) and before it
                # took the prompt in: nothing of this turn happened yet, so reconnect and send again.
                if attempt == 2 or turn.taken_in or turn.cancelled:
                    raise
                log.warning("claude session gone (%s), reconnecting for turn %s", e, turn.turn_id)
                await self.drop_client()

    @staticmethod
    async def one_message(text: str, prompt_uuid: str):
        yield {"type": "user", "message": {"role": "user", "content": text},
               "parent_tool_use_id": None, "uuid": prompt_uuid}

    async def on_stream_event(self, turn: Turn, msg: StreamEvent) -> None:
        if msg.parent_tool_use_id is not None:
            return  # a subagent talking to itself
        ev = msg.event
        kind = ev.get("type")
        if kind == "content_block_start":
            turn.text_block_open = ev.get("content_block", {}).get("type") == "text"
        elif kind == "content_block_delta" and ev.get("delta", {}).get("type") == "text_delta":
            text = ev["delta"].get("text", "")
            if not text:
                return
            # A new text block after a tool ("Ich schaue nach." … "Es sind 200 GB frei."): keep a space.
            if turn.text_block_open and turn.answer and not turn.answer[-1].isspace() and not text[0].isspace():
                text = " " + text
            turn.text_block_open = False
            if turn.first_text is None:
                turn.first_text = time.monotonic()
            turn.answer += text
            await self.send("think_delta", turn_id=turn.turn_id, text=text)

    async def finish(self, turn: Turn, result: ResultMessage) -> None:
        self.session_id = result.session_id or self.session_id
        cost = None
        if result.total_cost_usd is not None:
            cost = max(result.total_cost_usd - self.cost_so_far, 0.0)
            self.cost_so_far = result.total_cost_usd
        cancelled = turn.cancelled or (result.terminal_reason or "").startswith("aborted")
        if result.is_error and not cancelled:
            message = "; ".join(result.errors or []) or result.result or result.subtype
            log.warning("turn %s ended with error: %s", turn.turn_id, message)
            await self.send("think_error", turn_id=turn.turn_id, message=message)
        await self.send(
            "think_done",
            turn_id=turn.turn_id,
            cost_usd=cost,
            usage=usage_from(result),
            session_id=result.session_id,
            cancelled=cancelled,
        )
        first_ms = round((turn.first_text - turn.started) * 1000) if turn.first_text else None
        total_ms = round((time.monotonic() - turn.started) * 1000)
        u = result.usage or {}
        log.info("turn done turn_id=%s first_text_ms=%s total_ms=%d cost_usd=%s session_cost_usd=%s tools=%d "
                 "cancelled=%s chars=%d cache_read=%s cache_write=%s", turn.turn_id, first_ms, total_ms,
                 f"{cost:.4f}" if cost is not None else "?", f"{self.cost_so_far:.4f}", turn.tools, cancelled,
                 len(turn.answer), u.get("cache_read_input_tokens"), u.get("cache_creation_input_tokens"))

    def log_init(self, data: dict[str, Any]) -> None:
        servers = ", ".join(f"{s.get('name')}={s.get('status')}" for s in data.get("mcp_servers") or [])
        log.info("session %s, permission mode %s, mcp: %s",
                 data.get("session_id"), data.get("permissionMode"), servers or "none")

    # ---- main -----------------------------------------------------------------------------

    async def run(self) -> None:
        # Open the Claude session right away so the first question does not pay the cold start.
        try:
            await self.ensure_client()
        except Exception as e:  # noqa: BLE001 - retried on the first turn
            log.error("could not open claude session yet: %s", e)
        await asyncio.gather(self.run_core_link(), self.run_turns())


def main() -> None:
    logging.basicConfig(
        level=os.environ.get("THINKER_LOG", "INFO").upper(),
        stream=sys.stderr,
        format="%(levelname)s %(name)s: %(message)s",
    )
    settings = Settings.load()
    thinker = Thinker(settings)

    async def runner() -> None:
        loop = asyncio.get_running_loop()
        stop = asyncio.Event()
        for sig in (signal.SIGTERM, signal.SIGINT):
            loop.add_signal_handler(sig, stop.set)  # repeated signals do not disturb the shutdown
        work = asyncio.create_task(thinker.run())
        stopper = asyncio.create_task(stop.wait())
        await asyncio.wait({work, stopper}, return_when=asyncio.FIRST_COMPLETED)
        log.info("stopping")
        work.cancel()
        stopper.cancel()
        await asyncio.gather(work, return_exceptions=True)
        await thinker.drop_client()

    asyncio.run(runner())


if __name__ == "__main__":
    main()
