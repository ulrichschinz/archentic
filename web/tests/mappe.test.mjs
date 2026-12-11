// node --test web/tests/
import { test } from "node:test";
import assert from "node:assert/strict";
import { answerEvent, badge, germanDate, keyAnswer, position } from "../stage/mappe.js";

const view = {
  proposal_id: "2026-12-05-stundensatz",
  index: 2,
  total: 7,
  agent: "archy",
  kind: "entscheidung",
  origin: "internal",
  round: 0,
};

test("position and badge", () => {
  assert.equal(position(view), "Karte 2 von 7");
  assert.equal(badge(view), "Archy · Entscheidung");
  assert.equal(
    badge({ ...view, agent: "claude-code", kind: "eingang", origin: "external", round: 1 }),
    "claude-code · Eingang · aus fremdem Text · Fassung 2",
  );
  assert.equal(position(null), "");
});

test("keys: left no, up revise, right yes", () => {
  assert.equal(keyAnswer("ArrowLeft"), "no");
  assert.equal(keyAnswer("ArrowUp"), "revise");
  assert.equal(keyAnswer("ArrowRight"), "yes");
  assert.equal(keyAnswer("Enter"), null);
});

test("the answer event names the card shown and is a click", () => {
  assert.deepEqual(answerEvent("p1", "yes"), {
    type: "mappe_answer",
    proposal_id: "p1",
    answer: "yes",
    from_stage: true,
  });
  assert.equal(answerEvent("p1", "no", "mache ich selbst").reason, "mache ich selbst");
  assert.equal(answerEvent("p1", "revise", " lieber Option 2 ").text, "lieber Option 2");
  assert.equal(answerEvent("p1", "no", "  ").reason, undefined);
  assert.equal(answerEvent("p1", "yes", "x").text, undefined);
});

test("dates", () => {
  assert.equal(germanDate("2026-12-12"), "12.12.2026");
  assert.equal(germanDate(undefined), "");
});
