// SPDX-License-Identifier: AGPL-3.0-or-later
//! NS-ONTO-001 conformance: the declaration must describe the product that
//! actually exists.
//!
//! `tests/agent_surface.rs` already pins the `describe` ontology to the command
//! line. This goes the rest of the way, to the surface an agent actually
//! arrives through: every capability declared must be reachable on each surface
//! it claims, and every entry point the engine serves must be declared or named
//! in `unmapped`.
//!
//! Both directions matter, and they catch opposite defects. A declared
//! invocation nobody serves is a promise the engine does not keep, and a caller
//! learns of it by being refused. A served entry point nobody declared is
//! worse: the capability exists and no amount of reading the description
//! reveals it, so the agents that reach this engine through that door never
//! find it.

use std::collections::BTreeSet;

use irondocuments::ontology::ns_onto::spec::{self, Route};
use irondocuments::ontology::ns_onto::surface::SurfaceKind;

/// Every subcommand the CLI actually exposes, from its own `--help`.
///
/// Parsed from the running binary rather than listed here: a list written in
/// this file would be one more thing to keep in step, which is the defect the
/// test exists to catch.
///
/// `help` is deliberately kept. It is an entry point the product serves, so
/// NS-ONTO-001 §7.4 requires it to be accounted for — and the manifest accounts
/// for it by naming it in `unmapped`, which is the honest answer: it describes
/// the argument parser, not the engine.
fn cli_entry_points() -> BTreeSet<String> {
    let exe = env!("CARGO_BIN_EXE_irondoc");
    let output = std::process::Command::new(exe)
        .arg("--help")
        .output()
        .expect("run irondoc --help");
    let help = String::from_utf8_lossy(&output.stdout).to_string();

    let mut out = BTreeSet::new();
    let mut in_commands = false;
    for line in help.lines() {
        if line.starts_with("Commands:") {
            in_commands = true;
            continue;
        }
        if !in_commands {
            continue;
        }
        if line.starts_with("Options:") {
            break;
        }
        // A command line is indented exactly two spaces; its description
        // continuation is indented further.
        if !line.starts_with("  ") || line.starts_with("   ") {
            continue;
        }
        if let Some(name) = line.split_whitespace().next()
            && name.chars().all(|c| c.is_ascii_lowercase() || c == '_')
        {
            out.insert(name.to_string());
        }
    }
    assert!(
        out.len() > 20,
        "the help output stopped parsing; got {out:?}"
    );
    out
}

/// Every tool the MCP server actually offers, from the tool table itself.
fn mcp_entry_points() -> BTreeSet<String> {
    irondocuments::mcp::tool_defs()
        .iter()
        .filter_map(|tool| tool.get("name").and_then(|n| n.as_str()))
        .map(str::to_string)
        .collect()
}

fn served_routes() -> Vec<Route> {
    let mut routes = Vec::new();
    for name in cli_entry_points() {
        routes.push(Route::on(SurfaceKind::Cli, "", name));
    }
    for name in mcp_entry_points() {
        routes.push(Route::on(SurfaceKind::Machine, "", name));
    }
    routes
}

#[test]
fn the_declaration_conforms_to_ns_onto_001() {
    let manifest = irondocuments::ontology::manifest();
    let certification = spec::certify_manifest(&manifest, &served_routes());

    assert!(certification.conforms(), "{}", certification.report());
    // §2.1 — a run that checked nothing must not read as a pass.
    assert_eq!(certification.checked, spec::CLAUSES.len());
    assert_eq!(certification.revision, spec::REVISION);
}

/// The paired failure test §2.1 requires. A conformance check that cannot fail
/// is a false assurance, and it reads exactly like a passing one.
#[test]
fn an_entry_point_nobody_declared_is_caught() {
    let manifest = irondocuments::ontology::manifest();
    let mut routes = served_routes();
    routes.push(Route::on(SurfaceKind::Machine, "", "undeclared_tool"));

    let certification = spec::certify_manifest(&manifest, &routes);
    assert!(!certification.conforms());
    assert!(
        certification
            .findings
            .iter()
            .any(|f| f.clause == "served-entry-points-are-declared"),
        "{}",
        certification.report()
    );
}

/// The other direction: a capability that claims a door the engine does not
/// open.
#[test]
fn a_capability_unreachable_where_it_claims_is_caught() {
    let manifest = irondocuments::ontology::manifest();
    let cli_only: Vec<Route> = served_routes()
        .into_iter()
        .filter(|r| r.surface == SurfaceKind::Cli)
        .collect();

    let certification = spec::certify_manifest(&manifest, &cli_only);
    assert!(
        !certification.conforms(),
        "dropping every MCP tool should be caught"
    );
    assert!(
        certification
            .findings
            .iter()
            .any(|f| f.clause == "declared-paths-are-served"),
        "{}",
        certification.report()
    );
}

/// Every capability an agent can reach is one the manifest can speak about:
/// what it does to state, and whether an autonomous caller should.
#[test]
fn every_mcp_tool_has_a_declared_effect_and_agent_safety() {
    let manifest = irondocuments::ontology::manifest();
    for tool in mcp_entry_points() {
        let declared = manifest.capabilities.iter().find(|c| {
            c.all_invocations()
                .into_iter()
                .any(|(surface, _, path)| surface == SurfaceKind::Machine && path == tool)
        });
        assert!(
            declared.is_some(),
            "MCP tool `{tool}` is reachable and undeclared"
        );
    }
}

/// Bi-directional reachability for WASM runtime entry points (`src/wasm.rs` vs
/// `irondocuments::ontology::WASM_EXPORTS`), ensuring browser/edge WASM exports
/// cannot drift from the engine ontology.
#[test]
fn wasm_runtime_exports_match_ontology_bidirectionally() {
    let wasm_src = include_str!("../src/wasm.rs");
    let mut actual: BTreeSet<String> = BTreeSet::new();
    for line in wasm_src.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("#[wasm_bindgen(js_name = \"")
            && let Some(name) = rest.strip_suffix("\")]")
        {
            actual.insert(name.to_string());
        }
    }
    let declared: BTreeSet<String> = irondocuments::ontology::WASM_EXPORTS
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    assert!(
        !actual.is_empty(),
        "failed to parse js_name exports from src/wasm.rs"
    );
    assert_eq!(
        actual, declared,
        "WASM runtime entry points in src/wasm.rs drifted from ontology::WASM_EXPORTS"
    );
}

/// NS-ONTO-001 RDF projection, SHACL conformance, deterministic fingerprinting,
/// and §7.2 currency check (with paired negative test proving stale descriptors
/// are caught).
#[test]
fn rdf_projection_conforms_to_shacl_and_currency_check_catches_stale_spec() {
    use irondocuments::ontology;
    use irondocuments::ontology::ns_onto::{conform, parse, spec};

    let nquads = ontology::emit_nquads();
    assert!(
        nquads.contains(ontology::standard_revision()),
        "projected RDF must carry ns:standardRevision {}",
        ontology::standard_revision()
    );
    let parsed = parse::parse_nquads(&nquads).expect("emitted N-Quads must parse cleanly");
    let shacl = conform::check(&irondocuments::ontology::ns_onto::shapes::shapes(), &parsed);
    assert!(shacl.conforms(), "RDF projection failed SHACL: {shacl:?}");

    let fp = ontology::graph_fingerprint();
    assert!(
        fp.hex().is_some(),
        "non-empty RDF graph must produce a SHA-256 fingerprint"
    );

    let jsonld = ontology::emit_jsonld();
    assert!(jsonld.get("@context").is_some());
    assert!(jsonld.get("@graph").is_some());

    // §7.2 currency check: current descriptor passes; mutated revision fails.
    let current = ontology::spec_descriptor();
    assert!(
        matches!(ontology::check_currency(&current), spec::Currency::Current),
        "vendored descriptor must report Current"
    );
    let mut stale = current.clone();
    stale.revision = "2099-01-01".into();
    assert!(
        !matches!(ontology::check_currency(&stale), spec::Currency::Current),
        "§2.1 paired negative check: mismatched standard revision must not report Current"
    );
}
