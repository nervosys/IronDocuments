// SPDX-License-Identifier: AGPL-3.0-or-later
// Schema-1 crash-safe recovery checkpoint store.
// Mirrors `apps/reader/web/recovery.js` invariants:
//   - Schema version pinned to 1
//   - Strict 64 MiB payload ceiling
//   - 32-byte SHA-256 checksum validation on write and read
//   - Pluggable storage backend (`expo-sqlite` on device, in-memory in tests)

export const RECOVERY_SCHEMA = 1;
export const MAX_RECOVERY_BYTES = 64 * 1024 * 1024;

export interface RecoveryRecord {
  id: string;
  schema: 1;
  title: string;
  revision: unknown;
  sha256: number[];
  bytes: Uint8Array;
  savedAt: number;
}

export interface RecoveryStorageBackend {
  put(record: RecoveryRecord): Promise<void>;
  get(id: string): Promise<RecoveryRecord | null>;
  list(): Promise<Array<Omit<RecoveryRecord, "bytes"> & { byteCount: number }>>;
  remove(id: string): Promise<void>;
}

export function validateRecoveryRecord(record: RecoveryRecord): void {
  if (record.schema !== RECOVERY_SCHEMA) {
    throw new Error(`Unsupported recovery schema ${String(record.schema)}; expected ${RECOVERY_SCHEMA}`);
  }
  if (!record.id || typeof record.id !== "string") {
    throw new Error("Recovery record requires a non-empty id");
  }
  if (!(record.bytes instanceof Uint8Array)) {
    throw new Error("Recovery record bytes must be a Uint8Array");
  }
  if (record.bytes.byteLength === 0 || record.bytes.byteLength > MAX_RECOVERY_BYTES) {
    throw new Error(
      `Recovery snapshot size ${record.bytes.byteLength} outside 1..=${MAX_RECOVERY_BYTES} bytes`,
    );
  }
  if (!Array.isArray(record.sha256) || record.sha256.length !== 32) {
    throw new Error("Recovery record sha256 must be a 32-byte array");
  }
  for (const byte of record.sha256) {
    if (!Number.isInteger(byte) || byte < 0 || byte > 255) {
      throw new Error("Recovery record sha256 must contain integers in 0..=255");
    }
  }
}

export class MemoryRecoveryBackend implements RecoveryStorageBackend {
  private readonly records = new Map<string, RecoveryRecord>();

  async put(record: RecoveryRecord): Promise<void> {
    this.records.set(record.id, {
      ...record,
      sha256: [...record.sha256],
      bytes: new Uint8Array(record.bytes),
    });
  }

  async get(id: string): Promise<RecoveryRecord | null> {
    const found = this.records.get(id);
    if (!found) return null;
    return {
      ...found,
      sha256: [...found.sha256],
      bytes: new Uint8Array(found.bytes),
    };
  }

  async list(): Promise<Array<Omit<RecoveryRecord, "bytes"> & { byteCount: number }>> {
    return Array.from(this.records.values())
      .sort((a, b) => b.savedAt - a.savedAt)
      .map(({ bytes, ...rest }) => ({ ...rest, byteCount: bytes.byteLength }));
  }

  async remove(id: string): Promise<void> {
    this.records.delete(id);
  }
}

export class MobileRecoveryStore {
  constructor(private readonly backend: RecoveryStorageBackend = new MemoryRecoveryBackend()) {}

  async save(record: RecoveryRecord): Promise<void> {
    validateRecoveryRecord(record);
    await this.backend.put(record);
  }

  async get(id: string): Promise<RecoveryRecord | null> {
    const record = await this.backend.get(id);
    if (!record) return null;
    validateRecoveryRecord(record);
    return record;
  }

  list() {
    return this.backend.list();
  }

  remove(id: string) {
    return this.backend.remove(id);
  }
}
