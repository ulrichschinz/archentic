// Connection to archentic-core: WebSocket /events of the same origin, one JSON envelope per frame.
// Reconnects by itself; the core sends the whole stage right after `welcome`.

/** @typedef {import("../src/protocol/Event").Event} Event */

const PROTOCOL_VERSION = 0;

export class CoreConnection {
  /**
   * @param {object} handlers
   * @param {(event: Event) => void} handlers.onEvent
   * @param {(open: boolean) => void} handlers.onState
   */
  constructor({ onEvent, onState }) {
    this.onEvent = onEvent;
    this.onState = onState;
    this.ws = null;
    this.retryMs = 500;
    this.timer = null;
    this.url = `${location.protocol === "https:" ? "wss" : "ws"}://${location.host}/events`;
  }

  start() {
    clearTimeout(this.timer);
    this.timer = null;
    const ws = new WebSocket(this.url);
    this.ws = ws;
    ws.addEventListener("open", () => {
      this.retryMs = 500;
      this.send({ type: "hello", role: "surface", name: "stage-page" });
    });
    ws.addEventListener("message", (m) => {
      let env;
      try {
        env = JSON.parse(m.data);
      } catch {
        return;
      }
      if (env.type === "welcome") this.onState(true);
      this.onEvent(env);
    });
    ws.addEventListener("close", () => {
      if (this.ws !== ws) return;
      this.ws = null;
      this.onState(false);
      // a hidden view's timers may be held back for long: reconnectNow() does not wait for it
      this.timer = setTimeout(() => this.start(), this.retryMs);
      this.retryMs = Math.min(this.retryMs * 2, 5000);
    });
  }

  /**
   * Without a connection: try again now instead of waiting for the timer (the shell calls this
   * when it shows the surface; a hidden WebView may delay timers a long time).
   */
  reconnectNow() {
    if (this.ws) return false;
    this.retryMs = 500;
    this.start();
    return true;
  }

  /** Send one event (without `v` and `ts_ms`, they are added here). */
  send(event) {
    if (!this.ws || this.ws.readyState !== WebSocket.OPEN) return false;
    this.ws.send(JSON.stringify({ v: PROTOCOL_VERSION, ts_ms: Date.now(), ...event }));
    return true;
  }
}
