// SPDX-License-Identifier: AGPL-3.0-or-later
// Host storage only; native snapshot validation/materialization stays in Rust.
export const RECOVERY_DATABASE = "irondocuments-recovery";
const MAX_DOCUMENT = 64 * 1024 * 1024;
const MAX_TOTAL = 128 * 1024 * 1024;
const MAX_RECORDS = 64;

export class RecoveryStore {
  constructor(factory = globalThis.indexedDB, limits = {}) {
    this.factory = factory;
    this.maxDocument = limits.maxDocument ?? MAX_DOCUMENT;
    this.maxTotal = limits.maxTotal ?? MAX_TOTAL;
    this.maxRecords = limits.maxRecords ?? MAX_RECORDS;
    this.opening = null;
  }
  open() {
    if (!this.opening) {
      this.opening = new Promise((resolve, reject) => {
        if (!this.factory) { reject(new Error("Browser recovery storage is unavailable.")); return; }
        const request = this.factory.open(RECOVERY_DATABASE, 1);
        request.onupgradeneeded = () => {
          request.result.createObjectStore("checkpoints", { keyPath: "id" });
          request.result.createObjectStore("metadata", { keyPath: "id" });
        };
        request.onsuccess = () => {
          request.result.onversionchange = () => { request.result.close(); this.opening = null; };
          resolve(request.result);
        };
        request.onerror = () => reject(request.error);
        request.onblocked = () => reject(new Error("Recovery storage upgrade is blocked by another tab."));
      }).catch((error) => { this.opening = null; throw error; });
    }
    return this.opening;
  }
  async list() {
    const db = await this.open();
    return new Promise((resolve, reject) => {
      const request = db.transaction("metadata").objectStore("metadata").getAll();
      request.onsuccess = () => resolve(request.result.sort((a, b) => b.updatedAt - a.updatedAt));
      request.onerror = () => reject(request.error);
    });
  }
  async get(id) {
    const db = await this.open();
    return new Promise((resolve, reject) => {
      const request = db.transaction("checkpoints").objectStore("checkpoints").get(id);
      request.onsuccess = () => resolve(request.result);
      request.onerror = () => reject(request.error);
    });
  }
  async put(record) {
    if (record.schema !== 1 || !(record.bytes instanceof Uint8Array) || record.bytes.length > this.maxDocument) {
      throw new Error("Recovery snapshot schema or document size exceeds the storage limits.");
    }
    const db = await this.open();
    return new Promise((resolve, reject) => {
      const transaction = db.transaction(["checkpoints", "metadata"], "readwrite");
      const metadata = transaction.objectStore("metadata");
      let failure;
      const request = metadata.getAll();
      request.onsuccess = () => {
        const others = request.result.filter((entry) => entry.id !== record.id);
        const total = others.reduce((sum, entry) => sum + entry.byteCount, 0) + record.bytes.length;
        if (others.length >= this.maxRecords || total > this.maxTotal) {
          failure = new Error("Recovery storage limit reached. Discard an older recovery before retrying.");
          transaction.abort();
          return;
        }
        const summary = { id: record.id, schema: 1, title: String(record.title).slice(0, 256),
          updatedAt: record.updatedAt, byteCount: record.bytes.length, revision: record.revision };
        transaction.objectStore("checkpoints").put({ ...record, title: summary.title });
        metadata.put(summary);
      };
      transaction.oncomplete = () => resolve();
      transaction.onabort = transaction.onerror = () => reject(failure ?? transaction.error ?? new Error("Recovery write failed."));
    });
  }
  async remove(id) {
    const db = await this.open();
    return new Promise((resolve, reject) => {
      const transaction = db.transaction(["checkpoints", "metadata"], "readwrite");
      transaction.objectStore("checkpoints").delete(id);
      transaction.objectStore("metadata").delete(id);
      transaction.oncomplete = () => resolve();
      transaction.onabort = transaction.onerror = () => reject(transaction.error ?? new Error("Could not discard recovery."));
    });
  }
}
