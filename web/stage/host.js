// Tells the WebKit host (the shell) where the visible cards are, so it can set its input region:
// clicks next to the cards go through to the windows below.
//   {"type":"cards_rect","x":..,"y":..,"w":..,"h":..}   CSS px of the viewport
//   {"type":"cards_rect","empty":true}                  nothing to show

const handler = () => window.webkit?.messageHandlers?.archy;

export function inShell() {
  return Boolean(handler());
}

let last = "";
let pending = false;

/** The union of the boxes of all visible cards and the close button. */
function measure() {
  const boxes = [...document.querySelectorAll("#cards > .card, #close:not([hidden])")]
    .map((el) => el.getBoundingClientRect())
    .filter((r) => r.width > 0 && r.height > 0);
  if (!boxes.length) return { type: "cards_rect", empty: true };
  const left = Math.floor(Math.max(0, Math.min(...boxes.map((r) => r.left))));
  const top = Math.floor(Math.max(0, Math.min(...boxes.map((r) => r.top))));
  const right = Math.ceil(Math.min(window.innerWidth, Math.max(...boxes.map((r) => r.right))));
  const bottom = Math.ceil(Math.min(window.innerHeight, Math.max(...boxes.map((r) => r.bottom))));
  return { type: "cards_rect", x: left, y: top, w: right - left, h: bottom - top };
}

function report() {
  pending = false;
  const msg = measure();
  const text = JSON.stringify(msg);
  if (text === last) return;
  last = text;
  window.__archyCardsRect = msg; // for tests in a plain browser
  try {
    // a plain object: the host reads it with JSCValue::to_json
    handler()?.postMessage(msg);
  } catch (e) {
    console.warn("cards_rect not delivered", e);
  }
}

/** Report on the next frame (several changes in one frame give one message). */
export function scheduleReport() {
  if (pending) return;
  pending = true;
  requestAnimationFrame(report);
}

/** Watch everything that can move the cards. */
export function watchLayout(root) {
  const ro = new ResizeObserver(scheduleReport);
  ro.observe(root);
  const mo = new MutationObserver((records) => {
    for (const r of records) {
      for (const n of r.addedNodes) if (n instanceof Element) ro.observe(n);
    }
    scheduleReport();
  });
  mo.observe(root, { childList: true, subtree: true, attributes: true, attributeFilter: ["hidden", "class"] });
  window.addEventListener("resize", scheduleReport);
  // pictures change the size of their card when they arrive
  root.addEventListener("load", scheduleReport, true);
  scheduleReport();
}
