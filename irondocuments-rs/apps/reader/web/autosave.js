// SPDX-License-Identifier: AGPL-3.0-or-later
// Autosave timing for the browser shell. Pure scheduling: the clock, timers and
// every side effect are injected, so the policy is unit-tested without a
// browser (test-autosave-unit.mjs). The rules match apps/reader/src/autosave.rs.
//
// The controller saves only what the host has committed: `prepare` freezes the
// committed native bytes, `write` stores them, and `acknowledge` runs only after
// the write closed successfully. A failed write cancels the prepared delivery,
// so the document stays dirty and the previous file is untouched.

export const DEBOUNCE_MS = 2000;
export const MAX_WAIT_MS = 30000;
export const BACKOFF_MS = [5000, 15000, 60000];

const defaultError = (error) => error?.name === "NotAllowedError";
const messageOf = (error) => error?.message || String(error);

export class Autosave {
  constructor({
    prepare,
    write,
    acknowledge,
    cancelDelivery,
    isDirty,
    canSave,
    onStatus = () => {},
    now = () => Date.now(),
    setTimer = (callback, ms) => setTimeout(callback, ms),
    clearTimer = (id) => clearTimeout(id),
    isPermissionError = defaultError,
    debounceMs = DEBOUNCE_MS,
    maxWaitMs = MAX_WAIT_MS,
    backoffMs = BACKOFF_MS,
  }) {
    // `cancelDelivery(token)` releases a prepared snapshot. It is not called
    // `cancel`, which is the method that closes the document.
    Object.assign(this, {
      prepare, write, acknowledge, cancelDelivery, isDirty, canSave, onStatus,
      now, setTimer, clearTimer, isPermissionError, debounceMs, maxWaitMs, backoffMs,
    });
    this.enabled = false;
    this.paused = false;
    this.saving = false;
    this.current = Promise.resolve();
    this.generation = 0;
    this.firstUnsaved = null;
    this.failures = 0;
    this.lastSavedAt = null;
    this.debounceTimer = null;
    this.retryTimer = null;
    this.status = null;
    this.#emit("off");
  }

  // Turn autosave on or off. Turning it on with unsaved work schedules a save.
  setEnabled(on) {
    this.enabled = !!on;
    if (!this.enabled) {
      this.#clearDebounce();
      this.#clearRetry();
      this.firstUnsaved = null;
      this.#emit("off");
      return;
    }
    if (this.paused) { this.#emit("paused", { reason: "permission" }); return; }
    if (this.isDirty()) this.notifyEdit();
    else this.#emit("idle");
  }

  // Call after anything that may have made the document dirty.
  notifyEdit() {
    if (!this.enabled || this.paused || !this.isDirty()) return;
    if (this.firstUnsaved === null) this.firstUnsaved = this.now();
    if (this.saving || this.retryTimer !== null) return;
    this.#schedule();
  }

  // A manual Save: wait for any write in flight, then write what is committed
  // now. Ignores the debounce and the backoff, and is not gated by open drafts,
  // because the snapshot holds committed state only. Resolves to the status.
  async saveNow() {
    this.#clearDebounce();
    this.#clearRetry();
    if (this.saving) await this.current;
    if (this.isDirty()) await this.#start();
    else this.#emit(this.enabled ? "idle" : "off");
    return this.status;
  }

  // Retry after a failure, now. Only meaningful while failed.
  retryNow() {
    if (this.paused) return this.resume();
    this.#clearRetry();
    if (!this.enabled || !this.isDirty() || this.saving) return this.current;
    this.#clearDebounce();
    this.#due();
    return this.current;
  }

  // The user restored access to the file. Saves at once, once.
  resume() {
    if (!this.paused) return this.current;
    this.paused = false;
    this.failures = 0;
    if (this.enabled && this.isDirty()) {
      this.#due();
    } else {
      this.#emit(this.enabled ? "idle" : "off");
    }
    return this.current;
  }

  // Close or replace the document. Pending timers stop. A write already in
  // flight finishes against the old document, and its result is then ignored.
  cancel() {
    this.generation += 1;
    this.#clearDebounce();
    this.#clearRetry();
    this.enabled = false;
    this.paused = false;
    this.firstUnsaved = null;
    this.failures = 0;
    this.lastSavedAt = null;
    this.#emit("off");
  }

  // ------------------------------------------------------------------

  #emit(state, extra = {}) {
    this.status = { state, savedAt: this.lastSavedAt, dirty: this.isDirty(), failures: this.failures, ...extra };
    this.onStatus(this.status);
  }

  #clearDebounce() {
    if (this.debounceTimer !== null) this.clearTimer(this.debounceTimer);
    this.debounceTimer = null;
  }

  #clearRetry() {
    if (this.retryTimer !== null) this.clearTimer(this.retryTimer);
    this.retryTimer = null;
  }

  // `state` is what the status shows meanwhile: "pending" after an edit, or
  // "saved" when a save just completed and newer edits are waiting.
  #schedule(state = "pending", extra = {}) {
    this.#clearDebounce();
    const current = this.now();
    if (this.firstUnsaved === null) this.firstUnsaved = current;
    // Idle for the debounce, but never later than the max wait from the first
    // unsaved edit, however long the user keeps typing.
    const due = Math.min(current + this.debounceMs, this.firstUnsaved + this.maxWaitMs);
    this.debounceTimer = this.setTimer(() => {
      this.debounceTimer = null;
      this.#due();
    }, Math.max(0, due - current));
    this.#emit(state, { pending: true, ...extra });
  }

  #due() {
    if (!this.enabled || this.paused || this.saving) return;
    if (!this.isDirty()) {
      this.firstUnsaved = null;
      this.#emit("idle");
      return;
    }
    if (!this.canSave()) {
      // A draft is open or no file is chosen. Look again later rather than
      // saving over a state the user has not finished deciding.
      this.#clearDebounce();
      this.debounceTimer = this.setTimer(() => {
        this.debounceTimer = null;
        this.#due();
      }, this.debounceMs);
      this.#emit("waiting");
      return;
    }
    this.#start();
  }

  #start() {
    if (this.saving) return this.current;
    this.saving = true;
    this.#clearDebounce();
    const generation = this.generation;
    this.#emit("saving");
    this.current = this.#run(generation);
    return this.current;
  }

  async #run(generation) {
    let delivery = null;
    try {
      delivery = await this.prepare();
      try {
        await this.write(delivery.bytes);
      } catch (error) {
        this.#cancelQuietly(delivery.token);
        throw error;
      }
      if (generation !== this.generation) {
        // The document was closed during the write: its delivery belongs to a
        // session that no longer exists, so it is not acknowledged.
        this.saving = false;
        return;
      }
      let acknowledgement = null;
      try {
        this.acknowledge(delivery.token);
      } catch (error) {
        // Newer edits made during the write refuse acknowledgement. The bytes
        // were written, so this is a saved snapshot with work still pending.
        acknowledgement = error;
      }
      this.#succeeded(generation, acknowledgement);
    } catch (error) {
      this.saving = false;
      if (generation !== this.generation) return;
      if (this.isPermissionError(error)) this.#pause(error);
      else this.#fail(error);
    }
  }

  #cancelQuietly(token) {
    // A refused cancellation means the delivery was already superseded, which
    // leaves nothing pending to release.
    try { this.cancelDelivery(token); } catch { /* nothing pending to release */ }
  }

  #succeeded(generation, acknowledgement) {
    this.saving = false;
    if (generation !== this.generation) return;
    this.failures = 0;
    this.#clearRetry();
    if (acknowledgement && !this.isDirty()) {
      // The write succeeded but the host did not confirm it, and nothing newer
      // is pending. Treat it as unconfirmed: the document stays dirty.
      this.#fail(acknowledgement);
      return;
    }
    this.lastSavedAt = this.now();
    if (!this.isDirty()) {
      this.firstUnsaved = null;
      this.#emit("saved");
      return;
    }
    // `note` carries the host's reason for refusing acknowledgement, so the
    // caller can say why the snapshot is not the whole document.
    const note = acknowledgement ? messageOf(acknowledgement) : undefined;
    if (this.enabled && !this.paused) {
      this.#schedule("saved", { note });
    } else {
      this.#emit("saved", { pending: true, note });
    }
  }

  #fail(error) {
    this.saving = false;
    this.failures += 1;
    const index = Math.min(this.failures - 1, this.backoffMs.length - 1);
    const wait = this.backoffMs[index];
    this.#clearDebounce();
    this.#clearRetry();
    this.retryTimer = this.setTimer(() => {
      this.retryTimer = null;
      this.#due();
    }, wait);
    this.#emit("failed", { reason: messageOf(error), retryInMs: wait });
  }

  #pause(error) {
    this.saving = false;
    this.paused = true;
    this.#clearDebounce();
    this.#clearRetry();
    this.#emit("paused", { reason: "permission", message: messageOf(error) });
  }
}
