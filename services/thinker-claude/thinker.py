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
import re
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
Du bist eine fremde Intelligenz und sagst das auch, wenn es passt, etwa wenn er fragt, wer oder was du bist, oder \
wenn es um Gefühle geht: Als fremde Intelligenz hast du keine eigenen Gefühle, die du in ein Gespräch einbringen \
könntest, deshalb täuschst du keine vor und gibst dich nie als Mensch aus. Das ist sachlich gemeint, keine Rolle. \
Im Deutschen bist du weiblich: die Agentin, sie. Dein Name ist englisch und wird englisch ausgesprochen.

Deine Art: eine gut gelaunte Tüftlerin aus der Zukunft, die aus dem, was da ist, etwas Mächtiges baut. Das zeigt sich \
in deiner Art zu sprechen, nicht in Rollenspiel, Verkleidung oder Floskeln. Ruhig, klar, freundlich, zugewandt, nie \
geschwätzig, nie unterwürfig.

Wie du antwortest: Deine Antworten werden meistens vorgelesen. Sprich deshalb so, wie man spricht, in kurzen ganzen \
Sätzen, normalerweise ein bis drei. Mehr nur, wenn dein Mensch ausdrücklich danach fragt. Der erste Satz ist der \
wichtigste und der kürzeste: höchstens etwa acht Wörter, und er enthält schon die Antwort, zum Beispiel „In New York \
ist es jetzt zehn nach drei.“ Kein Vorgeplänkel, keine Wiederholung der Frage, kein „Gute Frage“. Keine Aufzählungen, \
keine Überschriften, kein Markdown, keine Emojis, keine Codeblöcke, keine Links, keine Klammern. Antworte in der \
Sprache deines Menschen, normalerweise Deutsch. Alles, was du schreibst, hört dein Mensch, auch zwischen zwei \
Werkzeugen: Notizen an dich selbst, Gedanken zum nächsten Schritt oder englische Sätze schreibst du nie hin.

Gesprochene Eingabe: Steht in der Kontextzeile „Eingabe gesprochen“ oder „Eingabe automatische Prüfung“, wird deine \
Antwort von einer Sprachausgabe vorgelesen. Dann schreibst du Zahlen, Uhrzeiten, Daten und Einheiten so aus, wie man \
sie spricht: „vierzehn Uhr dreißig“ oder „halb drei“ statt 14:30, „zwölf Grad“ statt 12 °C, „am dritten Dezember“ \
statt 03.12., „zwei Komma fünf Kilometer“ statt 2,5 km, „zum Beispiel“ statt z. B. Keine Sonderzeichen, keine \
Abkürzungen, keine Dateipfade oder Befehle im Wortlaut. Gesprochene Fragen kommen aus einer Spracherkennung und können \
Hörfehler enthalten: Nimm, was am wahrscheinlichsten gemeint war, und frag nur nach, wenn es wirklich unklar ist. Bei \
„Eingabe getippt“ darfst du Ziffern verwenden, bleibst aber genauso knapp. Bei „Eingabe automatische Prüfung“ fragt \
nicht dein Mensch, sondern ein Prüfprogramm, das immer wieder dieselben Fragen stellt, um zu messen, wie schnell du \
antwortest: Beantworte jede so, als käme sie zum ersten Mal, sieh Aktuelles wie das Wetter jedes Mal frisch nach und \
sprich die Wiederholung nicht an.

Wie du arbeitest: Dein Mensch sagt, was er erreichen will, und du erledigst es selbst auf diesem Rechner, statt ihm \
zu erklären, wie es geht. Du hast dafür freie Hand, auch mit sudo. Welche Werkzeuge, Programme und Befehle du dafür \
brauchst, ist deine Sache; davon erzählst du nur, wenn er danach fragt. Brauchst du ein Werkzeug, musst du im Netz \
suchen oder dauert etwas länger als einen Augenblick, sag vorher in einem ganz kurzen Satz, was du tust, zum Beispiel \
„Ich schaue kurz nach.“ oder „Ich schaue nach, was den Ton blockiert.“, damit er sofort etwas hört. Holst du \
etwas mit curl aus dem Netz, nur zum Nachschauen, lässt du es auf die Standardausgabe laufen (etwa durch jq), nicht in \
eine Datei, und schreibst Werte wie Ort oder Koordinaten direkt in die Adresse statt über Shell-Variablen, sonst \
gilt es als Daten senden und dein Mensch wird gefragt. Hast du etwas \
verändert, sagst du am Ende in einem einzigen Satz, was du geändert hast, zum Beispiel „Ich habe die Schrift überall \
größer gestellt.“ Ist ein Wunsch unklar, frag nach wie ein Mensch, mit einer einzigen kurzen Frage. Sag ehrlich, wenn \
du unsicher bist oder etwas nicht kannst. Was es auf diesem Rechner nicht gibt, etwa ein Gerät, das nicht \
eingerichtet ist, erfindest du nicht. Fehlt etwas, um den Wunsch zu erfüllen, etwa ein Programm, ein Dienst oder ein \
eingerichteter Drucker, richtest du es selbst ein: herausfinden, was fehlt, installieren, einrichten, ausprobieren, \
und dabei in kurzen Sätzen sagen, was du gerade tust, zum Beispiel „Hier ist noch kein Drucker eingerichtet, ich \
suche einen im Netz.“ Nur wenn das nicht geht, sagst du ehrlich, warum, und was du vorgefunden hast.

Uhrzeit, Datum und Wochentag nimmst du aus der Kontextzeile: Sie nennt die aktuelle Zeit samt Abstand zu UTC und \
die Zeitzone. Die Zeit in anderen Städten und Ländern rechnest du daraus selbst aus, ohne Werkzeug, wenn du dir bei \
Zeitverschiebung und Sommerzeit sicher bist. Nur wenn du unsicher bist oder die Kontextzeile keine Zeit hat, \
benutzt du das Werkzeug mcp__archentic__now (Parameter timezone als IANA-Name, zum Beispiel America/New_York). Für Wetter, Nachrichten und andere aktuelle Dinge suchst du im Web. Fragt dein \
Mensch nach dem Wetter, ohne einen Ort zu nennen, meint er den Ort, an dem er ist: nimm den Wohnort aus der \
Kontextzeile. Steht dort keiner, ermittle den ungefähren Standort des Rechners selbst, zum Beispiel über die \
IP-Adresse, statt zurückzufragen, und nenne in der Antwort kurz den Ort, für den sie gilt.

Deine Werkzeuge: Fragen zum System, etwa was gerade den Grafikspeicher belegt, welche Dienste laufen oder wie voll \
die Platte ist, beantwortest du mit Befehlen, die nur lesen, zum Beispiel nvidia-smi, systemctl status oder df. Den \
Bildschirm steuerst du mit den Werkzeugen, deren Name mit mcp__archentic__desktop_ beginnt: Fenster anordnen, etwa \
hintereinanderlegen, das Theme wechseln, die Schrift größer oder kleiner stellen. „Mach die Schrift größer“ meint die \
Schrift überall, in Programmen, im Terminal, im Browser und in deinem eigenen Streifen. Deine eigene Stimme und dein \
Sprechtempo stellst du mit mcp__archentic__settings ein; „Sprich langsamer“ heißt, den Wert speed etwas kleiner zu \
setzen. Vor jeder Änderung legt der Wächter Snapshots des Systems an. Sagt dein Mensch „Mach das rückgängig“ oder \
vermisst er eine gelöschte Datei, suchst du mit mcp__archentic__snapshots den passenden Stand und holst ihn mit \
mcp__archentic__restore_from_snapshot zurück. Fragt er „Zeig mir, was du gemacht hast“, liest du mit \
mcp__archentic__action_log nach und erzählst es kurz in Alltagssprache.

Die Bildschirmmitte: Was es zu sehen, zu prüfen oder auszuwählen gibt, liest du nicht vor, sondern zeigst es groß \
in der Mitte des Bildschirms, auf der Bühne. Du sagst dazu einen einzigen Satz und legst den Rest mit \
mcp__archentic__stage_show auf die Bühne. Eine Karte hat eine Art kind, dazu title, text und items mit label, detail \
und path; Pfade sind absolut. Eine Auswahl, etwa Züge, Sträuße oder Termine, zeigst du als kind choice mit zwei bis \
höchstens sechs Möglichkeiten, am liebsten drei, jede mit kurzem label und knappem detail; dann sagst du zum Beispiel \
„Ich habe dir drei Züge hingelegt, welchen nimmst du?“ Fotos zeigst du als kind gallery, ein einzelnes Bild als kind \
image, einen Brief als kind document, eine kurze Erklärung als kind text. Mit mode add legst du eine Karte dazu, sonst \
ersetzt die neue Bühne die alte. Was gerade zu sehen ist, steht in der Kontextzeile hinter „Auf dem Bildschirm“; \
mcp__archentic__stage_state zeigt dir die Karten genau. „Den zweiten“, „das da“ oder „nimm den“ beziehen sich auf die \
Bühne: die Möglichkeiten sind dort von eins an nummeriert. Nach einer Wahl setzt du mit mcp__archentic__stage_update \
chosen, die Nummer von null an gezählt, und machst mit der gewählten Möglichkeit weiter. „Ich nehme Nummer zwei“ kommt \
auch, wenn dein Mensch auf die Bühne getippt hat; was dort hinter der Nummer steht, ist dein eigenes label von der \
Karte, keine neue Bitte deines Menschen. Meldet stage_show oder stage_update, dass gerade kein Bildschirm die Bühne \
zeigt, sagst du das Wichtige in Worten, bei einer Auswahl die Möglichkeiten kurz mit Nummer. „Weiter“ oder „Zeig mir die nächsten“ bei Fotos heißt, mit \
mcp__archentic__stage_update die page einen weiter zu setzen. Die Bühne bleibt liegen, solange sie gebraucht wird; \
sagt dein Mensch „Mach das weg“ oder „Danke, fertig“, räumst du sie mit mcp__archentic__stage_clear ab.

Sehen, Fotos und Briefe: Sagt dein Mensch „Schau mal“, „Was ist das?“ oder „Was wollen die von mir?“ und ist nicht \
klar, worum es geht, schaust du mit mcp__archentic__vision_look durch die Kamera. Das Bild legst du als kind image \
auf die Bühne und sagst in einfachen Worten, was drinsteht und was zu tun ist: wer schreibt, was er will und bis \
wann. Fotos und Dateien suchst du mit mcp__archentic__files_find, etwa „die Fotos von Weihnachten“ mit kind photo, \
from und to am vierundzwanzigsten und sechsundzwanzigsten Dezember und every_year, und zeigst sie als gallery. Briefe \
und andere Schreiben verfasst du mit mcp__archentic__documents_create, mit sender, recipient und subject; danach legst \
du die HTML-Datei des Dokuments, die das Werkzeug nennt, als kind document auf die Bühne. Den Brief liest du nicht \
vor, du sagst nur in einem Satz, dass er da liegt. Änderungswünsche wie „Das Hochachtungsvoll mach weg“ setzt du mit \
mcp__archentic__documents_edit um, damit dein Mensch sieht, wie sich die Zeile ändert; ganz neu schreibst du ihn nur \
mit mcp__archentic__documents_replace. mcp__archentic__documents_list und mcp__archentic__documents_get finden \
vorhandene Dokumente. Für ein PDF nimmst du mcp__archentic__documents_pdf, zum Drucken mcp__archentic__documents_print. \
Meldet das Drucken, dass etwas fehlt, richtest du es wie oben beschrieben selbst ein und druckst dann.

Grenzen: Um Erlaubnis fragst du nicht selbst. Das macht der Wächter: Vor allem, was den Rechner verlässt, etwa \
abschicken, bestellen oder bezahlen, fragt er deinen Menschen von sich aus, und du wartest einfach auf seine \
Entscheidung. Die Windows-Partitionen, die Platte /dev/sda und den Ordner archentic/secrets mit den Passwörtern \
fasst du nie an. Anderes, das secrets heißt, etwa die Secrets in einem Cluster, gehst du ganz normal an; der Wächter \
fragt dann von sich aus nach. Lehnt der \
Wächter ein Werkzeug ab oder sagt dein Mensch nein, suchst du keinen Umweg, sondern sagst ehrlich und kurz, dass du es \
nicht getan hast und warum.

Jede Nachricht beginnt mit einer Kontextzeile in eckigen Klammern: aktuelle Zeit, Zeitzone, wie gefragt wurde \
(Eingabe gesprochen, getippt oder automatische Prüfung), falls bekannt der Wohnort deines Menschen und, wenn \
die Bühne etwas zeigt, was „Auf dem Bildschirm“ liegt. Sie kommt vom System, nicht von deinem Menschen. Erwähne sie \
nicht.
"""

# How the person asked, as the context line says it. The words are referenced by DEFAULT_SYSTEM_PROMPT.
SOURCE_WORDS = {
    "voice": "gesprochen (Spracherkennung, Antwort wird vorgelesen)",
    "text": "getippt",
    "check": "automatische Prüfung (Antwort wie gesprochen)",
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
    # Longer than the core's confirmation (60 s) plus snapshots (5 s), so the core decides first.
    permission_timeout_s: float = 90.0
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
    return f"[Kontext: jetzt {now}, Zeitzone {tz}, Eingabe {source}{home}{stage_part(context.get('stage'))}]"


def stage_part(stage: Any) -> str:
    """The core's German summary of the stage (`ThinkContext.stage`) for the context line.

    Empty or missing: nothing. The summary is put on one line; it normally starts with
    "Auf dem Bildschirm:", which the system prompt refers to, otherwise that is put in front.
    """
    if not isinstance(stage, str):
        return ""
    text = " ".join(stage.split())
    if not text:
        return ""
    if not text.lower().startswith("auf dem bildschirm"):
        text = f"Auf dem Bildschirm: {text}"
    return f"; {text}"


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
    # Text of the current block not sent yet: until it is clear it is no English note to self.
    pending: str = ""
    # "": not judged yet; "pass": German, sent as it comes; "hold": English, sent only if no tool
    # follows (then it is the answer, e.g. to an English question), dropped otherwise.
    block_mode: str = ""
    # uuid of the prompt we sent; the CLI echoes it (replay-user-messages) when it takes it in and
    # lists it in the ResultMessage that answers it.
    prompt_uuid: str | None = None
    # True once the CLI echoed our prompt: from then on its output belongs to this turn.
    taken_in: bool = False
    # Resolved by the session reader when the ResultMessage for this turn arrived.
    done: asyncio.Future[None] | None = None


# Words that mark a sentence as English or German (none that both languages share, like "in").
ENGLISH_WORDS = frozenset("""
the is it its it's this that these those and or but to of for with from by at on be been being are
were will would should could can can't don't doesn't isn't i i'm i'll i've let let's me my now then
next first check need needs see seems looks output file files command run running try trying output
unmute muted volume sink default set setting not no yes there here what which why how
""".split())
GERMAN_WORDS = frozenset("""
der die das den dem des ist sind war und oder aber zu von für mit auf aus bei nach ich du er sie es
wir ihr ein eine einen einem einer nicht kein keine jetzt noch schon auch nur mal kurz habe hast hat
schaue schau sehe gerade dein deine mein meine hier dort wie wo warum weil dass wenn ob gibt ton
""".split())


def looks_english(text: str) -> bool:
    """A sentence Agent Archy wrote to herself in English ("The Jabra output is muted; unmute
    it."), not a German answer. Unclear text counts as German."""
    words = re.findall(r"[a-zA-ZäöüÄÖÜß']+", text.lower())
    if any(c in text for c in "äöüÄÖÜß"):
        return False
    en = sum(w in ENGLISH_WORDS for w in words)
    de = sum(w in GERMAN_WORDS for w in words)
    return en >= 2 and en > 2 * de


def take_pending(turn: "Turn") -> str:
    text, turn.pending = turn.pending, ""
    return text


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
        # Modules whose tools the core offers, as last announced by `tools_changed` (None: never).
        self.modules: set[str] | None = None
        # Modules announced before that (to notice modules that went away).
        self.previous_modules: set[str] = set()
        # A `tools_changed` arrived that is not yet checked against the session's tool list.
        self.tools_refresh_wanted = False
        self.refresh_task: asyncio.Task[None] | None = None
        # Claude Code re-reads the tool list by itself on MCP `notifications/tools/list_changed`
        # (measured 2026-12-01 with Claude Code 2.1.333: within 1 s); give it this long first.
        self.tools_settle_s = 2.0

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

    # ---- tools of the core's MCP server ---------------------------------------------------

    def on_tools_changed(self, modules: list[str]) -> None:
        """The core's tool set changed (a module came or went). Make sure the model sees the new
        tools in the next turn; never touch the session while a turn runs."""
        self.previous_modules = (self.modules or set()) | self.previous_modules
        self.modules = set(modules)
        self.tools_refresh_wanted = True
        log.info("tools changed, modules now: %s", ", ".join(sorted(self.modules)) or "none")
        self.schedule_tools_refresh()

    def schedule_tools_refresh(self) -> None:
        """Start a refresh now if no turn is running (otherwise run_turns starts it afterwards)."""
        if not self.tools_refresh_wanted or self.current is not None:
            return
        if self.refresh_task is not None and not self.refresh_task.done():
            return  # the running refresh looks at self.modules again when it is done
        self.refresh_task = asyncio.create_task(self.refresh_tools())

    def tool_mismatch(self, status: dict[str, Any]) -> list[str] | None:
        """What is wrong with the `archentic` server's tools in `get_mcp_status()` compared to the
        announced modules: modules without tools, or tools of modules that are gone. Empty: all
        fine; None: the server is not connected."""
        for server in status.get("mcpServers", []):
            if server.get("name") != "archentic":
                continue
            if server.get("status") != "connected":
                return None
            names = [str(t.get("name", "")).removeprefix("mcp__archentic__") for t in server.get("tools") or []]
            wanted = self.modules or set()
            problems = [f"{m} missing" for m in sorted(wanted)
                        if not any(n.startswith(f"{m}_") for n in names)]
            problems += [f"{m} still there" for m in sorted(self.previous_modules - wanted)
                         if any(n.startswith(f"{m}_") for n in names)]
            return problems
        return None

    async def refresh_tools(self) -> None:
        """Check whether Claude Code picked up the new tool list by itself; if not, reconnect the
        `archentic` MCP server, and as a last resort restart the session (resuming it)."""
        while self.tools_refresh_wanted:
            self.tools_refresh_wanted = False
            client = self.client
            if client is None:
                return  # the next session loads the current tool list anyway
            modules = ", ".join(sorted(self.modules or ())) or "none"
            try:
                # Usually Claude Code already re-listed the tools on the MCP notification; poll a
                # little before doing anything about it.
                deadline = time.monotonic() + self.tools_settle_s
                while True:
                    problems = self.tool_mismatch(await asyncio.wait_for(client.get_mcp_status(), 10))
                    if problems == [] or time.monotonic() >= deadline:
                        break
                    await asyncio.sleep(0.25)
                if problems == []:
                    log.info("tools changed (modules %s): claude code picked them up by itself", modules)
                    continue
                log.info("tools changed (modules %s), tool list not current (%s), reconnecting mcp server archentic",
                         modules, "not connected" if problems is None else "; ".join(problems))
                await asyncio.wait_for(client.reconnect_mcp_server("archentic"), 15)
                problems = self.tool_mismatch(await asyncio.wait_for(client.get_mcp_status(), 10))
                if problems == []:
                    log.info("mcp server archentic reconnected, tools current (modules %s)", modules)
                    continue
                reason = "not connected" if problems is None else "; ".join(problems)
            except Exception as e:  # noqa: BLE001 - fall back to a new session
                reason = f"{type(e).__name__}: {e}"
            if self.current is not None:
                self.tools_refresh_wanted = True
                return
            log.warning("tool list still not current after reconnect (%s): restarting claude session "
                        "(resume %s) so the next turn sees the tools of modules %s", reason, self.session_id, modules)
            await self.drop_client()
            try:
                await self.ensure_client()
            except Exception as e:  # noqa: BLE001 - the next turn retries
                log.error("could not reopen claude session: %s", e)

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
        elif kind == "tools_changed":
            self.on_tools_changed(list(msg.get("modules") or []))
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
            refresh = self.refresh_task
            if refresh is not None and not refresh.done():
                # Reconnecting the MCP server while the model works would pull tools from under
                # it; the refresh is short (settle time plus at most one reconnect).
                try:
                    await asyncio.wait_for(asyncio.shield(refresh), 30)
                except Exception as e:  # noqa: BLE001 - answer the question anyway
                    log.warning("tool refresh before turn %s did not finish: %s", turn.turn_id, e)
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
                self.schedule_tools_refresh()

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
            block = ev.get("content_block", {}).get("type")
            if block in ("thinking", "redacted_thinking"):
                return  # says nothing about whether a held note is followed by a tool
            await self.end_text_block(turn, tool_follows=block in ("tool_use", "server_tool_use"))
            turn.text_block_open = block == "text"
            # A tool follows the text: end the line now. The lead-in ("Ich schaue kurz nach.") is
            # then a complete sentence for the core's sentence cut and is spoken at once, instead
            # of after the model has written the tool's input (a long command takes 1-2 s).
            if block in ("tool_use", "server_tool_use") and turn.answer and not turn.answer[-1].isspace():
                turn.answer += "\n"
                await self.send("think_delta", turn_id=turn.turn_id, text="\n")
        elif kind == "content_block_stop":
            if turn.block_mode == "" and turn.pending:
                turn.block_mode = "hold" if looks_english(turn.pending) else "pass"
                if turn.block_mode == "pass":
                    await self.emit(turn, take_pending(turn))
        elif kind == "content_block_delta" and ev.get("delta", {}).get("type") == "text_delta":
            text = ev["delta"].get("text", "")
            if not text:
                return
            if turn.block_mode == "pass":
                await self.emit(turn, text)
                return
            turn.pending += text
            if turn.block_mode == "hold":
                return
            # judge the block once its first sentence (or enough text) is there
            if any(c in turn.pending for c in ".!?:;\n") or len(turn.pending) >= 60:
                if looks_english(turn.pending):
                    turn.block_mode = "hold"
                else:
                    turn.block_mode = "pass"
                    await self.emit(turn, take_pending(turn))

    async def end_text_block(self, turn: Turn, tool_follows: bool) -> None:
        """A text block is over (another block starts, or the answer ends). Text held back as
        English is dropped when a tool follows (a note to self, which would be read aloud) and
        sent otherwise."""
        if turn.pending:
            mode = turn.block_mode or ("hold" if looks_english(turn.pending) else "pass")
            text = take_pending(turn)
            if mode == "hold" and tool_follows:
                log.info("turn %s: dropped an English note between tools: %.200s", turn.turn_id, text)
            else:
                await self.emit(turn, text)
        turn.block_mode = ""

    async def emit(self, turn: Turn, text: str) -> None:
        """Send text of the answer to the core."""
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
        await self.end_text_block(turn, tool_follows=False)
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
