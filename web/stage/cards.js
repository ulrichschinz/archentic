// One view per card kind. A view keeps its DOM between `stage` events and only changes what
// changed, so pictures and documents are not loaded again on every update.

/** @typedef {import("../src/protocol/Card").Card} Card */

import { markdown } from "./markdown.js";
import { highlightChanges, snapshotBlocks } from "./docdiff.js";

/** Width of the large picture to ask the core for (device pixels, rounded up to 400 px). */
function bigWidth() {
  const px = Math.min(window.innerWidth, 2400) * (window.devicePixelRatio || 1);
  return Math.min(3200, Math.ceil(px / 400) * 400);
}

function thumbUrl(url, w) {
  if (!url) return "";
  return `${url}${url.includes("?") ? "&" : "?"}w=${w}`;
}

/** Width of the thumbnails in the gallery strip. */
const STRIP_WIDTH = 280;

/**
 * Show `src` in `img`. Until it has arrived, show `small` (already loaded for the strip), so
 * paging never shows an empty frame while the core makes the large picture.
 */
function swapIn(img, src, small) {
  if (img.dataset.want === src) return;
  img.dataset.want = src;
  const big = new Image();
  big.decoding = "async";
  big.onload = () => {
    if (img.dataset.want === src) img.src = src;
  };
  big.src = src;
  if (!big.complete && small) img.src = small;
}

function el(tag, cls, text) {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text !== undefined) e.textContent = text;
  return e;
}

function fileName(path) {
  return (path || "").split("/").pop();
}

/** Base: the card frame with its title. */
class View {
  /** @param {Card} card @param {object} actions */
  constructor(card, actions) {
    this.actions = actions;
    this.root = el("section", `card kind-${card.kind}`);
    this.root.dataset.cardId = card.card_id;
    this.title = el("h2");
    this.root.append(this.title);
  }

  /** @param {Card} card */
  update(card) {
    this.card = card;
    this.title.textContent = card.title || "";
    this.title.hidden = !card.title;
  }
}

class TextView extends View {
  constructor(card, actions) {
    super(card, actions);
    this.body = el("div", "body");
    this.root.append(this.body);
  }

  update(card) {
    super.update(card);
    if (this.text !== card.text) {
      this.text = card.text;
      this.body.innerHTML = markdown(card.text || "");
    }
  }
}

class ImageView extends View {
  constructor(card, actions) {
    super(card, actions);
    this.picture = el("div", "picture");
    this.img = el("img");
    this.img.decoding = "async";
    this.picture.append(this.img);
    this.caption = el("div", "caption");
    this.root.append(this.picture, this.caption);
  }

  update(card) {
    super.update(card);
    const item = card.items[0] || {};
    swapIn(this.img, thumbUrl(item.url, bigWidth()), thumbUrl(item.url, STRIP_WIDTH));
    this.img.alt = item.label || card.title || "Bild";
    this.caption.textContent = item.label || "";
    this.caption.hidden = !item.label;
  }
}

class GalleryView extends View {
  constructor(card, actions) {
    super(card, actions);
    const main = el("div", "gallery-main");
    this.prev = el("button", "arrow", "‹");
    this.prev.type = "button";
    this.prev.setAttribute("aria-label", "Vorheriges Bild");
    this.next = el("button", "arrow", "›");
    this.next.type = "button";
    this.next.setAttribute("aria-label", "Nächstes Bild");
    this.picture = el("div", "picture");
    this.img = el("img");
    this.img.decoding = "async";
    this.picture.append(this.img);
    main.append(this.prev, this.picture, this.next);
    this.caption = el("div", "caption");
    this.label = el("span", "label");
    this.count = el("span", "count");
    this.caption.append(this.label, this.count);
    this.strip = el("div", "strip");
    this.root.append(main, this.caption, this.strip);

    this.prev.addEventListener("click", () => this.go(this.page - 1));
    this.next.addEventListener("click", () => this.go(this.page + 1));
    // swipe with finger or mouse
    let start = null;
    this.picture.addEventListener("pointerdown", (e) => {
      start = { x: e.clientX, y: e.clientY };
    });
    this.picture.addEventListener("pointerup", (e) => {
      if (!start) return;
      const dx = e.clientX - start.x;
      const dy = e.clientY - start.y;
      start = null;
      if (Math.abs(dx) > 60 && Math.abs(dx) > Math.abs(dy)) this.go(this.page + (dx < 0 ? 1 : -1));
    });
    this.picture.addEventListener("pointercancel", () => (start = null));
    this.img.draggable = false;
  }

  /** Page to `page` now and tell the core (`stage_nav`). */
  go(page) {
    const n = this.card.items.length;
    if (page < 0 || page >= n || page === this.page) return;
    this.show(page);
    this.actions.nav(this.card.card_id, page);
  }

  show(page) {
    const items = this.card.items;
    this.page = page;
    const item = items[page] || {};
    swapIn(this.img, thumbUrl(item.url, bigWidth()), thumbUrl(item.url, STRIP_WIDTH));
    this.img.alt = item.label || fileName(item.path) || "Bild";
    this.label.textContent = item.label || "";
    this.count.textContent = `Bild ${page + 1} von ${items.length}`;
    this.prev.disabled = page === 0;
    this.next.disabled = page >= items.length - 1;
    [...this.strip.children].forEach((b, i) => b.classList.toggle("current", i === page));
    // keep the current thumbnail in view (only the strip scrolls, never the page)
    const current = this.strip.children[page];
    if (current) {
      const left = current.offsetLeft - (this.strip.clientWidth - current.offsetWidth) / 2;
      this.strip.scrollTo({ left: Math.max(0, left) });
    }
    // the neighbours, so paging feels instant
    for (const j of [page - 1, page + 1]) {
      if (items[j]?.url) new Image().src = thumbUrl(items[j].url, bigWidth());
    }
  }

  update(card) {
    super.update(card);
    const urls = card.items.map((i) => i.url || "").join("\n");
    if (urls !== this.urls) {
      this.urls = urls;
      this.strip.replaceChildren(
        ...card.items.map((item, i) => {
          const b = el("button");
          b.type = "button";
          b.setAttribute("aria-label", `Bild ${i + 1}`);
          const img = el("img");
          img.loading = "lazy";
          img.decoding = "async";
          img.src = thumbUrl(item.url, STRIP_WIDTH);
          img.alt = item.label || "";
          b.append(img);
          b.addEventListener("click", () => this.go(i));
          return b;
        }),
      );
      this.strip.hidden = card.items.length < 2;
      this.prev.hidden = this.next.hidden = card.items.length < 2;
      this.page = -1;
    }
    this.show(Math.min(card.page || 0, card.items.length - 1));
  }

  /** Arrow keys in a browser. */
  key(e) {
    if (e.key === "ArrowLeft") this.go(this.page - 1);
    else if (e.key === "ArrowRight") this.go(this.page + 1);
    else return false;
    return true;
  }
}

class DocumentView extends View {
  constructor(card, actions) {
    super(card, actions);
    this.paper = el("div", "paper");
    this.frame = el("iframe");
    // shown, never run: no scripts, but the page may read it to mark what changed
    this.frame.setAttribute("sandbox", "allow-same-origin");
    this.frame.setAttribute("title", "Dokument");
    this.paper.append(this.frame);
    this.root.append(this.paper);
    this.before = null;
    this.frame.addEventListener("load", () => this.loaded());
  }

  update(card) {
    super.update(card);
    const url = card.items[0]?.url || "";
    if (url === this.url) return;
    const first = this.url === undefined;
    // remember what the old version said and where the person was
    if (!first) {
      try {
        this.before = snapshotBlocks(this.frame.contentDocument);
        this.scrollY = this.frame.contentWindow?.scrollY || 0;
      } catch {
        this.before = null;
      }
    }
    this.url = url;
    this.frame.src = url;
  }

  loaded() {
    let doc;
    try {
      doc = this.frame.contentDocument;
    } catch {
      return;
    }
    if (!doc) return;
    const before = this.before;
    this.before = null;
    if (!before) return;
    const changed = highlightChanges(doc, before);
    if (changed) {
      // scroll only the paper, not the stage around it
      const win = this.frame.contentWindow;
      const top = changed.getBoundingClientRect().top + (win?.scrollY || 0);
      win?.scrollTo(0, Math.max(0, top - (win.innerHeight || 0) / 2));
    } else {
      this.frame.contentWindow?.scrollTo(0, this.scrollY || 0);
    }
  }
}

/** After a tap on a choice, further taps are ignored this long (double taps of older hands). */
const CLICK_PAUSE_MS = 1000;

class ChoiceView extends View {
  constructor(card, actions) {
    super(card, actions);
    this.list = el("div", "choices");
    this.root.append(this.list);
  }

  /** A tap on possibility `i`: once. A double tap or the chosen one again starts no new turn. */
  click(i) {
    const now = Date.now();
    if (i === this.chosen || now - (this.lastClick || 0) < CLICK_PAUSE_MS) return;
    this.lastClick = now;
    this.actions.choose(this.card.card_id, i);
  }

  update(card) {
    super.update(card);
    const key = JSON.stringify(card.items);
    if (key !== this.key) {
      this.key = key;
      // at most three side by side; four as two rows of two
      const n = card.items.length;
      const cols = n === 4 ? 2 : Math.min(3, n);
      this.list.style.setProperty("--cols", String(cols));
      this.list.style.setProperty("--rows", String(Math.ceil(n / cols)));
      this.buttons = card.items.map((item, i) => {
        const b = el("button", item.url ? "choice has-pic" : "choice");
        b.type = "button";
        const num = el("span", "num", String(i + 1));
        num.setAttribute("aria-hidden", "true");
        b.append(num);
        if (item.url) {
          const img = el("img");
          img.src = thumbUrl(item.url, 640);
          img.alt = "";
          b.append(img);
        }
        b.append(el("span", "label", item.label || ""));
        if (item.detail) b.append(el("span", "detail", item.detail));
        b.setAttribute("aria-label", `Nummer ${i + 1}: ${item.label || ""}`);
        b.addEventListener("click", () => this.click(i));
        return b;
      });
      this.list.replaceChildren(...this.buttons);
    }
    const chosen = card.chosen ?? null;
    this.chosen = chosen;
    this.list.classList.toggle("decided", chosen !== null);
    this.buttons.forEach((b, i) => {
      const on = i === chosen;
      b.classList.toggle("chosen", on);
      b.setAttribute("aria-pressed", String(on));
      let badge = b.querySelector(".badge");
      if (on && !badge) {
        badge = el("span", "badge", "Gewählt");
        b.append(badge);
      } else if (!on && badge) {
        badge.remove();
      }
    });
  }
}

const VIEWS = {
  text: TextView,
  image: ImageView,
  gallery: GalleryView,
  document: DocumentView,
  choice: ChoiceView,
};

/** Make the view for a card, or null for an unknown kind. */
export function makeView(card, actions) {
  const V = VIEWS[card.kind];
  return V ? new V(card, actions) : null;
}
