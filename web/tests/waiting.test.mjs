// node --test web/tests/
import { test } from "node:test";
import assert from "node:assert/strict";
import { WaitingSign, WAITING_AFTER_MS } from "../stage/waiting.js";

const understood = (turn_id, source = "voice") => ({ type: "understood", turn_id, text: "x", source });
const say = (turn_id, text) => ({ type: "say", turn_id, text });
const transcribing = { type: "audio_state", phase: "transcribing" };

test("the sign comes 2.5 s after the end of the recording without text", () => {
  const w = new WaitingSign();
  w.onEvent(transcribing, 1000);
  w.onEvent(understood("t1"), 1300);
  assert.equal(w.deadline(), 1000 + WAITING_AFTER_MS);
  assert.equal(w.tick(1000 + WAITING_AFTER_MS - 1), false);
  assert.equal(w.shown, false);
  // a tool started: still no text
  w.onEvent({ type: "working", turn_id: "t1", what: "Ich suche im Netz" }, 2000);
  assert.equal(w.tick(1000 + WAITING_AFTER_MS), true);
  assert.equal(w.shown, true);
  assert.equal(w.deadline(), null);
  // whitespace is no text
  assert.equal(w.onEvent(say("t1", "\n"), 4000), false);
  assert.equal(w.shown, true);
  // goes with the first text
  assert.equal(w.onEvent(say("t1", "Morgen wird es sonnig."), 4100), true);
  assert.equal(w.shown, false);
});

test("text in time: the sign never comes", () => {
  const w = new WaitingSign();
  w.onEvent(understood("t1", "text"), 0);
  w.onEvent(say("t1", "Ich schau nach."), 1200);
  assert.equal(w.deadline(), null);
  assert.equal(w.tick(WAITING_AFTER_MS), false);
  assert.equal(w.shown, false);
});

test("text of another turn does not stop it", () => {
  const w = new WaitingSign();
  w.onEvent(understood("t1"), 0);
  w.onEvent(say("t0", "alt"), 100);
  assert.equal(w.tick(WAITING_AFTER_MS), true);
});

test("done and errors end it", () => {
  for (const end of [
    { type: "done", turn_id: "t1", text: "", timings: { total_ms: 1 } },
    { type: "error", turn_id: "t1", message: "kaputt" },
    { type: "error", message: "kaputt" },
    { type: "welcome", core_version: "x", client_id: "c", conversation_id: "k" },
  ]) {
    const w = new WaitingSign();
    w.onEvent(understood("t1"), 0);
    w.tick(WAITING_AFTER_MS);
    assert.equal(w.shown, true);
    assert.equal(w.onEvent(end, 3000), true, end.type);
    assert.equal(w.shown, false);
  }
});

test("a slow transcription shows it at once, background runs never", () => {
  const w = new WaitingSign();
  w.onEvent(transcribing, 0);
  assert.equal(w.onEvent(understood("t1"), 3000), true);
  assert.equal(w.shown, true);
  const b = new WaitingSign();
  b.onEvent(understood("bg", "background"), 0);
  assert.equal(b.deadline(), null);
  assert.equal(b.tick(WAITING_AFTER_MS), false);
});

test("reset forgets everything", () => {
  const w = new WaitingSign();
  w.onEvent(transcribing, 0);
  w.onEvent(understood("t1"), 100);
  w.reset();
  assert.equal(w.deadline(), null);
  assert.equal(w.shown, false);
});
