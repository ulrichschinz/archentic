// The stage page: shows the cards the core sends (`stage`), reports clicks (`stage_choose`),
// paging (`stage_nav`) and the close button (`stage_dismiss`), and tells the shell where the
// cards are (`cards_rect`). No build step: plain ES modules.

/** @typedef {import("../src/protocol/Card").Card} Card */

import { CoreConnection } from "./conn.js";
import { makeView } from "./cards.js";
import { inShell, scheduleReport, watchLayout } from "./host.js";
import { WaitingSign } from "./waiting.js";

const cardsEl = document.getElementById("cards");
const closeEl = document.getElementById("close");
const noteEl = document.getElementById("note");
const waitingEl = document.getElementById("waiting");

const shell = inShell();
document.body.classList.add(shell ? "in-shell" : "in-browser");

/** card_id → view */
const views = new Map();
let seq = -1;

// the quiet working sign: no text 2.5 s after the input
const waiting = new WaitingSign();
let waitingTimer = null;

function showWaiting() {
  waitingEl.hidden = !waiting.shown;
  clearTimeout(waitingTimer);
  waitingTimer = null;
  const at = waiting.deadline();
  if (at !== null) {
    waitingTimer = setTimeout(() => {
      waiting.tick(Date.now());
      showWaiting();
    }, Math.max(0, at - Date.now()));
  }
}

const conn = new CoreConnection({
  onEvent(env) {
    waiting.onEvent(env, Date.now());
    showWaiting();
    if (env.type === "stage") {
      // the core sends the whole stage each time; an older one that crossed a newer is skipped
      if (env.seq < seq && seq - env.seq < 1e6) return;
      seq = env.seq;
      render(env.cards || []);
    } else if (env.type === "mappe_reply") {
      // the answer to a click on the Mappe's card (only this page gets it)
      for (const view of views.values()) view.replied?.(env);
    } else if (env.type === "welcome") {
      seq = -1; // the core may have restarted: take whatever it sends now
    }
  },
  onState(open) {
    if (open) {
      note("");
    } else {
      // without the core nothing here works: show nothing in the shell, say so in a browser
      render([]);
      waiting.reset();
      showWaiting();
      if (!shell) note("Keine Verbindung zu Agent Archy – ich versuche es weiter …");
    }
  },
});

const actions = {
  choose(card_id, index) {
    if (!conn.send({ type: "stage_choose", card_id, index })) note("Keine Verbindung.");
  },
  nav(card_id, page) {
    conn.send({ type: "stage_nav", card_id, page });
  },
  /** step 8: an answer to the card of the Mappe (`mappe_answer`); false without a connection */
  mappe(event) {
    return conn.send(event);
  },
};

closeEl.addEventListener("click", () => {
  conn.send({ type: "stage_dismiss" });
  render([]); // at once; the core confirms with an empty stage
});

function note(text) {
  noteEl.textContent = text;
  noteEl.hidden = !text;
}

/** @param {Card[]} cards */
function render(cards) {
  const keep = new Set();
  let before = null;
  for (let i = cards.length - 1; i >= 0; i--) {
    const card = cards[i];
    let view = views.get(card.card_id);
    if (view && view.card?.kind !== card.kind) {
      view.root.remove();
      view = null;
    }
    if (!view) {
      view = makeView(card, actions);
      if (!view) continue;
      views.set(card.card_id, view);
    }
    view.update(card);
    keep.add(card.card_id);
    // keep the order of the core, without moving what is already in place
    if (view.root.nextSibling !== before || view.root.parentNode !== cardsEl) {
      cardsEl.insertBefore(view.root, before);
    }
    before = view.root;
  }
  for (const [id, view] of views) {
    if (!keep.has(id)) {
      view.root.remove();
      views.delete(id);
    }
  }
  closeEl.hidden = keep.size === 0;
  document.body.classList.toggle("empty", keep.size === 0);
  scheduleReport();
}

// arrow keys page the first gallery and answer the Mappe's card (← ↑ →); in the shell the
// surface takes keys only while a card of the Mappe is shown, after a click into it
window.addEventListener("keydown", (e) => {
  for (const view of views.values()) {
    if (view.key?.(e)) {
      e.preventDefault();
      return;
    }
  }
});

watchLayout(document.getElementById("stage"));
render([]);
conn.start();

// shown again (the shell dispatches `resize` when it maps the surface): connect at once
window.addEventListener("resize", () => conn.reconnectNow());
document.addEventListener("visibilitychange", () => {
  if (document.visibilityState === "visible") conn.reconnectNow();
});

// for tests, the shell and the browser console
window.archyStage = { render, views, reconnectNow: () => conn.reconnectNow() };
