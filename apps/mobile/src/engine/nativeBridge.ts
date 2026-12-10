// SPDX-License-Identifier: AGPL-3.0-or-later
// Tier 2 EAS Production Dev-Build adapter for a UniFFI / JSI Rust TurboModule
// backed directly by `irondocuments-rs/apps/reader/src/mobile.rs`.
// Expo Go runs Tier 1 (`WasmWebViewTransport`); once built with EAS Prebuild,
// `isNativeRustModuleAvailable()` flips true and swaps in transparently.

import { CanvasOp, EngineTransport } from "./transport";

export interface NativeRustReaderModule {
  execute(action: string, paramsJson: string): string;
  executeUser(action: string, paramsJson: string): string;
  openBytes(bytes: number[], name?: string): string;
  renderPage(width: number, height: number, zoom: number): string;
  pageCount(): number;
  isDirty(): boolean;
  capabilities(): string;
}

declare global {
  var __IRON_DOCUMENTS_NATIVE__: NativeRustReaderModule | undefined;
}

export function isNativeRustModuleAvailable(): boolean {
  return typeof globalThis.__IRON_DOCUMENTS_NATIVE__ === "object" &&
    globalThis.__IRON_DOCUMENTS_NATIVE__ !== null;
}

export class RustNativeTurboTransport implements EngineTransport {
  readonly kind = "native" as const;

  private native(): NativeRustReaderModule {
    const mod = globalThis.__IRON_DOCUMENTS_NATIVE__;
    if (!mod) {
      throw new Error(
        "Native Rust TurboModule is unavailable in Expo Go. Use Tier 1 WASM WebView or build with EAS Prebuild.",
      );
    }
    return mod;
  }

  isReady(): boolean {
    return isNativeRustModuleAvailable();
  }

  async execute(
    action: string,
    params: Record<string, unknown> = {},
    asUser = false,
  ): Promise<Record<string, unknown>> {
    const mod = this.native();
    const raw = asUser
      ? mod.executeUser(action, JSON.stringify(params))
      : mod.execute(action, JSON.stringify(params));
    return JSON.parse(raw) as Record<string, unknown>;
  }

  async openBytes(bytes: Uint8Array, name?: string): Promise<Record<string, unknown>> {
    return JSON.parse(this.native().openBytes(Array.from(bytes), name)) as Record<string, unknown>;
  }

  async renderPage(width: number, height: number, zoom: number): Promise<CanvasOp[]> {
    return JSON.parse(this.native().renderPage(width, height, zoom)) as CanvasOp[];
  }

  async pageCount(): Promise<number> {
    return this.native().pageCount();
  }

  async isDirty(): Promise<boolean> {
    return this.native().isDirty();
  }

  async capabilities(): Promise<Record<string, unknown>> {
    return JSON.parse(this.native().capabilities()) as Record<string, unknown>;
  }
}
