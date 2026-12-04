// The quiet working sign of the stage page (tempo, part B): when no text of the answer has come
// 2.5 s after the input ended, three softly pulsing dots show that Agent Archy is working. They
// go with the first text, the end of the turn or an error. Only visible, never a sound.
//
// A pure state machine (no DOM, no clock of its own), like the strip's `display.rs`: feed every
// event with the current time into `onEvent`, call `tick` at `deadline()`, show `shown`.

/** @typedef {import("../src/protocol/Event").Event} Event */

/** How long after the end of the input the sign appears without text (ms). */
export const WAITING_AFTER_MS = 2500;

export class WaitingSign {
  constructor() {
    /** the turn being watched */
    this.turnId = null;
    /** when the recording of the coming turn stopped (ms) */
    this.inputEnded = null;
    /** when to show the sign if no text came by then (ms) */
    this.at = null;
    this.shown = false;
  }

  /** When `tick` should be called next (ms), or null. */
  deadline() {
    return this.at;
  }

  /**
   * @param {Event} ev
   * @param {number} now ms
   * @returns {boolean} whether `shown` changed
   */
  onEvent(ev, now) {
    const before = this.shown;
    switch (ev.type) {
      case "audio_state":
        // the recording is over: the 2.5 s count from here
        if (ev.phase === "transcribing") this.inputEnded = now;
        else if (ev.phase === "listening") this.inputEnded = null;
        break;
      case "understood":
        if (ev.source === "background") break;
        this.turnId = ev.turn_id;
        this.shown = false;
        this.at = (this.inputEnded ?? now) + WAITING_AFTER_MS;
        this.inputEnded = null;
        if (now >= this.at) {
          this.at = null;
          this.shown = true;
        }
        break;
      case "say":
        if (ev.turn_id === this.turnId && ev.text.trim()) this.stop();
        break;
      case "done":
      case "error":
        if (ev.turn_id === this.turnId || (ev.type === "error" && !ev.turn_id)) this.stop();
        break;
      case "welcome":
        this.stop();
        break;
    }
    return this.shown !== before;
  }

  /** @returns {boolean} whether `shown` changed */
  tick(now) {
    if (this.at === null || now < this.at) return false;
    this.at = null;
    if (this.turnId === null || this.shown) return false;
    this.shown = true;
    return true;
  }

  /** The connection is gone: nothing is known any more. */
  reset() {
    this.stop();
    this.inputEnded = null;
  }

  stop() {
    this.turnId = null;
    this.at = null;
    this.shown = false;
  }
}
