// After a document reloads: mark the paragraphs whose text is new for about 2 s, so the person
// sees what Agent Archy just changed in the letter.

const BLOCKS = "p, li, h1, h2, h3, h4, h5, h6, blockquote, address, pre, td, th, dd, dt";
const MARK = "archy-changed";
const STYLE_ID = "archy-changed-style";

function norm(s) {
  return (s || "").replace(/\s+/g, " ").trim();
}

/** Leaf blocks (no block inside them) of a document, with their text. */
function blocks(doc) {
  if (!doc?.body) return [];
  return [...doc.body.querySelectorAll(BLOCKS)].filter((b) => !b.querySelector(BLOCKS));
}

/** The texts of the blocks, to compare with the next version. */
export function snapshotBlocks(doc) {
  return blocks(doc).map((b) => norm(b.textContent));
}

/**
 * Which of the blocks `after` to mark, given the texts `before`: the ones whose text is new
 * (counted, so a repeated line that is new once is marked once). When nothing is new but blocks
 * went away (a line deleted), the block that now stands where the first removed one was (the
 * last block if it was at the end). Returns indices into `after`.
 */
export function changedBlocks(before, after) {
  const left = new Map();
  for (const t of before) left.set(t, (left.get(t) || 0) + 1);
  const out = [];
  after.forEach((t, i) => {
    const n = left.get(t) || 0;
    if (n > 0) left.set(t, n - 1);
    else if (t) out.push(i);
  });
  if (out.length || after.length === 0) return out;
  const gone = [...left.values()].some((n) => n > 0);
  if (!gone) return out;
  // the first place where the order differs is where the removed text stood
  let i = 0;
  while (i < after.length && after[i] === before[i]) i++;
  return [Math.min(i, after.length - 1)];
}

/**
 * Mark the changed blocks of `doc` (see `changedBlocks`) for about 2 s. Returns the first marked
 * block, or null.
 */
export function highlightChanges(doc, before) {
  const all = blocks(doc);
  const changed = changedBlocks(
    before,
    all.map((b) => norm(b.textContent)),
  ).map((i) => all[i]);
  if (!changed.length) return null;
  if (!doc.getElementById(STYLE_ID)) {
    const style = doc.createElement("style");
    style.id = STYLE_ID;
    style.textContent = `.${MARK}{background:#f6e3a1;box-shadow:0 0 0 6px #f6e3a1;border-radius:4px;transition:background 900ms ease,box-shadow 900ms ease}
.${MARK}.archy-fade{background:transparent;box-shadow:0 0 0 6px transparent}`;
    doc.head?.append(style);
  }
  for (const b of changed) b.classList.add(MARK);
  setTimeout(() => changed.forEach((b) => b.classList.add("archy-fade")), 1600);
  setTimeout(() => changed.forEach((b) => b.classList.remove(MARK, "archy-fade")), 2600);
  return changed[0];
}
