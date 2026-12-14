# nervosys-ontology, vendored

The company capability vocabulary, copied in rather than depended on across
repositories, and compiled as part of the `irondocuments` crate.

| | |
| --- | --- |
| **Origin** | `https://github.com/nervosys/Ontology`, crate root |
| **Standard** | NS-ONTO-001, revision **2026-09-09** |
| **Source commit** | `0bfc51f`, merged to `master` as `6c797e4` |
| **Copied** | `src/`, with one mechanical rewrite (below) |
| **Not copied** | `Cargo.toml`, `hub/`, `dashboard/`, `docs/`, `fixtures/`, `shapes/`, `spec/` |
| **Mounted as** | `irondocuments::ontology::ns_onto` |

## Why a copy

NS-ONTO-001 §7.1 requires a project to be able to evaluate its normative
obligations *without network access*, and describes the delivery mechanism as
re-vendoring: a newer copy arrives carrying new clauses, which show up here as
failing tests — the copy's own unit tests and `tests/ontology.rs`. That is the
earliest this project can learn of them without watching the hub, and it is
why the copy is the design rather than a workaround.

The alternative — a path dependency on a sibling checkout — was tried and
removed. This repository's CI is a single `actions/checkout`, so a path
dependency outside it builds on a developer's machine and nowhere else.

`hub/` is deliberately absent. It is the company-side runner that reads what
projects emit; a project never reads the hub, and §7 makes that a visibility
boundary rather than a convenience.

## Why a module, not a package

Until 2.0.0 the copy was its own package, `nervosys-ontology`, reached through
a path dependency and excluded from the workspace. crates.io refuses a crate
whose dependencies are paths, so `irondocuments` could not be published. The
copy is now compiled as a module of `irondocuments`:

- `src/ontology.rs` mounts `vendor/nervosys-ontology/src/lib.rs` with
  `#[path]` as `pub mod ns_onto`, so the public path stays
  `irondocuments::ontology::ns_onto::...`.
- Inside `irondocuments`, `crate` names `irondocuments`, so every `crate::`
  path in the copy is rewritten to `crate::ontology::ns_onto::`. That is the
  only change; every other byte is upstream's.
- The mount carries `#[rustfmt::skip]`: this crate's edition-2024 rustfmt would
  otherwise reformat upstream's edition-2021 layout and the copy would stop
  matching upstream.
- The copy's dependencies (`serde`, `serde_json`, `sha2`) are declared in
  `irondocuments-rs/Cargo.toml` for every target, wasm32 included, because the
  module is compiled wherever the crate is.
- The copy's unit tests run with the crate's own (`cargo test --lib`), and
  clippy lints it with the rest of the crate.

## Re-vendoring

From the repository root, with an Ontology checkout beside this repository (or
its path given as the first argument, or in `$ONTOLOGY`):

```bash
scripts/revendor-ontology.sh                     # copy src/ at the checkout's HEAD
scripts/revendor-ontology.sh ../Ontology master  # or name the checkout and revision
cd irondocuments-rs
cargo test --lib ontology::ns_onto               # upstream's own tests
cargo test --test ontology                       # new clauses arrive as failures here
```

The script copies `src/` from the named commit (not the working copy), applies
the `crate::` rewrite, and refuses when upstream uses something the rewrite
cannot carry (`$crate`, a crate-level `#![...]` attribute, `extern crate`,
`env!`, `include_str!`/`include_bytes!`) or needs a dependency
`irondocuments-rs/Cargo.toml` does not declare for every target. Then update the
table above with the commit it reports.

`scripts/revendor-ontology.sh --check [checkout] [revision]` changes nothing and
fails if the committed copy differs from upstream after the rewrite; use it to
confirm the copy has not been edited by hand.

Then read the failures: each one is a normative obligation this project has not
yet met, citing the section that requires it.

## Upstream state

The amendment this copy carries (`Invocation`, `Capability::primary_surface`,
`Route::surface`, and the two §7.4 clauses) merged to Ontology `master` on
2026-12-07 in [PR #1](https://github.com/nervosys/Ontology/pull/1). All 16 files
under `src/` matched `6c797e4` that day, and on 2026-12-14
`scripts/revendor-ontology.sh --check ../Ontology 6c797e4` confirmed the module
form is that commit plus the rewrite. Re-vendor from `master`.

## Currency

NS-ONTO-001 §7.2 has currency checked from both ends, and neither end reads the
company datastore. This copy states the revision it holds, above and in
`spec::REVISION`. The other half — comparing against the published descriptor
at `/spec/ns-onto-001.json` — needs a reachable publisher and is not wired up
here; a copy cannot tell on its own that a newer one exists.
