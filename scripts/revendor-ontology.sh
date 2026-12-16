#!/usr/bin/env bash
# Re-vendor the NS-ONTO-001 vocabulary into the irondocuments crate.
#
#   scripts/revendor-ontology.sh [--check] [ONTOLOGY_CHECKOUT] [REV]
#
# Copies `src/` of the nervosys/Ontology crate at REV (default HEAD) into
# irondocuments-rs/vendor/nervosys-ontology/src/, where src/ontology.rs mounts
# it as the module `irondocuments::ontology::ns_onto`. The copy is upstream's
# files byte for byte with one mechanical rewrite: every `crate::` path becomes
# `crate::ontology::ns_onto::`, because inside irondocuments `crate` names
# irondocuments, not the ontology. crates.io refuses path dependencies, which
# is why the vocabulary is a module rather than a separate package.
#
# --check makes no changes: it rebuilds the copy in a temporary folder and
# fails if the committed copy differs from it (line endings ignored).
#
# ONTOLOGY_CHECKOUT defaults to $ONTOLOGY, then to an `Ontology` checkout beside
# this repository. Afterwards, update the table in VENDORED.md and run
#   (cd irondocuments-rs && cargo test --lib ontology::ns_onto && cargo test --test ontology)
# New normative clauses arrive as failures there. See VENDORED.md.
set -euo pipefail

check=0
if [[ "${1:-}" == "--check" ]]; then
    check=1
    shift
fi

repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
upstream="${1:-${ONTOLOGY:-$repo/../Ontology}}"
rev="${2:-HEAD}"
dest="$repo/irondocuments-rs/vendor/nervosys-ontology/src"
mount="crate::ontology::ns_onto::"

die() { echo "revendor-ontology: $*" >&2; exit 1; }

[[ -d "$upstream/.git" || -f "$upstream/.git" ]] || die "no Ontology checkout at $upstream (pass its path, or set ONTOLOGY)"
commit="$(git -C "$upstream" rev-parse --short "$rev^{commit}")" || die "$rev is not a commit in $upstream"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

# The committed tree, not the working copy, so the copy names a real commit.
git -C "$upstream" archive --format=tar "$commit" src Cargo.toml | tar -x -C "$work"

# Things the rewrite cannot carry. Each needs a person, so stop rather than
# produce a copy that compiles to something other than upstream.
if grep -rnE '\$crate|^[[:space:]]*#!\[|extern crate|env!\(|include_(str|bytes)!\(' "$work/src"; then
    die "upstream uses a construct the crate:: rewrite does not handle (listed above)"
fi

# The rewrite: `crate::` not preceded by an identifier character or `$`.
find "$work/src" -name '*.rs' -print0 | xargs -0 sed -i -E \
    "s/(^|[^\$[:alnum:]_])crate::/\\1${mount}/g"

# Upstream's dependencies must be ones irondocuments already declares for every
# target (the module is compiled for wasm32 too).
manifest="$repo/irondocuments-rs/Cargo.toml"
main_deps="$(awk '/^\[dependencies\]/{on=1;next} /^\[/{on=0} on' "$manifest")"
missing=0
while read -r name; do
    [[ -z "$name" ]] && continue
    if ! grep -qE "^${name}[[:space:]]*=" <<<"$main_deps"; then
        echo "revendor-ontology: upstream needs '$name', missing from [dependencies] in irondocuments-rs/Cargo.toml" >&2
        missing=1
    fi
done < <(awk '/^\[dependencies\]/{on=1;next} /^\[/{on=0} on && /=/{sub(/[[:space:]]*=.*/,""); print}' "$work/Cargo.toml")
[[ $missing == 0 ]] || die "add the dependencies above, then run this again"

if [[ $check == 1 ]]; then
    if diff -r --strip-trailing-cr "$work/src" "$dest" >/dev/null; then
        echo "vendor/nervosys-ontology/src matches Ontology $commit after the rewrite"
        exit 0
    fi
    diff -r --strip-trailing-cr "$work/src" "$dest" | head -40 >&2 || true
    die "vendor/nervosys-ontology/src differs from Ontology $commit after the rewrite"
fi

rm -rf "$dest"
cp -r "$work/src" "$dest"
echo "vendored Ontology $commit into irondocuments-rs/vendor/nervosys-ontology/src"
echo "next: record $commit in VENDORED.md, then run the ontology tests (see the header of this script)"
