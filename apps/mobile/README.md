# IronDocuments Mobile (Expo Go)

Cross-platform iOS & Android studio for IronDocuments built on **Expo SDK 52** and **Expo Router v4** — zero-eject Expo Go compatible out of the box.

## Architecture

| Tier | Transport | Runtime | Use Case |
| --- | --- | --- | --- |
| **Tier 1 (Default)** | `WasmWebViewTransport` | Local offline WebView executing the compiled Rust `irondoc_reader` WASM binary | Instant iOS & Android Expo Go testing with full ADF, calc, template, proposal, and comment parity |
| **Tier 1B** | `CompanionBridgeTransport` | LAN WebSocket `adf-sync/v1` client | Live multi-device convergence & ephemeral agent presence paired with Desktop Reader |
| **Tier 2** | `RustNativeTurboTransport` | EAS Prebuild UniFFI / JSI TurboModule (`apps/reader/src/mobile.rs`) | Production App Store / Play Store builds for 100k-row workbooks & large PDFs |

## Quick Start (Expo Go)

```bash
# 1. Build the Rust WebReader WASM bundle and copy it into apps/mobile/assets/wasm/
wasm-pack build irondocuments-rs/apps/reader --target web --out-dir web/pkg --dev
cd apps/mobile
npm install
npm run sync-wasm

# 2. Launch Metro and scan the QR code with Expo Go on iOS or Android
npx expo start
```

## Automated Verification

```bash
node apps/mobile/scripts/verify-mobile.mjs
```

Runs:
1. Expo Go manifest compatibility gate (zero eject-only native plugins)
2. Exact 13-token Office Light & Office Dark palette parity + WCAG AA >= 4.5:1 contrast audit against `irondocuments-rs/apps/reader/src/theme.rs`
3. Schema-1 `MobileRecoveryStore` integrity & 64 MiB cap checks
4. Live headless Playwright execution of `bridgeHtml.ts` against the real compiled Rust WASM `WebReader` (`capabilities`, `list_templates`, `create_from_template`, `propose_transaction`, selective-hunk `accept_proposal`, anchored `add_comment` / `reply_comment` / `resolve_comment`, `preview_export`, `render_page`)
