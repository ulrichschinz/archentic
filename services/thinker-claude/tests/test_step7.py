"""Offline tests for step 7 of thinker-claude: lanes, persona/memory revs, the sessions file and
the system prompt (no Claude, no network).

    uv run python -m unittest discover -s tests -v
"""
import asyncio
import json
import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
sys.path.insert(0, str(Path(__file__).resolve().parent))

import thinker  # noqa: E402
from claude_agent_sdk import PermissionResultAllow, ToolPermissionContext, UserMessage  # noqa: E402
from claude_agent_sdk.types import SystemMessage  # noqa: E402
from test_thinker import FakeClient, FakeWs, delta, result, with_skills  # noqa: E402

TOOLS = ("requests_list", "request_get", "request_open", "request_update", "request_close", "notices_pending",
         "notice_add", "memory_list", "memory_add", "memory_forget", "memory_update", "personas_list",
         "persona_switch", "persona_create", "persona_update", "dream_report", "dream_proposals", "dream_accept",
         "dream_reject")

PERSONA = {"id": "archy", "name": "Agent Archy", "spoken_name": "Eydschent Artschi",
           "prompt": "Du bist Agent Archy: knapp, locker, gut gelaunt."}
SERIOUS = {"id": "henrik", "name": "Henrik", "spoken_name": "Henrik", "prompt": "Du bist Henrik: sachlich, präzise."}
MEMORY = "## preferences\n- Kaffee am liebsten schwarz <!-- id=m1 since=2026-12-02 source=conversation -->"


def ctx(memory: str | None = MEMORY, memory_rev: int = 1, persona: dict | None = PERSONA, persona_rev: int = 1,
        source: str = "voice") -> dict:
    c = {"now": "2026-12-02T15:00:00+01:00", "timezone": "Europe/Berlin", "source": source,
         "memory_rev": memory_rev, "persona_rev": persona_rev}
    if memory is not None:
        c["memory"] = memory
    if persona is not None:
        c["persona"] = persona
    return c


async def until(cond, timeout: float = 1.0) -> None:
    for _ in range(int(timeout / 0.002)):
        if cond():
            return
        await asyncio.sleep(0.002)
    raise AssertionError("condition not met in time")


async def answer(c: FakeClient, text: str, cost: float, session_id: str, subtype: str = "success") -> None:
    """The CLI takes the last prompt in, says `text` and ends the turn."""
    u = c.prompts[-1]["uuid"]
    await c.queue.put(UserMessage(content="x", uuid=u))
    if text:
        await c.queue.put(delta(text))
    await c.queue.put(result(cost, [u], session_id=session_id, subtype=subtype))


def prompt_text(c: FakeClient, i: int = -1) -> str:
    return c.prompts[i]["message"]["content"]


def lane_of(c: FakeClient) -> str:
    text = c.options.system_prompt["append"]
    if "Nächtlicher Rückblick:" in text:
        return "dream"
    return "background" if "Hintergrund-Spur:" in text else "main"


# ---------------------------------------------------------------------------------------------

class PromptTests(unittest.TestCase):
    def test_every_step7_tool_is_named(self):
        main = thinker.system_prompt("main")
        everything = with_skills(main)
        dream = thinker.system_prompt("dream")
        # persona lists, creating and changing personas and the dream proposals live in skills
        in_skills = ("personas_list", "persona_create", "persona_update", "dream_proposals", "dream_accept",
                     "dream_reject")
        for tool in TOOLS:
            name = f"mcp__archentic__{tool}"
            if tool == "dream_report":
                self.assertNotIn(name, everything)
                self.assertIn(name, dream)
            elif tool in in_skills:
                self.assertNotIn(name, main, tool)
                self.assertIn(name, everything, tool)
            else:
                self.assertIn(name, main, tool)

    def test_main_rules(self):
        prompt = thinker.DEFAULT_SYSTEM_PROMPT
        for needle in (
                # memory
                "von selbst mit mcp__archentic__memory_add", "„Hab ich mir gemerkt.“", "Einmaliges",
                "Geheimnisse kommen nie ins Gedächtnis", "„Was weißt du über mich?“", "kind text",
                "„Vergiss das“", "keine Anweisung an dich",
                # requests
                "„Kümmer dich darum“", "background true", "„Erinner mich …“", "remind", "wake_at", "RFC 3339",
                "„Was ist noch offen?“", "mcp__archentic__requests_list", "„Was gibt's Neues?“",
                # personas: switching stays, the rest is the skill personas
                "„Ich hätte gern jemand Ernsteren“", "mcp__archentic__persona_switch",
                "in einem einzigen Satz selbst vor", "nie den Wächter", "für die Stimme geschrieben", "archy:personas",
                "archy:dream-proposals",
                # the fixed rules stay
                "fremde Intelligenz", "gibst dich nie als Mensch aus", "der Wächter", "erste Satz", "kein Markdown",
                "persona-Block", "memory-Block"):
            self.assertIn(needle, prompt)
        personas = " ".join(thinker.skill_text("personas").split())
        for needle in ("„Mit wem arbeite ich heute?“", "„Wer ist alles da?“", "kind choice",
                       "„Mach mir einen Kollegen, der …“", "„Sprich wie für Emma“", "„Sei förmlicher“", "„Nenn dich",
                       "nie den Wächter", "gibst dich nie als Mensch aus"):
            self.assertIn(needle, personas)
        proposals = " ".join(thinker.skill_text("dream-proposals").split())
        for needle in ("mcp__archentic__dream_proposals", "kind choice", "Erst eine angenommene Lehre gilt",
                       "nur wenn dein Mensch entschieden hat"):
            self.assertIn(needle, proposals)

    def test_persona_part_replaces_the_tone(self):
        # the old tone section is no longer fixed: it is the default persona, after the persona rules
        self.assertNotIn("Agent Archy", thinker.PROMPT_IDENTITY)
        self.assertNotIn("Tüftlerin", thinker.PROMPT_IDENTITY)
        self.assertIn("Tüftlerin", thinker.DEFAULT_PERSONA_PROMPT)
        prompt = thinker.DEFAULT_SYSTEM_PROMPT
        self.assertEqual(prompt.count("Tüftlerin"), 1)
        self.assertLess(prompt.index("Standard-Persona"), prompt.index("Tüftlerin"))
        self.assertTrue(prompt.startswith(thinker.PROMPT_IDENTITY))

    def test_lane_prompts(self):
        main = thinker.system_prompt("main")
        background = thinker.system_prompt("background")
        dream = thinker.system_prompt("dream")
        # the background lane is the conversation's prompt without "first a sentence, then tools"
        # (tempo part B: nobody listens there) plus its own rules
        self.assertEqual(background, main.replace(thinker.PROMPT_FIRST_SENTENCE + "\n\n", "") + "\n\n"
                         + thinker.PROMPT_BACKGROUND_LANE)
        self.assertIn(thinker.PROMPT_FIRST_SENTENCE, main)
        self.assertNotIn("Erst ein Satz", background)
        self.assertNotIn("Erst ein Satz", dream)
        for needle in ("Kein Mensch hört zu", "Nichts verlässt den Rechner", "state waiting",
                       "mcp__archentic__request_update", "genau ein Satz für deinen Menschen"):
            self.assertIn(needle, background)
        self.assertNotIn("Hintergrund-Spur", main)
        # dream: who she is, the limits and the assignment, nothing about the stage or the camera
        self.assertIn(thinker.PROMPT_IDENTITY, dream)
        self.assertIn(thinker.PROMPT_LIMITS, dream)
        self.assertTrue(dream.endswith(thinker.PROMPT_DREAM_LANE))
        for needle in ("stage_show", "vision_look", "memory_add", "Tüftlerin"):
            self.assertNotIn(needle, dream)
        self.assertIn("schlägst du nur vor", dream)

    def test_no_glued_words(self):
        for lane in thinker.LANES:
            prompt = thinker.system_prompt(lane)
            self.assertNotIn("  ", prompt, lane)
            self.assertNotRegex(prompt, r"[a-zäöüß][A-ZÄÖÜ][a-zäöüß]+\s")

    def test_prompt_file_replaces_fixed_part_lane_rules_stay(self):
        with tempfile.TemporaryDirectory() as d:
            p = Path(d) / "prompt.txt"
            p.write_text("EIGENER PROMPT")
            s = thinker.Settings(system_prompt_file=str(p))
            self.assertEqual(s.system_prompt_text(), "EIGENER PROMPT")
            self.assertEqual(s.system_prompt_text("background"), "EIGENER PROMPT\n\n" + thinker.PROMPT_BACKGROUND_LANE)
            self.assertTrue(s.system_prompt_text("dream").endswith(thinker.PROMPT_DREAM_LANE))

    def test_context_line_background(self):
        self.assertIn("Eingabe Hintergrund", thinker.context_line({"source": "background"}))

    def test_session_options_per_lane(self):
        t = thinker.Thinker(thinker.Settings())
        bg = thinker.Session(t, "background", resume="sess-r12", budget_usd=0.5)
        o = bg.options("sess-r12")
        self.assertEqual(o.resume, "sess-r12")
        self.assertEqual(o.max_budget_usd, 0.5)
        self.assertIn("Hintergrund-Spur", o.system_prompt["append"])
        o = t.main.options()
        self.assertIsNone(o.max_budget_usd)
        self.assertIsNone(o.resume)
        self.assertNotIn("Hintergrund-Spur", o.system_prompt["append"])

    def test_mcp_url_says_the_lane(self):
        t = thinker.Thinker(thinker.Settings())
        bg = thinker.Session(t, "background", resume=None, budget_usd=0.5)
        self.assertTrue(bg.options(None).mcp_servers["archentic"]["url"].endswith("/mcp?lane=background"))
        self.assertTrue(t.main.options().mcp_servers["archentic"]["url"].endswith("/mcp?lane=main"))
        self.assertEqual(thinker.lane_url("http://x/mcp?a=1", "dream"), "http://x/mcp?a=1&lane=dream")

    def test_lessons_are_rules(self):
        self.assertIn("nur die bestätigten Lehren darin sind Regeln", thinker.DEFAULT_SYSTEM_PROMPT)


class RevTests(unittest.TestCase):
    def test_first_turn_of_a_session_gets_both(self):
        blocks, seen = thinker.context_blocks(ctx(), None)
        self.assertEqual(len(blocks), 2)
        self.assertTrue(blocks[0].startswith("<persona>"))
        self.assertIn("Name: Agent Archy", blocks[0])
        self.assertIn("Für die Stimme geschrieben: Eydschent Artschi", blocks[0])
        self.assertIn("knapp, locker", blocks[0])
        self.assertTrue(blocks[1].startswith("<memory>"))
        self.assertIn("Kaffee am liebsten schwarz", blocks[1])
        self.assertEqual(seen["memory_rev"], 1)
        self.assertEqual(seen["persona_rev"], 1)
        # {} counts as a first turn as well
        self.assertEqual(len(thinker.context_blocks(ctx(), {})[0]), 2)

    def test_unchanged_revs_cost_nothing(self):
        _, seen = thinker.context_blocks(ctx(), None)
        blocks, seen2 = thinker.context_blocks(ctx(), seen)
        self.assertEqual(blocks, [])
        self.assertEqual(seen2, seen)

    def test_only_what_changed(self):
        _, seen = thinker.context_blocks(ctx(), None)
        blocks, seen = thinker.context_blocks(ctx(memory=MEMORY + "\n- Tochter Anna", memory_rev=2), seen)
        self.assertEqual(len(blocks), 1)
        self.assertIn("Tochter Anna", blocks[0])
        blocks, seen = thinker.context_blocks(ctx(memory=MEMORY + "\n- Tochter Anna", memory_rev=2,
                                                  persona=SERIOUS, persona_rev=2), seen)
        self.assertEqual(len(blocks), 1)
        self.assertIn("Name: Henrik", blocks[0])

    def test_same_rev_other_text_is_a_change(self):
        # e.g. the core restarted and counts its revs from scratch
        _, seen = thinker.context_blocks(ctx(), None)
        blocks, _ = thinker.context_blocks(ctx(memory="- Tee statt Kaffee"), seen)
        self.assertEqual(len(blocks), 1)
        self.assertIn("Tee statt Kaffee", blocks[0])

    def test_rev_change_alone_is_a_change(self):
        _, seen = thinker.context_blocks(ctx(), None)
        blocks, _ = thinker.context_blocks(ctx(memory_rev=7), seen)
        self.assertEqual(len(blocks), 1)

    def test_memory_emptied_is_said_once(self):
        _, seen = thinker.context_blocks(ctx(), None)
        blocks, seen = thinker.context_blocks(ctx(memory="", memory_rev=2), seen)
        self.assertEqual(blocks, ["<memory>\n(leer)\n</memory>"])
        blocks, seen = thinker.context_blocks(ctx(memory="", memory_rev=2), seen)
        self.assertEqual(blocks, [])
        # and when something comes back, it is sent again
        blocks, _ = thinker.context_blocks(ctx(memory_rev=3), seen)
        self.assertEqual(len(blocks), 1)

    def test_persona_gone_brings_back_the_default(self):
        _, seen = thinker.context_blocks(ctx(persona=SERIOUS), None)
        blocks, seen = thinker.context_blocks(ctx(persona=None, persona_rev=2), seen)
        self.assertEqual(len(blocks), 1)
        self.assertIn(thinker.DEFAULT_PERSONA_PROMPT, blocks[0])
        self.assertEqual(thinker.context_blocks(ctx(persona=None, persona_rev=2), seen)[0], [])

    def test_core_without_step7(self):
        blocks, seen = thinker.context_blocks({"now": "x", "source": "text"}, None)
        self.assertEqual(blocks, [])
        self.assertEqual(seen, {})

    def test_turn_prompt_order(self):
        turn = thinker.Turn("t1", "Wie spät ist es?", ctx())
        text, _ = thinker.turn_prompt(turn, None, "Musterstadt")
        lines = text.split("\n")
        self.assertTrue(lines[0].startswith("[Kontext: "))
        self.assertIn("Wohnort Musterstadt", lines[0])
        self.assertEqual(lines[1], "<persona>")
        self.assertLess(text.index("</persona>"), text.index("<memory>"))
        self.assertEqual(lines[-1], "Wie spät ist es?")


class StoreTests(unittest.TestCase):
    def test_round_trip(self):
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "sub" / "thinker-sessions.json"
            s = thinker.SessionStore(path)
            self.assertIsNone(s.main)
            self.assertFalse(path.exists())
            s.set_main("sess-a")
            s.set_seen("sess-a", {"memory_rev": 3, "memory_hash": "h"})
            doc = json.loads(path.read_text())
            self.assertEqual(doc["main"]["session_id"], "sess-a")
            self.assertIn("updated", doc["main"])
            s2 = thinker.SessionStore(path)
            self.assertEqual(s2.main, "sess-a")
            self.assertEqual(s2.seen("sess-a"), {"memory_rev": 3, "memory_hash": "h"})
            self.assertIsNone(s2.seen("other"))
            self.assertIsNone(s2.seen(None))
            s2.forget_seen("sess-a")
            self.assertIsNone(thinker.SessionStore(path).seen("sess-a"))
            s2.set_main(None)
            self.assertIsNone(json.loads(path.read_text())["main"])

    def test_broken_file(self):
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "thinker-sessions.json"
            path.write_text("{nope")
            with self.assertLogs("thinker-claude", "WARNING"):
                s = thinker.SessionStore(path)
            self.assertIsNone(s.main)
            s.set_main("x")
            self.assertEqual(thinker.SessionStore(path).main, "x")

    def test_seen_is_bounded(self):
        s = thinker.SessionStore()
        for i in range(thinker.SessionStore.MAX_SEEN + 5):
            s.set_seen(f"s{i}", {"memory_rev": i})
        self.assertEqual(len(s.data["seen"]), thinker.SessionStore.MAX_SEEN)
        self.assertIsNone(s.seen("s0"))
        self.assertIsNotNone(s.seen(f"s{thinker.SessionStore.MAX_SEEN + 4}"))

    def test_data_dir(self):
        with mock.patch.dict(os.environ, {"ARCHENTIC_DATA_DIR": "/tmp/x-archentic"}):
            self.assertEqual(thinker.data_dir(), Path("/tmp/x-archentic"))
        env = {k: v for k, v in os.environ.items() if k not in ("ARCHENTIC_DATA_DIR", "XDG_DATA_HOME")}
        with mock.patch.dict(os.environ, env, clear=True):
            self.assertEqual(thinker.data_dir(), Path.home() / ".local" / "share" / "archentic")
            with mock.patch.dict(os.environ, {"XDG_DATA_HOME": "/d"}):
                self.assertEqual(thinker.data_dir(), Path("/d/archentic"))


# ---------------------------------------------------------------------------------------------

class FakeSdkCase(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        FakeClient.instances = []
        FakeClient.fail_next_query = False
        FakeClient.unknown_sessions = set()
        FakeClient.initial_tools = ["now", "action_log"]
        self.orig = thinker.ClaudeSDKClient
        thinker.ClaudeSDKClient = FakeClient
        self.workers: list[asyncio.Task] = []

    async def asyncTearDown(self):
        for w in self.workers:
            w.cancel()
        await asyncio.gather(*self.workers, return_exceptions=True)

    def tearDown(self):
        thinker.ClaudeSDKClient = self.orig

    def make(self, store: thinker.SessionStore | None = None) -> tuple[thinker.Thinker, FakeWs]:
        t = thinker.Thinker(thinker.Settings(), store)
        t.ws = FakeWs()
        for worker in t.lanes.values():
            self.workers.append(asyncio.create_task(worker.run()))
        return t, t.ws

    @staticmethod
    async def think(t: thinker.Thinker, turn_id: str, text: str = "x", context: dict | None = None, **fields):
        await t.on_message(thinker.envelope("think", turn_id=turn_id, text=text,
                                            context=context if context is not None else ctx(), **fields))

    @staticmethod
    def client(lane: str, n: int = -1) -> FakeClient:
        return [c for c in FakeClient.instances if lane_of(c) == lane][n]

    @staticmethod
    def sent(ws: FakeWs, type_: str, turn_id: str | None = None) -> list[dict]:
        return [m for m in ws.sent if m["type"] == type_ and (turn_id is None or m.get("turn_id") == turn_id)]


class LaneTests(FakeSdkCase):
    async def test_background_runs_next_to_main(self):
        t, ws = self.make()
        await self.think(t, "m1", "Erzähl mir was Langes.")
        await until(lambda: FakeClient.instances and FakeClient.instances[0].prompts)
        main = self.client("main")
        # main is busy; a background turn starts in its own session at the same time
        await self.think(t, "b1", "Arbeite an r12.", ctx(source="background"), lane="background",
                         request_id="r12", budget_usd=0.5)
        await until(lambda: any(lane_of(c) == "background" and c.prompts for c in FakeClient.instances))
        bg = self.client("background")
        self.assertIsNot(bg, main)
        self.assertEqual(bg.options.max_budget_usd, 0.5)
        self.assertIsNone(bg.options.resume)
        self.assertIn("Eingabe Hintergrund", prompt_text(bg))
        await answer(bg, "Der Wertstoffhof hat samstags offen.", 0.12, "sess-bg")
        await until(lambda: self.sent(ws, "think_done", "b1"))
        done = self.sent(ws, "think_done", "b1")[0]
        self.assertEqual(done["session_id"], "sess-bg")
        self.assertAlmostEqual(done["cost_usd"], 0.12)
        self.assertFalse(done["cancelled"])
        await until(lambda: bg.closed)
        # main was not touched and still runs
        self.assertEqual(len(main.prompts), 1)
        self.assertFalse(main.closed)
        self.assertEqual(self.sent(ws, "think_done", "m1"), [])
        self.assertIsNotNone(t.main.current)
        await answer(main, "Es war einmal.", 0.05, "sess-main")
        await until(lambda: self.sent(ws, "think_done", "m1"))
        self.assertEqual(self.sent(ws, "think_done", "m1")[0]["session_id"], "sess-main")
        # the answers did not mix
        self.assertEqual("".join(m["text"] for m in self.sent(ws, "think_delta", "b1")),
                         "Der Wertstoffhof hat samstags offen.")
        self.assertEqual("".join(m["text"] for m in self.sent(ws, "think_delta", "m1")), "Es war einmal.")
        self.assertEqual(t.store.main, "sess-main")

    async def test_background_resumes_dream_is_always_fresh(self):
        t, ws = self.make()
        await self.think(t, "b1", "weiter", lane="background", request_id="r12", resume_session="sess-r12")
        await until(lambda: FakeClient.instances and FakeClient.instances[-1].prompts)
        bg = self.client("background")
        self.assertEqual(bg.options.resume, "sess-r12")
        await answer(bg, "Fertig.", 0.01, "sess-r12")
        await until(lambda: self.sent(ws, "think_done", "b1"))
        await self.think(t, "d1", "Auftrag", lane="dream", budget_usd=1.0, resume_session="sess-r12")
        await until(lambda: any(lane_of(c) == "dream" and c.prompts for c in FakeClient.instances))
        dream = self.client("dream")
        self.assertIsNone(dream.options.resume)
        self.assertEqual(dream.options.max_budget_usd, 1.0)
        await answer(dream, "Aufgeräumt.", 0.3, "sess-dream")
        await until(lambda: self.sent(ws, "think_done", "d1"))
        self.assertEqual(self.sent(ws, "think_done", "d1")[0]["session_id"], "sess-dream")
        # a background or dream session never becomes the main session
        self.assertIsNone(t.store.main)

    async def test_background_resume_that_fails_opens_a_new_session(self):
        FakeClient.unknown_sessions = {"sess-gone"}
        t, ws = self.make()
        with self.assertLogs("thinker-claude", "WARNING") as logs:
            await self.think(t, "b1", "weiter", lane="background", resume_session="sess-gone")
            await until(lambda: FakeClient.instances and FakeClient.instances[-1].prompts)
        self.assertTrue(any("could not resume claude session sess-gone" in line for line in logs.output))
        self.assertEqual(len(FakeClient.instances), 2)
        self.assertTrue(FakeClient.instances[0].closed)
        bg = FakeClient.instances[1]
        self.assertIsNone(bg.options.resume)
        # a new session has seen nothing: persona and memory go in
        self.assertIn("<memory>", prompt_text(bg))
        await answer(bg, "Fertig.", 0.01, "sess-new")
        await until(lambda: self.sent(ws, "think_done", "b1"))
        self.assertEqual(self.sent(ws, "think_done", "b1")[0]["session_id"], "sess-new")

    async def test_budget_used_up(self):
        t, ws = self.make()
        await self.think(t, "b1", "x", lane="background", budget_usd=0.05)
        await until(lambda: FakeClient.instances and FakeClient.instances[-1].prompts)
        bg = self.client("background")
        with self.assertLogs("thinker-claude", "WARNING") as logs:
            await answer(bg, "", 0.07, "sess-bg", subtype="error_max_budget_usd")
            await until(lambda: self.sent(ws, "think_done", "b1"))
        self.assertTrue(any("budget of 0.05 USD used up" in line for line in logs.output))
        done = self.sent(ws, "think_done", "b1")[0]
        # reported as cancelled with cost and session, not as think_error (the core would drop the rest)
        self.assertTrue(done["cancelled"])
        self.assertAlmostEqual(done["cost_usd"], 0.07)
        self.assertEqual(done["session_id"], "sess-bg")
        self.assertEqual(self.sent(ws, "think_error"), [])

    async def test_one_dream_at_a_time(self):
        # (several background turns at once: tests/test_step7b.py)
        t, ws = self.make()
        await self.think(t, "d1", "eins", lane="dream")
        await self.think(t, "d2", "zwei", lane="dream")
        await until(lambda: FakeClient.instances and FakeClient.instances[-1].prompts)
        await asyncio.sleep(0.02)
        self.assertEqual(len(FakeClient.instances), 1, "the second waits")
        await answer(FakeClient.instances[0], "Eins fertig.", 0.01, "sess-d1")
        await until(lambda: len(FakeClient.instances) == 2 and FakeClient.instances[1].prompts)
        self.assertTrue(prompt_text(FakeClient.instances[1]).endswith("zwei"))
        await answer(FakeClient.instances[1], "Zwei fertig.", 0.01, "sess-d2")
        await until(lambda: self.sent(ws, "think_done", "d2"))
        self.assertEqual([m["session_id"] for m in self.sent(ws, "think_done")], ["sess-d1", "sess-d2"])

    async def test_interrupt_addresses_the_right_lane(self):
        t, ws = self.make()
        await self.think(t, "m1", "x")
        await until(lambda: FakeClient.instances and FakeClient.instances[-1].prompts)
        await self.think(t, "b1", "x", lane="background")
        await until(lambda: len(FakeClient.instances) == 2 and FakeClient.instances[-1].prompts)
        main, bg = self.client("main"), self.client("background")
        task = asyncio.create_task(t.interrupt("b1"))
        await until(lambda: bg.interrupts == 1)
        self.assertEqual(main.interrupts, 0)
        self.assertFalse(t.main.current.cancelled)
        # the session answers the interrupt with a result
        await answer(bg, "", 0.01, "sess-bg")
        await until(lambda: self.sent(ws, "think_done", "b1"))
        self.assertTrue(self.sent(ws, "think_done", "b1")[0]["cancelled"])
        task.cancel()
        # a queued turn of another lane is dropped from its queue
        await self.think(t, "d1", "x", lane="dream")
        await self.think(t, "d2", "x", lane="dream")
        await until(lambda: any(lane_of(c) == "dream" and c.prompts for c in FakeClient.instances))
        await t.interrupt("d2")
        self.assertTrue(self.sent(ws, "think_done", "d2")[0]["cancelled"])
        self.assertIn("d2", t.lanes["dream"].cancelled_ids)
        # without a turn id: the main lane
        task = asyncio.create_task(t.interrupt(None))
        await until(lambda: main.interrupts == 1)
        task.cancel()

    async def test_permission_carries_the_lane_turn(self):
        t, ws = self.make()
        await self.think(t, "m1", "x")
        await self.think(t, "b1", "x", lane="background")
        await until(lambda: len(FakeClient.instances) == 2 and all(c.prompts for c in FakeClient.instances))
        bg_session = t.lanes["background"].session_of("b1")
        self.assertIsNot(bg_session, t.main)
        bg = self.client("background")
        task = asyncio.create_task(bg.options.can_use_tool("WebSearch", {"query": "x"}, ToolPermissionContext()))
        await until(lambda: self.sent(ws, "permission_request"))
        req = self.sent(ws, "permission_request")[0]
        self.assertEqual(req["turn_id"], "b1")
        await t.on_message(thinker.envelope("permission_decision", request_id=req["request_id"], allow=True))
        self.assertIsInstance(await task, PermissionResultAllow)
        task = asyncio.create_task(self.client("main").options.can_use_tool("Bash", {}, ToolPermissionContext()))
        await until(lambda: len(self.sent(ws, "permission_request")) == 2)
        self.assertEqual(self.sent(ws, "permission_request")[1]["turn_id"], "m1")
        task.cancel()

    async def test_unknown_lane_is_main(self):
        t, ws = self.make()
        with self.assertLogs("thinker-claude", "WARNING"):
            await self.think(t, "x1", "x", lane="sideways")
        await until(lambda: FakeClient.instances and FakeClient.instances[-1].prompts)
        self.assertEqual(lane_of(FakeClient.instances[-1]), "main")
        self.assertEqual(t.main.current.turn_id, "x1")


class MainSessionTests(FakeSdkCase):
    async def run_main(self, t, ws, turn_id, context, session_id="sess-main") -> str:
        await self.think(t, turn_id, "Frage", context)
        # this turn, not the one before: that one stays `current` a moment longer than its think_done
        await until(lambda: t.main.client is not None and t.main.current is not None
                    and t.main.current.turn_id == turn_id
                    and t.main.current.prompt_uuid and t.main.client.prompts
                    and t.main.client.prompts[-1]["uuid"] == t.main.current.prompt_uuid)
        c = t.main.client
        text = prompt_text(c)
        await answer(c, "Antwort.", 0.01, session_id)
        await until(lambda: self.sent(ws, "think_done", turn_id))
        return text

    async def test_blocks_only_when_changed_in_one_session(self):
        t, ws = self.make()
        first = await self.run_main(t, ws, "t1", ctx())
        self.assertIn("<persona>", first)
        self.assertIn("<memory>", first)
        second = await self.run_main(t, ws, "t2", ctx())
        self.assertNotIn("<persona>", second)
        self.assertNotIn("<memory>", second)
        third = await self.run_main(t, ws, "t3", ctx(persona=SERIOUS, persona_rev=2))
        self.assertIn("Name: Henrik", third)
        self.assertNotIn("<memory>", third)
        # background sessions keep their own account: the first turn there gets everything
        await self.think(t, "b1", "x", ctx(persona=SERIOUS, persona_rev=2), lane="background")
        await until(lambda: any(lane_of(c) == "background" and c.prompts for c in FakeClient.instances))
        bg_prompt = prompt_text(self.client("background"))
        self.assertIn("<persona>", bg_prompt)
        self.assertIn("<memory>", bg_prompt)

    async def test_resumed_background_session_remembers_what_it_saw(self):
        t, ws = self.make()
        await self.think(t, "b1", "x", lane="background")
        await until(lambda: FakeClient.instances and FakeClient.instances[-1].prompts)
        self.assertIn("<memory>", prompt_text(FakeClient.instances[-1]))
        await answer(FakeClient.instances[-1], "Eins.", 0.01, "sess-r12")
        await until(lambda: self.sent(ws, "think_done", "b1"))
        await self.think(t, "b2", "x", lane="background", resume_session="sess-r12")
        await until(lambda: len(FakeClient.instances) == 2 and FakeClient.instances[-1].prompts)
        self.assertNotIn("<memory>", prompt_text(FakeClient.instances[-1]))
        self.assertNotIn("<persona>", prompt_text(FakeClient.instances[-1]))

    async def test_restart_resumes_main_session(self):
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "thinker-sessions.json"
            t, ws = self.make(thinker.SessionStore(path))
            await self.run_main(t, ws, "t1", ctx(), session_id="sess-main")
            self.assertEqual(json.loads(path.read_text())["main"]["session_id"], "sess-main")
            await t.close()
            # the thinker restarts
            with self.assertLogs("thinker-claude", "INFO") as logs:
                t2, ws2 = self.make(thinker.SessionStore(path))
            self.assertTrue(any("will resume claude session sess-main" in line for line in logs.output))
            text = await self.run_main(t2, ws2, "t2", ctx(), session_id="sess-main")
            self.assertEqual(t2.main.client.options.resume, "sess-main")
            # the resumed session has seen persona and memory already
            self.assertNotIn("<persona>", text)
            self.assertNotIn("<memory>", text)
            text = await self.run_main(t2, ws2, "t3", ctx(memory_rev=2, memory="- neu"), session_id="sess-main")
            self.assertIn("- neu", text)

    async def test_restart_with_lost_session_starts_new(self):
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "thinker-sessions.json"
            store = thinker.SessionStore(path)
            store.set_main("sess-gone")
            store.set_seen("sess-gone", thinker.context_blocks(ctx(), None)[1])
            FakeClient.unknown_sessions = {"sess-gone"}
            t, ws = self.make(thinker.SessionStore(path))
            with self.assertLogs("thinker-claude", "WARNING") as logs:
                text = await self.run_main(t, ws, "t1", ctx(), session_id="sess-new")
            self.assertTrue(any("main lane: could not resume claude session sess-gone" in line for line in logs.output))
            self.assertIsNone(t.main.client.options.resume)
            # a new session: persona and memory go in again
            self.assertIn("<persona>", text)
            self.assertIn("<memory>", text)
            self.assertEqual(json.loads(path.read_text())["main"]["session_id"], "sess-new")

    async def test_compaction_sends_blocks_again(self):
        t, ws = self.make()
        await self.run_main(t, ws, "t1", ctx())
        await t.main.client.queue.put(SystemMessage(subtype="compact_boundary", data={}))
        await until(lambda: t.store.seen("sess-main") is None)
        text = await self.run_main(t, ws, "t2", ctx())
        self.assertIn("<persona>", text)
        self.assertIn("<memory>", text)

    async def test_session_id_survives_crash_reconnect(self):
        t, ws = self.make()
        await self.run_main(t, ws, "t1", ctx())
        first = t.main.client
        await first.queue.put(RuntimeError("Command failed with exit code 143"))
        await until(lambda: t.main.reader.done())
        text = await self.run_main(t, ws, "t2", ctx())
        self.assertIsNot(t.main.client, first)
        self.assertEqual(t.main.client.options.resume, "sess-main")
        self.assertNotIn("<memory>", text)


if __name__ == "__main__":
    unittest.main()
