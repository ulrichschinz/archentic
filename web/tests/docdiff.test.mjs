// node --test web/tests/
import { test } from "node:test";
import assert from "node:assert/strict";
import { changedBlocks } from "../stage/docdiff.js";

const letter = ["Sehr geehrte Damen und Herren,", "ich ziehe um.", "Hochachtungsvoll", "Emma"];

test("a replaced line is marked", () => {
  const after = [...letter];
  after[2] = "Mit freundlichen Grüßen";
  assert.deepEqual(changedBlocks(letter, after), [2]);
});

test("a deleted line marks the block now in its place", () => {
  const after = letter.filter((t) => t !== "Hochachtungsvoll");
  assert.deepEqual(changedBlocks(letter, after), [2]);
});

test("a deleted last line marks the new last block", () => {
  assert.deepEqual(changedBlocks(letter, letter.slice(0, 3)), [2]);
});

test("nothing changed, nothing marked", () => {
  assert.deepEqual(changedBlocks(letter, [...letter]), []);
});

test("a repeated line new once is marked once", () => {
  assert.deepEqual(changedBlocks(["a", "b"], ["a", "a", "b"]), [1]);
});
