// The Mappe on the stage (step 8): one card of kind `proposal` at a time, „Karte 2 von 7“, with
// three large buttons Nein / Anders / Ja and the keys ← ↑ →. Pure helpers (no DOM), tested with
// `node --test web/tests/`; the view itself is in cards.js.

/** @typedef {import("../src/protocol/ProposalView").ProposalView} ProposalView */

/** German names of the kinds of cards. */
export const KINDS = {
  klaeren: "Klären",
  entscheidung: "Entscheidung",
  durchsehen: "Durchsehen",
  eingang: "Eingang",
  regel: "Regel",
  faehigkeit: "Fähigkeit",
  freigabe: "Freigabe",
  sicherheit: "Sicherheit",
};

/** The reasons for „Nein“ the contract names (optional). */
export const NO_REASONS = ["unwichtig", "falsch verstanden", "mache ich selbst", "nicht jetzt"];

/** „Karte 2 von 7“ */
export function position(view) {
  if (!view || !view.total) return "";
  return `Karte ${view.index} von ${view.total}`;
}

/** The badge: who laid it down and what kind it is, and whether it came from a foreign text. */
export function badge(view) {
  if (!view) return "";
  const who = view.agent === "archy" ? "Archy" : view.agent || "unbekannt";
  const parts = [who, KINDS[view.kind] || view.kind || "Karte"];
  if (view.origin === "external") parts.push("aus fremdem Text");
  if (view.round > 0) parts.push(`Fassung ${view.round + 1}`);
  return parts.join(" · ");
}

/** What a key does on a card of the Mappe: ← Nein, ↑ Anders, → Ja; null for any other key. */
export function keyAnswer(key) {
  switch (key) {
    case "ArrowLeft":
      return "no";
    case "ArrowUp":
      return "revise";
    case "ArrowRight":
      return "yes";
    default:
      return null;
  }
}

/**
 * The `mappe_answer` event for a click on the card shown.
 * @param {string} proposalId
 * @param {"yes"|"no"|"revise"} answer
 * @param {string} [extra] the reason (no) or the change (revise)
 */
export function answerEvent(proposalId, answer, extra) {
  const ev = { type: "mappe_answer", proposal_id: proposalId, answer, from_stage: true };
  const text = (extra || "").trim();
  if (text && answer === "no") ev.reason = text;
  if (text && answer === "revise") ev.text = text;
  return ev;
}

/** The expiry date as people say it: `2026-12-12` → `12.12.2026`. */
export function germanDate(iso) {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(iso || "");
  return m ? `${m[3]}.${m[2]}.${m[1]}` : iso || "";
}
