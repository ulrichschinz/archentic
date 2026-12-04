"""Offline tests for step 7b of thinker-claude: several background turns at once, a fresh main
session with the handover, the cost of a turn after a resume, the prompt (no Claude, no network).

    uv run python -m unittest discover -s tests -v
"""
import asyncio
import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
sys.path.insert(0, str(Path(__file__).resolve().parent))

import thinker  # noqa: E402
from claude_agent_sdk import PermissionResultAllow, ToolPermissionContext, UserMessage  # noqa: E402
from test_step7 import FakeSdkCase, answer, ctx, lane_of, prompt_text, until  # noqa: E402
from test_thinker import FakeClient, result, with_skills  # noqa: E402

TOOLS_7B = ("handover_write", "conversation_search", "session_fresh", "session_keep", "limits", "lanes_get",
            "lanes_set")

HANDOVER = ("Übergabe-Notiz vom 3. Dezember\n\nWir planen eine Wanderung auf den Brocken am Samstag.\n\n"
            "Letzte Wortwechsel:\nMensch: Wie wird das Wetter?\nArchy: Trocken, um die vier Grad.")


def background_clients() -> list[FakeClient]:
    return [c for c in FakeClient.instances if lane_of(c) == "background"]


class PromptTests(unittest.TestCase):
    def test_every_step7b_tool_is_named(self):
        main = thinker.system_prompt("main")
        everything = with_skills(main)
        for tool in TOOLS_7B:
            self.assertIn(f"mcp__archentic__{tool}", everything, tool)
        # what a conversation needs without loading a skill
        self.assertIn("mcp__archentic__conversation_search", main)
        # the dream session gets none of them
        dream = thinker.system_prompt("dream")
        for tool in TOOLS_7B:
            self.assertNotIn(f"mcp__archentic__{tool}", dream, tool)

    def test_main_rules(self):
        prompt = thinker.DEFAULT_SYSTEM_PROMPT
        # in the prompt: the fresh session, looking things up, and when to load which skill
        for needle in ("handover-Block", "sprichst den Wechsel nicht von dir aus an", "nicht zusammengefasst",
                       "rätst du nicht", "sagst ehrlich, dass du nachgeschlagen hast", "archy:session",
                       "archy:lanes", "„Fang frisch an“"):
            self.assertIn(needle, prompt)
        # the details: skills session and lanes (tempo part D)
        prompt = with_skills()
        for needle in (
                # the hidden handover turn
                "Übergabe-Notiz", "als note", "auf Deutsch", "tausendfünfhundert Wörter", "woran ihr gerade arbeitet",
                "Fäden offen", "was vereinbart wurde", "Ton und Besonderheiten der letzten Tage",
                "was du selbst unsicher findest", "Du erfindest nichts dazu", "lesen und berichtigen",
                # the fresh session
                "handover-Block", "sprichst den Wechsel nicht von dir aus an", "nicht zusammengefasst",
                # nothing is lost
                "rätst du nicht", "sagst ehrlich, dass du nachgeschlagen hast",
                # on demand
                "„Fang frisch an“", "„Noch nicht“", "„Behalte das Gespräch“", "mit days, höchstens sieben",
                # limits and lanes
                "„An welche Grenzen bist du gestoßen?“", "bei Bedarf mit since",
                "„Lass den Nachtlauf auch im Netz nachsehen“", "lane dream, key web und value true",
                "lane background", "lässt sich nicht einstellen"):
            self.assertIn(needle, prompt)
        prompt = thinker.DEFAULT_SYSTEM_PROMPT
        self.assertIn(thinker.PROMPT_SESSION, prompt)
        # the context section still closes the prompt and knows the handover block
        self.assertLess(prompt.index(thinker.PROMPT_SESSION), prompt.index(thinker.PROMPT_CONTEXT))
        self.assertTrue(prompt.endswith(thinker.PROMPT_CONTEXT))
        self.assertIn("handover-Block", thinker.PROMPT_CONTEXT)

    def test_lane_rules(self):
        background = thinker.system_prompt("background")
        self.assertIn("weil es im Hintergrund nicht erlaubt ist, suchst du keinen Umweg", background)
        self.assertIn("hat dein Mensch eingestellt", background)
        dream = thinker.system_prompt("dream")
        self.assertIn("für den Rückblick mehr freigegeben", dream)

    def test_no_glued_words(self):
        for lane in thinker.LANES:
            prompt = thinker.system_prompt(lane)
            self.assertNotIn("  ", prompt, lane)
            self.assertNotRegex(prompt, r"[a-zäöüß][A-ZÄÖÜ][a-zäöüß]+\s")

    def test_handover_block(self):
        self.assertEqual(thinker.handover_block(" Notiz \n"), "<handover>\nNotiz\n</handover>")
        for nothing in (None, "", "  \n", 7, {"note": "x"}):
            self.assertIsNone(thinker.handover_block(nothing))

    def test_turn_prompt_with_handover(self):
        context = ctx() | {"handover": HANDOVER}
        text, _ = thinker.turn_prompt(thinker.Turn("t1", "Woran waren wir gerade?", context), None)
        lines = text.split("\n")
        self.assertTrue(lines[0].startswith("[Kontext:"))
        self.assertLess(text.index("<persona>"), text.index("<memory>"))
        self.assertLess(text.index("</memory>"), text.index("<handover>"))
        self.assertIn("Wanderung auf den Brocken", text)
        self.assertTrue(text.endswith("</handover>\nWoran waren wir gerade?"))
        # a session that has seen something has the conversation itself: no handover
        _, seen = thinker.context_blocks(context, None)
        text, _ = thinker.turn_prompt(thinker.Turn("t2", "Und?", context), seen)
        self.assertNotIn("<handover>", text)

    def test_turn_from(self):
        t = thinker.Thinker.turn_from({"turn_id": "a", "text": "x", "fresh_session": True})
        self.assertTrue(t.fresh_session)
        for other in ({}, {"fresh_session": False}, {"fresh_session": None}, {"fresh_session": "yes"}):
            self.assertFalse(thinker.Thinker.turn_from({"turn_id": "a", "text": "x"} | other).fresh_session)

    def test_lane_url_names_the_run(self):
        self.assertEqual(thinker.lane_url("http://x/mcp", "background", "r 7", "t/1"),
                         "http://x/mcp?lane=background&request_id=r%207&turn_id=t%2F1")
        self.assertEqual(thinker.lane_url("http://x/mcp", "dream", None, "d1"), "http://x/mcp?lane=dream&turn_id=d1")
        self.assertEqual(thinker.lane_url("http://x/mcp?a=1", "main"), "http://x/mcp?a=1&lane=main")

    def test_settings(self):
        self.assertEqual(thinker.Settings().background_parallel, 8)
        t = thinker.Thinker(thinker.Settings(background_parallel=3))
        self.assertEqual(t.lanes["background"].parallel, 3)
        self.assertEqual(t.lanes["main"].parallel, 1)
        self.assertEqual(t.lanes["dream"].parallel, 1)


class StoreTests(unittest.TestCase):
    def test_round_trip_with_cost_and_previous(self):
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "thinker-sessions.json"
            store = thinker.SessionStore(path)
            store.set_main("sess-a")
            store.set_cost("sess-a", 1.25)
            store.set_cost("sess-bg", 0.4)
            store.replace_main("sess-a")
            self.assertIsNone(store.main)
            self.assertEqual(store.previous, "sess-a")
            store.set_main("sess-b")
            doc = json.loads(path.read_text())
            self.assertEqual(doc["main"]["session_id"], "sess-b")
            self.assertEqual(doc["previous"]["session_id"], "sess-a")
            self.assertTrue(doc["previous"]["replaced"])
            self.assertEqual(doc["cost"], {"sess-a": 1.25, "sess-bg": 0.4})
            again = thinker.SessionStore(path)
            self.assertEqual((again.main, again.previous), ("sess-b", "sess-a"))
            self.assertEqual(again.cost("sess-a"), 1.25)
            self.assertIsNone(again.cost("sess-unknown"))
            self.assertIsNone(again.cost(None))

    def test_file_from_step7_still_reads(self):
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "thinker-sessions.json"
            path.write_text(json.dumps({"main": {"session_id": "sess-old", "updated": "x"},
                                        "seen": {"sess-old": {"memory_rev": 3}}}))
            store = thinker.SessionStore(path)
            self.assertEqual(store.main, "sess-old")
            self.assertIsNone(store.previous)
            self.assertIsNone(store.cost("sess-old"))
            self.assertEqual(store.seen("sess-old"), {"memory_rev": 3})

    def test_broken_cost_values_are_skipped(self):
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "thinker-sessions.json"
            path.write_text(json.dumps({"main": None, "previous": "sess-x",
                                        "cost": {"a": 0.5, "b": "viel", "c": True, "d": None}}))
            store = thinker.SessionStore(path)
            self.assertEqual(store.data["cost"], {"a": 0.5})
            self.assertIsNone(store.previous)

    def test_cost_is_bounded_and_keeps_the_newest(self):
        store = thinker.SessionStore()
        store.set_cost("main", 0.1)
        for i in range(thinker.SessionStore.MAX_COST + 10):
            store.set_cost(f"s{i}", 0.01)
            store.set_cost("main", 0.1 + i)  # a session in use stays the newest
        self.assertEqual(len(store.data["cost"]), thinker.SessionStore.MAX_COST)
        self.assertIsNotNone(store.cost("main"))
        self.assertIsNone(store.cost("s0"))
        store.replace_main(None)
        self.assertIsNone(store.previous, "nothing to remember without an old session")


class ParallelBackgroundTests(FakeSdkCase):
    def make(self, store=None, **settings):
        t = thinker.Thinker(thinker.Settings(**settings), store)
        t.ws = __import__("test_thinker").FakeWs()
        for worker in t.lanes.values():
            self.workers.append(asyncio.create_task(worker.run()))
        return t, t.ws

    async def background(self, t, turn_id: str, request_id: str | None, text: str = "x", **fields) -> None:
        await self.think(t, turn_id, text, ctx(source="background"), lane="background", request_id=request_id,
                         **fields)

    def by_text(self, text: str) -> FakeClient:
        return next(c for c in background_clients() if c.prompts and prompt_text(c).endswith(text))

    async def test_two_requests_run_at_the_same_time(self):
        t, ws = self.make()
        await self.background(t, "b1", "r1", "eins", budget_usd=0.5)
        await self.background(t, "b2", "r2", "zwei", budget_usd=0.25, resume_session="sess-r2")
        await until(lambda: len([c for c in background_clients() if c.prompts]) == 2)
        one, two = self.by_text("eins"), self.by_text("zwei")
        self.assertIsNot(one, two)
        self.assertEqual((one.options.max_budget_usd, two.options.max_budget_usd), (0.5, 0.25))
        self.assertEqual((one.options.resume, two.options.resume), (None, "sess-r2"))
        # each session names its run in the MCP URL, so the core knows which run a tool call is of
        self.assertTrue(one.options.mcp_servers["archentic"]["url"].endswith("?lane=background&request_id=r1&turn_id=b1"))
        self.assertTrue(two.options.mcp_servers["archentic"]["url"].endswith("?lane=background&request_id=r2&turn_id=b2"))
        self.assertEqual(sorted(turn.turn_id for turn in t.lanes["background"].running()), ["b1", "b2"])
        # the second one finishes first: its own session id and cost, the first one goes on
        await answer(two, "Zwei fertig.", 0.07, "sess-r2")
        await until(lambda: self.sent(ws, "think_done", "b2"))
        done = self.sent(ws, "think_done", "b2")[0]
        # (sess-r2's total before this turn is not known: resumed from before step 7b)
        self.assertEqual((done["session_id"], done["cancelled"]), ("sess-r2", False))
        self.assertEqual(self.sent(ws, "think_done", "b1"), [])
        await until(lambda: two.closed)
        self.assertFalse(one.closed)
        await answer(one, "Eins fertig.", 0.12, "sess-r1")
        await until(lambda: self.sent(ws, "think_done", "b1"))
        done = self.sent(ws, "think_done", "b1")[0]
        self.assertEqual(done["session_id"], "sess-r1")
        self.assertAlmostEqual(done["cost_usd"], 0.12)
        # the answers did not mix
        self.assertEqual("".join(m["text"] for m in self.sent(ws, "think_delta", "b1")), "Eins fertig.")
        self.assertEqual("".join(m["text"] for m in self.sent(ws, "think_delta", "b2")), "Zwei fertig.")
        await until(lambda: not t.lanes["background"].active)
        self.assertEqual(t.lanes["background"].key_locks, {})
        self.assertIsNone(t.store.main)

    async def test_main_answers_while_two_run(self):
        t, ws = self.make()
        await self.background(t, "b1", "r1", "eins")
        await self.background(t, "b2", "r2", "zwei")
        await until(lambda: len([c for c in background_clients() if c.prompts]) == 2)
        await self.think(t, "m1", "Wie spät ist es?")
        await until(lambda: any(lane_of(c) == "main" and c.prompts for c in FakeClient.instances))
        await answer(self.client("main"), "Kurz nach drei.", 0.02, "sess-main")
        await until(lambda: self.sent(ws, "think_done", "m1"))
        self.assertEqual(self.sent(ws, "think_done", "b1") + self.sent(ws, "think_done", "b2"), [])
        self.assertEqual(len(t.lanes["background"].running()), 2)

    async def test_two_turns_of_one_request_wait_for_each_other(self):
        t, ws = self.make()
        await self.background(t, "b1", "r1", "eins")
        await self.background(t, "b2", "r1", "zwei", resume_session="sess-r1")
        await until(lambda: background_clients() and background_clients()[0].prompts)
        await asyncio.sleep(0.02)
        self.assertEqual(len(background_clients()), 1, "the same request never runs twice at once")
        self.assertIn("b2", t.lanes["background"].queued_ids)
        await answer(background_clients()[0], "Eins fertig.", 0.10, "sess-r1")
        await until(lambda: len(background_clients()) == 2 and background_clients()[1].prompts)
        second = background_clients()[1]
        self.assertEqual(second.options.resume, "sess-r1")
        await answer(second, "Zwei fertig.", 0.14, "sess-r1")
        await until(lambda: self.sent(ws, "think_done", "b2"))
        # the session's total went on after the resume: the second turn cost the difference
        self.assertAlmostEqual(self.sent(ws, "think_done", "b1")[0]["cost_usd"], 0.10)
        self.assertAlmostEqual(self.sent(ws, "think_done", "b2")[0]["cost_usd"], 0.04)

    async def test_turns_without_a_request_run_side_by_side(self):
        t, ws = self.make()
        await self.background(t, "b1", None, "eins")
        await self.background(t, "b2", None, "zwei")
        await until(lambda: len([c for c in background_clients() if c.prompts]) == 2)

    async def test_interrupt_hits_only_the_addressed_run(self):
        t, ws = self.make()
        for i in (1, 2, 3):
            await self.background(t, f"b{i}", f"r{i}", f"text{i}")
        await until(lambda: len([c for c in background_clients() if c.prompts]) == 3)
        one, two, three = (self.by_text(f"text{i}") for i in (1, 2, 3))
        task = asyncio.create_task(t.interrupt("b2"))
        await until(lambda: two.interrupts == 1)
        self.assertEqual((one.interrupts, three.interrupts), (0, 0))
        cancelled = {turn.turn_id: turn.cancelled for turn in t.lanes["background"].running()}
        self.assertEqual(cancelled, {"b1": False, "b2": True, "b3": False})
        await answer(two, "", 0.01, "sess-r2")  # the session answers the interrupt with a result
        await until(lambda: self.sent(ws, "think_done", "b2"))
        self.assertTrue(self.sent(ws, "think_done", "b2")[0]["cancelled"])
        task.cancel()
        # the others still run and finish normally
        await until(lambda: sorted(turn.turn_id for turn in t.lanes["background"].running()) == ["b1", "b3"])
        await answer(one, "Eins fertig.", 0.02, "sess-r1")
        await answer(three, "Drei fertig.", 0.03, "sess-r3")
        await until(lambda: self.sent(ws, "think_done", "b1") and self.sent(ws, "think_done", "b3"))
        self.assertFalse(self.sent(ws, "think_done", "b1")[0]["cancelled"])
        self.assertFalse(self.sent(ws, "think_done", "b3")[0]["cancelled"])
        self.assertEqual((one.interrupts, three.interrupts), (0, 0))

    async def test_own_upper_bound_and_interrupt_of_a_waiting_turn(self):
        t, ws = self.make(background_parallel=2)
        for i in (1, 2, 3, 4):
            await self.background(t, f"b{i}", f"r{i}", f"text{i}")
        await until(lambda: len([c for c in background_clients() if c.prompts]) == 2)
        await asyncio.sleep(0.02)
        self.assertEqual(len(background_clients()), 2, "the third and fourth wait for a free place")
        # the fourth is interrupted while it waits: reported as cancelled, never started
        await t.interrupt("b4")
        self.assertTrue(self.sent(ws, "think_done", "b4")[0]["cancelled"])
        await answer(self.by_text("text1"), "Eins fertig.", 0.01, "sess-r1")
        await until(lambda: len([c for c in background_clients() if c.prompts]) == 3)
        self.assertTrue(prompt_text(background_clients()[2]).endswith("text3"))
        await answer(self.by_text("text2"), "Zwei fertig.", 0.01, "sess-r2")
        await answer(self.by_text("text3"), "Drei fertig.", 0.01, "sess-r3")
        await until(lambda: self.sent(ws, "think_done", "b3"))
        await until(lambda: not t.lanes["background"].active and not t.lanes["background"].queued_ids)
        await asyncio.sleep(0.02)
        self.assertEqual(len(background_clients()), 3, "the interrupted one never opened a session")
        self.assertEqual(len(self.sent(ws, "think_done", "b4")), 1)
        self.assertEqual(t.lanes["background"].cancelled_ids, set())

    async def test_one_run_fails_the_others_go_on(self):
        t, ws = self.make()
        await self.background(t, "b1", "r1", "eins", resume_session="sess-r1")
        await self.background(t, "b2", "r2", "zwei")
        await until(lambda: len([c for c in background_clients() if c.prompts]) == 2)
        one, two = self.by_text("eins"), self.by_text("zwei")
        await one.queue.put(UserMessage(content="x", uuid=one.prompts[-1]["uuid"]))
        with self.assertLogs("thinker-claude", "WARNING"):
            await one.queue.put(RuntimeError("Command failed with exit code 137"))
            await until(lambda: self.sent(ws, "think_error", "b1"))
        error = self.sent(ws, "think_error", "b1")[0]
        self.assertIn("SessionEnded", error["message"])
        self.assertEqual(error["session_id"], "sess-r1", "the core can resume the request's session")
        self.assertEqual(self.sent(ws, "think_error", "b2"), [])
        await until(lambda: [turn.turn_id for turn in t.lanes["background"].running()] == ["b2"])
        await answer(two, "Zwei fertig.", 0.05, "sess-r2")
        await until(lambda: self.sent(ws, "think_done", "b2"))
        self.assertFalse(self.sent(ws, "think_done", "b2")[0]["cancelled"])

    async def test_budget_used_up_in_one_of_two(self):
        t, ws = self.make()
        await self.background(t, "b1", "r1", "eins", budget_usd=0.05)
        await self.background(t, "b2", "r2", "zwei", budget_usd=0.5)
        await until(lambda: len([c for c in background_clients() if c.prompts]) == 2)
        with self.assertLogs("thinker-claude", "WARNING") as logs:
            await answer(self.by_text("eins"), "", 0.07, "sess-r1", subtype="error_max_budget_usd")
            await until(lambda: self.sent(ws, "think_done", "b1"))
        self.assertTrue(any("budget of 0.05 USD used up" in line for line in logs.output))
        done = self.sent(ws, "think_done", "b1")[0]
        self.assertTrue(done["cancelled"])
        self.assertAlmostEqual(done["cost_usd"], 0.07)
        self.assertEqual(done["session_id"], "sess-r1")
        self.assertEqual(self.sent(ws, "think_error"), [])
        await until(lambda: [turn.turn_id for turn in t.lanes["background"].running()] == ["b2"])

    async def test_permissions_carry_the_turn_of_their_run(self):
        t, ws = self.make()
        await self.background(t, "b1", "r1", "eins")
        await self.background(t, "b2", "r2", "zwei")
        await until(lambda: len([c for c in background_clients() if c.prompts]) == 2)
        one, two = self.by_text("eins"), self.by_text("zwei")
        ask_two = asyncio.create_task(two.options.can_use_tool("WebSearch", {"query": "x"}, ToolPermissionContext()))
        ask_one = asyncio.create_task(one.options.can_use_tool("Bash", {"command": "ls"}, ToolPermissionContext()))
        await until(lambda: len(self.sent(ws, "permission_request")) == 2)
        by_tool = {m["tool"]: m for m in self.sent(ws, "permission_request")}
        self.assertEqual((by_tool["WebSearch"]["turn_id"], by_tool["Bash"]["turn_id"]), ("b2", "b1"))
        await t.on_message(thinker.envelope("permission_decision", request_id=by_tool["WebSearch"]["request_id"],
                                            allow=True))
        self.assertIsInstance(await ask_two, PermissionResultAllow)
        self.assertFalse(ask_one.done(), "the other run still waits for its own decision")
        # interrupting the first run denies only its open question
        task = asyncio.create_task(t.interrupt("b1"))
        denied = await ask_one
        self.assertEqual(denied.message, "Abgebrochen.")
        task.cancel()

    async def test_lost_core_interrupts_every_run(self):
        t, ws = self.make()
        await self.background(t, "b1", "r1", "eins")
        await self.background(t, "b2", "r2", "zwei")
        await until(lambda: len([c for c in background_clients() if c.prompts]) == 2)
        tasks = [asyncio.create_task(t.interrupt(turn.turn_id)) for turn in t.lanes["background"].running()]
        await until(lambda: all(c.interrupts == 1 for c in background_clients()))
        for task in tasks:
            task.cancel()

    async def test_close_closes_every_session(self):
        t, ws = self.make()
        await self.think(t, "m1", "x")
        await self.background(t, "b1", "r1", "eins")
        await self.background(t, "b2", "r2", "zwei")
        await until(lambda: len(FakeClient.instances) == 3 and all(c.prompts for c in FakeClient.instances))
        await t.close()
        self.assertTrue(all(c.closed for c in FakeClient.instances))


class FreshSessionTests(FakeSdkCase):
    async def run_main(self, t, ws, turn_id, context=None, session_id="sess-old", cost=0.01, text="x",
                       **fields) -> str:
        """One main turn; returns the prompt the CLI got."""
        before = sum(len(c.prompts) for c in FakeClient.instances if lane_of(c) == "main")
        await self.think(t, turn_id, text, context if context is not None else ctx(), **fields)
        await until(lambda: sum(len(c.prompts) for c in FakeClient.instances if lane_of(c) == "main") > before)
        c = t.main.client
        await answer(c, "Gut.", cost, session_id)
        await until(lambda: self.sent(ws, "think_done", turn_id))
        return prompt_text(c)

    async def test_fresh_session_with_handover(self):
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "thinker-sessions.json"
            t, ws = self.make(thinker.SessionStore(path))
            await self.run_main(t, ws, "t1", cost=0.40)
            old = t.main.client
            self.assertEqual(t.store.main, "sess-old")
            with self.assertLogs("thinker-claude", "INFO") as logs:
                text = await self.run_main(t, ws, "t2", ctx() | {"handover": HANDOVER}, session_id="sess-new",
                                           cost=0.06, text="Woran waren wir gerade?", fresh_session=True)
            self.assertTrue(any("fresh session (previous sess-old)" in line for line in logs.output))
            # the old session is closed, the new one opened without resume
            self.assertTrue(old.closed)
            new = t.main.client
            self.assertIsNot(new, old)
            self.assertIsNone(new.options.resume)
            self.assertEqual(lane_of(new), "main")
            # its first turn brings persona, memory and the handover, then the text
            self.assertLess(text.index("<persona>"), text.index("<memory>"))
            self.assertLess(text.index("<memory>"), text.index("<handover>"))
            self.assertIn("Wanderung auf den Brocken", text)
            self.assertTrue(text.endswith("</handover>\nWoran waren wir gerade?"))
            # think_done names the new session and only the new session's cost
            done = self.sent(ws, "think_done", "t2")[0]
            self.assertEqual(done["session_id"], "sess-new")
            self.assertAlmostEqual(done["cost_usd"], 0.06)
            # the sessions file: new main, old one as previous
            doc = json.loads(path.read_text())
            self.assertEqual(doc["main"]["session_id"], "sess-new")
            self.assertEqual(doc["previous"]["session_id"], "sess-old")
            self.assertAlmostEqual(doc["cost"]["sess-old"], 0.40)
            # the next turn goes on in the new session, without the blocks and without the handover
            text = await self.run_main(t, ws, "t3", ctx() | {"handover": HANDOVER}, session_id="sess-new", cost=0.08)
            self.assertIs(t.main.client, new)
            for block in ("<persona>", "<memory>", "<handover>"):
                self.assertNotIn(block, text)
            self.assertAlmostEqual(self.sent(ws, "think_done", "t3")[0]["cost_usd"], 0.02)
            # after a restart of the thinker the new session is resumed, the previous one stays noted
            await t.close()
            t2, ws2 = self.make(thinker.SessionStore(path))
            await self.run_main(t2, ws2, "t4", session_id="sess-new", cost=0.09)
            self.assertEqual(t2.main.client.options.resume, "sess-new")
            self.assertEqual(t2.store.previous, "sess-old")
            self.assertAlmostEqual(self.sent(ws2, "think_done", "t4")[0]["cost_usd"], 0.01)

    async def test_missing_or_false_flag_keeps_the_session(self):
        t, ws = self.make()
        await self.run_main(t, ws, "t1")
        first = t.main.client
        text = await self.run_main(t, ws, "t2", ctx() | {"handover": HANDOVER})
        self.assertNotIn("<handover>", text, "a session that goes on has the conversation itself")
        await self.run_main(t, ws, "t3", fresh_session=False)
        self.assertIs(t.main.client, first)
        self.assertFalse(first.closed)
        self.assertIsNone(t.store.previous)

    async def test_fresh_on_a_resumed_session_after_restart(self):
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "thinker-sessions.json"
            store = thinker.SessionStore(path)
            store.set_main("sess-old")
            store.set_seen("sess-old", thinker.context_blocks(ctx(), None)[1])
            t, ws = self.make(thinker.SessionStore(path))
            await t.main.ensure_client()  # as Thinker.run does at start: the old session is open
            old = t.main.client
            self.assertEqual(old.options.resume, "sess-old")
            text = await self.run_main(t, ws, "t1", ctx() | {"handover": HANDOVER}, session_id="sess-new",
                                       fresh_session=True)
            self.assertTrue(old.closed)
            self.assertIsNone(t.main.client.options.resume)
            self.assertIn("<handover>", text)
            self.assertIn("<memory>", text)
            self.assertEqual((t.store.main, t.store.previous), ("sess-new", "sess-old"))

    async def test_fresh_without_handover_and_without_an_old_session(self):
        t, ws = self.make()
        text = await self.run_main(t, ws, "t1", session_id="sess-a", fresh_session=True)
        self.assertNotIn("<handover>", text)
        self.assertIn("<memory>", text)
        self.assertIsNone(t.store.previous)
        self.assertEqual(t.store.main, "sess-a")

    async def test_first_turn_of_any_new_session_takes_a_handover(self):
        # e.g. the fresh turn failed and the core sends the handover again with the next one
        t, ws = self.make()
        text = await self.run_main(t, ws, "t1", ctx() | {"handover": HANDOVER}, session_id="sess-a")
        self.assertIn("<handover>", text)

    async def test_fresh_twice_keeps_the_latest_previous(self):
        t, ws = self.make()
        await self.run_main(t, ws, "t1", session_id="sess-1")
        await self.run_main(t, ws, "t2", session_id="sess-2", fresh_session=True)
        await self.run_main(t, ws, "t3", session_id="sess-3", fresh_session=True)
        self.assertEqual((t.store.main, t.store.previous), ("sess-3", "sess-2"))
        self.assertEqual(len([c for c in FakeClient.instances if lane_of(c) == "main"]), 3)

    async def test_a_failed_first_fresh_turn_keeps_the_real_previous(self):
        # the first turn of the fresh session fails: the core sends fresh_session again with the
        # next turn; `previous` must stay the real old conversation, not the short-lived session
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "thinker-sessions.json"
            t, ws = self.make(thinker.SessionStore(path))
            await self.run_main(t, ws, "t1", session_id="sess-old")
            old = t.main.client
            await self.think(t, "t2", "x", ctx() | {"handover": HANDOVER}, fresh_session=True)
            await until(lambda: t.main.client not in (None, old) and t.main.client.prompts)
            await answer(t.main.client, "", 0.05, "sess-short", subtype="error_during_execution")
            await until(lambda: self.sent(ws, "think_error", "t2"))
            self.assertEqual((t.store.main, t.store.previous), ("sess-short", "sess-old"))
            # a restart of the thinker in between does not forget it
            await t.close()
            t, ws = self.make(thinker.SessionStore(path))
            await self.run_main(t, ws, "t3", ctx() | {"handover": HANDOVER}, session_id="sess-new",
                                fresh_session=True)
            self.assertEqual((t.store.main, t.store.previous), ("sess-new", "sess-old"))
            # once the fresh session finished a turn, the next fresh start replaces it as usual
            await self.run_main(t, ws, "t4", session_id="sess-new2", fresh_session=True)
            self.assertEqual((t.store.main, t.store.previous), ("sess-new2", "sess-new"))

    async def test_fresh_does_not_touch_background_runs(self):
        t, ws = self.make()
        await self.run_main(t, ws, "t1")
        await self.think(t, "b1", "x", ctx(source="background"), lane="background", request_id="r1")
        await until(lambda: background_clients() and background_clients()[0].prompts)
        await self.run_main(t, ws, "t2", ctx() | {"handover": HANDOVER}, session_id="sess-new", fresh_session=True)
        bg = background_clients()[0]
        self.assertFalse(bg.closed)
        self.assertEqual(bg.interrupts, 0)
        self.assertEqual([turn.turn_id for turn in t.lanes["background"].running()], ["b1"])

    async def test_fresh_on_another_lane_is_ignored(self):
        t, ws = self.make()
        with self.assertLogs("thinker-claude", "WARNING") as logs:
            await self.think(t, "b1", "x", ctx(source="background") | {"handover": HANDOVER}, lane="background",
                             request_id="r1", resume_session="sess-r1", fresh_session=True)
            await until(lambda: background_clients() and background_clients()[0].prompts)
        self.assertTrue(any("fresh_session only means something on the main lane" in line for line in logs.output))
        bg = background_clients()[0]
        self.assertEqual(bg.options.resume, "sess-r1")
        self.assertIsNone(t.store.previous)

    async def test_interrupt_while_the_fresh_session_is_prepared(self):
        t, ws = self.make()
        await self.run_main(t, ws, "t1")
        old = t.main.client
        gate = asyncio.Event()
        original = t.main.drop_client

        async def slow_drop():
            await gate.wait()
            await original()

        t.main.drop_client = slow_drop
        await self.think(t, "t2", "x", fresh_session=True)
        await until(lambda: "t2" in t.lanes["main"].active)
        await t.interrupt("t2")
        self.assertEqual(old.interrupts, 0, "nothing of this turn runs in the old session")
        gate.set()
        await until(lambda: self.sent(ws, "think_done", "t2"))
        self.assertTrue(self.sent(ws, "think_done", "t2")[0]["cancelled"])


class CostTests(FakeSdkCase):
    async def run_main(self, t, ws, turn_id, total: float, session_id="sess-main") -> dict:
        before = sum(len(c.prompts) for c in FakeClient.instances if lane_of(c) == "main")
        await self.think(t, turn_id)
        await until(lambda: sum(len(c.prompts) for c in FakeClient.instances if lane_of(c) == "main") > before)
        await answer(t.main.client, "Gut.", total, session_id)
        await until(lambda: self.sent(ws, "think_done", turn_id))
        return self.sent(ws, "think_done", turn_id)[0]

    async def test_first_turn_after_a_restart_costs_only_itself(self):
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "thinker-sessions.json"
            t, ws = self.make(thinker.SessionStore(path))
            self.assertAlmostEqual((await self.run_main(t, ws, "t1", 0.30))["cost_usd"], 0.30)
            self.assertAlmostEqual((await self.run_main(t, ws, "t2", 1.50))["cost_usd"], 1.20)
            self.assertAlmostEqual(json.loads(path.read_text())["cost"]["sess-main"], 1.50)
            await t.close()
            # the thinker restarts; the CLI reports the session's total again, now 1.53
            t2, ws2 = self.make(thinker.SessionStore(path))
            self.assertAlmostEqual(t2.main.total, 1.50)
            done = await self.run_main(t2, ws2, "t3", 1.53)
            self.assertEqual(t2.main.client.options.resume, "sess-main")
            self.assertAlmostEqual(done["cost_usd"], 0.03)
            self.assertAlmostEqual((await self.run_main(t2, ws2, "t4", 1.60))["cost_usd"], 0.07)

    async def test_resumed_session_without_a_known_total(self):
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "thinker-sessions.json"
            store = thinker.SessionStore(path)
            store.set_main("sess-main")  # a sessions file from before step 7b: no cost
            t, ws = self.make(thinker.SessionStore(path))
            self.assertIsNone(t.main.total)
            with self.assertLogs("thinker-claude", "INFO") as logs:
                done = await self.run_main(t, ws, "t1", 12.40)
            self.assertTrue(any("resumed without a known total" in line for line in logs.output))
            self.assertIsNone(done["cost_usd"], "not the whole session's cost")
            self.assertAlmostEqual((await self.run_main(t, ws, "t2", 12.45))["cost_usd"], 0.05)

    async def test_total_that_starts_from_scratch(self):
        # a CLI that does not carry the total over after a resume reports less than known
        store = thinker.SessionStore()
        store.set_main("sess-main")
        store.set_cost("sess-main", 2.0)
        t, ws = self.make(store)
        self.assertAlmostEqual((await self.run_main(t, ws, "t1", 0.04))["cost_usd"], 0.04)
        self.assertAlmostEqual((await self.run_main(t, ws, "t2", 0.10))["cost_usd"], 0.06)

    async def test_resume_that_fails_starts_at_zero(self):
        store = thinker.SessionStore()
        store.set_main("sess-gone")
        store.set_cost("sess-gone", 5.0)
        FakeClient.unknown_sessions = {"sess-gone"}
        t, ws = self.make(store)
        with self.assertLogs("thinker-claude", "WARNING"):
            done = await self.run_main(t, ws, "t1", 0.09, session_id="sess-new")
        self.assertAlmostEqual(done["cost_usd"], 0.09)

    async def test_reconnect_after_a_crash_keeps_the_total(self):
        t, ws = self.make()
        await self.run_main(t, ws, "t1", 0.05)
        first = t.main.client
        await first.queue.put(RuntimeError("Command failed with exit code 143"))
        await until(lambda: t.main.reader.done())
        done = await self.run_main(t, ws, "t2", 0.07)
        self.assertIsNot(t.main.client, first)
        self.assertAlmostEqual(done["cost_usd"], 0.02)

    async def test_background_request_resumed_later(self):
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "thinker-sessions.json"
            t, ws = self.make(thinker.SessionStore(path))
            await self.think(t, "b1", "x", ctx(source="background"), lane="background", request_id="r1")
            await until(lambda: background_clients() and background_clients()[0].prompts)
            await answer(background_clients()[0], "Frage.", 0.12, "sess-r1")
            await until(lambda: self.sent(ws, "think_done", "b1"))
            await t.close()
            # later, also after a restart of the thinker, the request goes on in its session
            t2, ws2 = self.make(thinker.SessionStore(path))
            await self.think(t2, "b2", "x", ctx(source="background"), lane="background", request_id="r1",
                             resume_session="sess-r1")
            await until(lambda: len(background_clients()) == 2 and background_clients()[1].prompts)
            await answer(background_clients()[1], "Fertig.", 0.20, "sess-r1")
            await until(lambda: self.sent(ws2, "think_done", "b2"))
            self.assertAlmostEqual(self.sent(ws, "think_done", "b1")[0]["cost_usd"], 0.12)
            self.assertAlmostEqual(self.sent(ws2, "think_done", "b2")[0]["cost_usd"], 0.08)

    async def test_turn_started_by_the_cli_counts_into_the_total(self):
        t, ws = self.make()
        await self.run_main(t, ws, "t1", 0.05)
        # between questions the CLI finishes a turn of its own (a background task ended)
        await t.main.client.queue.put(result(0.08, None, text="Hintergrund fertig", session_id="sess-main"))
        await until(lambda: abs((t.main.total or 0) - 0.08) < 1e-9)
        self.assertAlmostEqual(t.store.cost("sess-main"), 0.08)
        self.assertAlmostEqual((await self.run_main(t, ws, "t2", 0.10))["cost_usd"], 0.02)


if __name__ == "__main__":
    unittest.main()
