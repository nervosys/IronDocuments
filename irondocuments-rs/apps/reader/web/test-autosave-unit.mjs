// SPDX-License-Identifier: AGPL-3.0-or-later
// Unit tests for the autosave policy, with a fake clock and timer queue. The
// fake host refuses acknowledgement when the document changed after the
// snapshot was prepared, as the reader's acknowledge_save does.
// Run with: node test-autosave-unit.mjs (from apps/reader/web).
import assert from "node:assert/strict";
import { Autosave, DEBOUNCE_MS, MAX_WAIT_MS, BACKOFF_MS } from "./autosave.js";

const settle = () => new Promise((resolve) => setImmediate(resolve));

function harness({ write } = {}) {
  let time = 0;
  let nextId = 1;
  const timers = new Map();
  // `revision` counts edits; `dirty` is cleared only by a matching acknowledgement.
  const state = { dirty: false, drafts: false, revision: 0 };
  const prepared = new Map();
  const log = { prepared: 0, writes: 0, acks: [], cancels: [], statuses: [] };
  const controller = new Autosave({
    prepare: () => {
      log.prepared += 1;
      const token = `token-${log.prepared}`;
      prepared.set(token, state.revision);
      return { token, bytes: new Uint8Array([log.prepared]) };
    },
    write: async (bytes) => {
      log.writes += 1;
      if (write) await write(bytes, log);
    },
    acknowledge: (token) => {
      log.acks.push(token);
      if (prepared.get(token) !== state.revision) {
        throw new Error("the document changed after preparing the save; newer edits remain unsaved");
      }
      state.dirty = false;
    },
    cancelDelivery: (token) => log.cancels.push(token),
    isDirty: () => state.dirty,
    canSave: () => !state.drafts,
    onStatus: (status) => log.statuses.push(status),
    now: () => time,
    setTimer: (callback, ms) => {
      const id = nextId++;
      timers.set(id, { at: time + ms, callback });
      return id;
    },
    clearTimer: (id) => timers.delete(id),
  });
  // Advance the fake clock, firing timers in due order and letting the
  // controller's promise chain settle after each one.
  async function advance(ms) {
    const end = time + ms;
    for (;;) {
      let next = null;
      for (const [id, timer] of timers) {
        if (timer.at <= end && (!next || timer.at < next.timer.at || (timer.at === next.timer.at && id < next.id))) {
          next = { id, timer };
        }
      }
      if (!next) break;
      time = next.timer.at;
      timers.delete(next.id);
      next.timer.callback();
      await settle();
    }
    time = end;
    await settle();
  }
  const edit = () => {
    state.dirty = true;
    state.revision += 1;
    controller.notifyEdit();
  };
  return { controller, log, state, advance, edit, timers, now: () => time };
}

const tests = [];
const test = (name, body) => tests.push({ name, body });

test("nothing is saved while autosave is off, and enabling it saves pending work", async () => {
  const h = harness();
  h.edit();
  await h.advance(60_000);
  assert.equal(h.log.prepared, 0, "autosave is off until enabled");
  h.controller.setEnabled(true);
  await h.advance(DEBOUNCE_MS);
  assert.equal(h.log.prepared, 1);
  await h.advance(60_000);
  assert.equal(h.log.prepared, 1, "clean and enabled: nothing further to save");
  assert.equal(h.controller.status.state, "saved");
});

test("one edit is saved after the two second debounce, and only then", async () => {
  const h = harness();
  h.controller.setEnabled(true);
  h.edit();
  await h.advance(DEBOUNCE_MS - 1);
  assert.equal(h.log.prepared, 0);
  await h.advance(1);
  assert.equal(h.log.prepared, 1);
  assert.equal(h.log.writes, 1);
  assert.deepEqual(h.log.acks, ["token-1"]);
  assert.equal(h.controller.status.state, "saved");
  assert.equal(h.state.dirty, false);
  assert.notEqual(h.controller.status.savedAt, null);
});

test("continued editing extends the debounce but a save is forced at the thirty second cap", async () => {
  const h = harness();
  h.controller.setEnabled(true);
  for (let second = 0; second < 30; second += 1) {
    h.edit();
    await h.advance(1_000);
    if (second < 29) assert.equal(h.log.prepared, 0, `saved early after ${second + 1}s`);
  }
  assert.equal(h.now(), MAX_WAIT_MS);
  assert.equal(h.log.prepared, 1, "the max wait fires at thirty seconds");
});

test("edits arriving during a write coalesce into exactly one follow-up save", async () => {
  let release;
  const gate = new Promise((resolve) => { release = resolve; });
  const h = harness({
    write: async (bytes, log) => {
      if (log.writes === 1) await gate;
    },
  });
  h.controller.setEnabled(true);
  h.edit();
  await h.advance(DEBOUNCE_MS);
  assert.equal(h.controller.status.state, "saving");
  h.edit();
  h.edit();
  await h.advance(DEBOUNCE_MS * 3);
  assert.equal(h.log.prepared, 1, "no second write may start while one is in flight");
  release();
  await settle();
  // The snapshot predates the edits, so the host refuses its acknowledgement
  // and the edits remain pending: a saved snapshot, not a failure.
  assert.equal(h.log.writes, 1);
  assert.equal(h.controller.status.state, "saved");
  assert.equal(h.controller.status.pending, true);
  assert.equal(h.controller.status.failures, 0);
  await h.advance(DEBOUNCE_MS);
  assert.equal(h.log.prepared, 2, "one follow-up save covers every edit made during the write");
  assert.equal(h.log.writes, 2);
  assert.equal(h.state.dirty, false);
});

test("an edit made during the write leaves that edit pending for the next save", async () => {
  let h;
  h = harness({
    write: async (bytes, log) => {
      if (log.writes === 1) h.edit();
    },
  });
  h.controller.setEnabled(true);
  h.edit();
  await h.advance(DEBOUNCE_MS);
  assert.equal(h.state.dirty, true);
  assert.equal(h.controller.status.pending, true);
  await h.advance(DEBOUNCE_MS);
  assert.equal(h.log.writes, 2);
  assert.equal(h.state.dirty, false);
});

test("a failed write keeps the document dirty, cancels the delivery and backs off five, fifteen, then sixty seconds", async () => {
  const h = harness({
    write: async (bytes, log) => {
      if (log.writes <= 4) throw new Error("disk full");
    },
  });
  h.controller.setEnabled(true);
  h.edit();
  await h.advance(DEBOUNCE_MS);
  assert.equal(h.controller.status.state, "failed");
  assert.equal(h.controller.status.reason, "disk full");
  assert.equal(h.controller.status.retryInMs, BACKOFF_MS[0]);
  assert.equal(h.state.dirty, true, "a failed save never clears dirty state");
  assert.deepEqual(h.log.acks, [], "a failed write is never acknowledged");
  assert.deepEqual(h.log.cancels, ["token-1"], "the prepared delivery is released");

  await h.advance(BACKOFF_MS[0] - 1);
  assert.equal(h.log.writes, 1, "no retry before the backoff elapses");
  await h.advance(1);
  assert.equal(h.log.writes, 2);
  assert.equal(h.controller.status.retryInMs, BACKOFF_MS[1]);
  await h.advance(BACKOFF_MS[1]);
  assert.equal(h.log.writes, 3);
  assert.equal(h.controller.status.retryInMs, BACKOFF_MS[2]);
  await h.advance(BACKOFF_MS[2]);
  assert.equal(h.log.writes, 4);
  assert.equal(h.controller.status.retryInMs, BACKOFF_MS[2], "the wait stops growing at sixty seconds");
  await h.advance(BACKOFF_MS[2]);
  assert.equal(h.log.writes, 5);
  assert.equal(h.controller.status.state, "saved");
  assert.equal(h.controller.status.failures, 0);
  assert.equal(h.state.dirty, false);
});

test("retry now bypasses the backoff", async () => {
  const h = harness({
    write: async (bytes, log) => {
      if (log.writes === 1) throw new Error("locked");
    },
  });
  h.controller.setEnabled(true);
  h.edit();
  await h.advance(DEBOUNCE_MS);
  assert.equal(h.controller.status.state, "failed");
  h.controller.retryNow();
  await settle();
  assert.equal(h.log.writes, 2);
  assert.equal(h.controller.status.state, "saved");
  assert.equal(h.state.dirty, false);
});

test("losing write permission pauses autosave without retrying, and resuming saves once", async () => {
  const h = harness({
    write: async (bytes, log) => {
      if (log.writes === 1) throw Object.assign(new Error("permission"), { name: "NotAllowedError" });
    },
  });
  h.controller.setEnabled(true);
  h.edit();
  await h.advance(DEBOUNCE_MS);
  assert.equal(h.controller.status.state, "paused");
  assert.equal(h.controller.status.reason, "permission");
  assert.equal(h.state.dirty, true);
  await h.advance(10 * 60_000);
  assert.equal(h.log.writes, 1, "a paused autosave never loops on its own");
  h.edit();
  await h.advance(10 * 60_000);
  assert.equal(h.log.writes, 1, "edits while paused do not restart it");
  h.controller.resume();
  await settle();
  assert.equal(h.log.writes, 2);
  assert.equal(h.controller.status.state, "saved");
  assert.equal(h.state.dirty, false);
});

test("an open draft defers the save until it closes", async () => {
  const h = harness();
  h.controller.setEnabled(true);
  h.state.drafts = true;
  h.edit();
  await h.advance(DEBOUNCE_MS * 2);
  assert.equal(h.log.prepared, 0, "never save over an open draft");
  assert.equal(h.controller.status.state, "waiting");
  h.state.drafts = false;
  await h.advance(DEBOUNCE_MS);
  assert.equal(h.log.prepared, 1);
  assert.equal(h.state.dirty, false);
});

test("disabling autosave stops its timers and closing a document discards its in-flight result", async () => {
  let release;
  const gate = new Promise((resolve) => { release = resolve; });
  const h = harness({ write: async () => gate });
  h.controller.setEnabled(true);
  h.edit();
  h.controller.setEnabled(false);
  await h.advance(DEBOUNCE_MS * 5);
  assert.equal(h.log.prepared, 0, "disabled autosave writes nothing");

  h.controller.setEnabled(true);
  await h.advance(DEBOUNCE_MS);
  assert.equal(h.controller.status.state, "saving");
  h.controller.cancel();
  release();
  await settle();
  assert.deepEqual(h.log.acks, [], "a result for a closed document is not acknowledged");
  assert.equal(h.controller.status.state, "off");
  assert.equal(h.timers.size, 0, "no timers survive cancel");
});

test("a manual save ignores the debounce and open drafts, and reports the result", async () => {
  const h = harness();
  h.state.drafts = true;
  h.edit();
  const status = await h.controller.saveNow();
  assert.equal(h.log.prepared, 1, "a manual save writes committed state now");
  assert.equal(status.state, "saved", "the manual save succeeded; autosave itself stays off");
  assert.equal(h.controller.status.failures, 0);
  assert.equal(h.state.dirty, false);
});

test("a manual save while a write is in flight waits for it, then saves what is committed", async () => {
  let release;
  const gate = new Promise((resolve) => { release = resolve; });
  const h = harness({
    write: async (bytes, log) => {
      if (log.writes === 1) await gate;
    },
  });
  h.controller.setEnabled(true);
  h.edit();
  await h.advance(DEBOUNCE_MS);
  h.edit();
  const manual = h.controller.saveNow();
  release();
  const status = await manual;
  assert.equal(h.log.writes, 2);
  assert.equal(status.state, "saved");
  assert.equal(h.state.dirty, false);
});

test("a write that fails during a manual save is reported and keeps the document dirty", async () => {
  const h = harness({
    write: async () => { throw new Error("read-only volume"); },
  });
  h.edit();
  const status = await h.controller.saveNow();
  assert.equal(status.state, "failed");
  assert.equal(status.reason, "read-only volume");
  assert.equal(h.state.dirty, true, "a failed manual save keeps the edits unsaved");
});

let failed = 0;
for (const { name, body } of tests) {
  try {
    await body();
    console.log(`ok - ${name}`);
  } catch (error) {
    failed += 1;
    console.error(`not ok - ${name}\n${error.stack}`);
  }
}
if (failed) {
  console.error(`${failed} of ${tests.length} autosave unit tests failed`);
  process.exit(1);
}
console.log(`autosave unit tests passed (${tests.length})`);
