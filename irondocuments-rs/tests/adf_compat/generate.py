# SPDX-License-Identifier: AGPL-3.0-or-later
"""Regenerate the ADF backward-compatibility fixtures from the code that wrote them.

Each fixture is written by the `irondoc` CLI *as built at a commit of its ADF
minor's era* (the one that introduced it, unless the era says otherwise), never
by today's code, so the fixtures carry each era's real encoding. Beside each fixture this records what that same old CLI
read back (`*.golden.json`); `tests/adf_compat.rs` then checks that today's
code reads the file and reports every one of those values unchanged.

Usage (from the repository root):

    python irondocuments-rs/tests/adf_compat/generate.py WORK_DIR [ERA ...]

WORK_DIR holds a git worktree and a shared cargo target directory; it can be
deleted afterwards. With no ERA arguments every era is regenerated. Requires a
clean checkout of the commits listed in ERAS (they are in this repository's
history) and a Rust toolchain that still builds them.

Regenerated fixtures will not match the committed bytes: the CLI host, not the
request, supplies a transaction's actor and its wall-clock timestamp, and both
are stored. The goldens therefore compare what a reader reports, never bytes.
"""

import json
import os
import shutil
import struct
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[2]
INPUTS = HERE / "inputs"

ACTOR = 7
TIMESTAMP = 1_700_000_000_000


def run(args, cwd=None, env=None):
    result = subprocess.run(args, cwd=cwd, env=env, capture_output=True, text=True)
    if result.returncode != 0:
        raise SystemExit(f"command failed: {args}\n{result.stdout}\n{result.stderr}")
    return result.stdout


class Era:
    """One historical CLI, built from its commit in a reusable worktree."""

    def __init__(self, work, commit):
        self.work = Path(work)
        self.commit = commit
        self.tree = self.work / "tree"
        self.target = self.work / "target"
        self.out = self.work / "out"

    def build(self):
        # WORK_DIR/bins/<commit>.exe, when present, is used as-is: building
        # every era once and keeping the binaries makes regeneration cheap.
        prebuilt = self.work / "bins" / (self.commit + (".exe" if os.name == "nt" else ""))
        if prebuilt.exists():
            self.exe = str(prebuilt)
            self.reset_out()
            return
        if not self.tree.exists():
            run(["git", "-C", str(REPO), "worktree", "add", "--detach", str(self.tree), self.commit])
        else:
            run(["git", "-C", str(self.tree), "checkout", "--quiet", "--detach", self.commit])
        env = dict(os.environ, CARGO_TARGET_DIR=str(self.target))
        crate, binary = LAYOUT.get(self.commit, ("irondocuments-rs", "irondoc"))
        run(["cargo", "build", "--quiet", "--bin", binary], cwd=self.tree / crate, env=env)
        exe = self.target / "debug" / (binary + (".exe" if os.name == "nt" else ""))
        self.exe = str(exe)
        self.reset_out()

    def reset_out(self):
        if self.out.exists():
            shutil.rmtree(self.out)
        self.out.mkdir(parents=True)

    def cli(self, *args):
        env = dict(os.environ, IRONDOC_REPLICA="0", IRONDOCUMENTS_NO_TELEMETRY="1")
        return run([self.exe, *[str(a) for a in args]], cwd=self.out, env=env)

    def state(self, path):
        return json.loads(self.cli("state", path))

    def transact(self, source, output, commands, flags=(), **extra):
        """Apply one transaction to `source`, writing native ADF to `output`."""
        current = self.state(source)
        request = {
            "actor": ACTOR,
            "base_revision": current["revision"],
            "timestamp": TIMESTAMP,
            "commands": commands,
            **extra,
        }
        req = self.out / "request.json"
        req.write_text(json.dumps(request))
        written = json.loads(self.cli("transaction", "--request", req, "--output", output, *flags, source))
        return written.get("receipt", written)

    def input(self, name):
        shutil.copy(INPUTS / name, self.out / name)
        return name


def adf_minor(path):
    data = Path(path).read_bytes()
    if data[:4] != b"\x89ADF":
        raise SystemExit(f"{path} is not ADF")
    major, minor = struct.unpack_from("<HH", data, 4)
    return major, minor


def para(text):
    return {"block": "paragraph", "content": [{"inline": "run", "text": text}]}


def block_id(state, index):
    return state["blocks"][index][0]


# --- eras ---------------------------------------------------------------------
#
# Each function writes one or more fixtures with its era's CLI and returns, for
# each, the top-level `state` keys whose values the golden keeps. `revision` is
# never kept: the revision token's schema changed (2 -> 3) by design.


def era_m4_prose(era):
    era.input("prose.md")
    s = era.state("prose.md")
    era.transact("prose.md", "m4_prose_1.adf", [
        {"command": "insert_block", "after": block_id(s, 1), "block": para("Inserted after the first paragraph.")},
        {"command": "replace_block", "target": block_id(s, 2), "block": para("Second paragraph, replaced.")},
    ])
    s = era.state("m4_prose_1.adf")
    deleted = era.transact("m4_prose_1.adf", "m4_prose_2.adf", [
        {"command": "delete_block", "target": block_id(s, 4)},
    ])
    era.transact("m4_prose_2.adf", "m4_prose.adf", [
        {"command": "undo", "transaction": deleted["transaction"]},
    ])
    return {"m4_prose.adf": ["blocks"]}


def era_m1_prose(era):
    # Minor 1: prose, as `convert --to adf` wrote it before any edit path. Built
    # at 5ab6c86, the last commit before the rename, whose `apdf` CLI was the
    # last to stamp minor 1 (83b405a stamps every file 1.2). That CLI had no
    # `state` command, so the golden records its markdown.
    era.input("prose.md")
    era.cli("convert", "prose.md", "--to", "adf", "--output", "m1_prose.adf")
    return {"m1_prose.adf": ["cli:markdown"]}


def era_m2_workbook(era):
    # Minor 2: the profile word and the workbook chunks, from `convert`.
    era.input("start.xlsx")
    era.cli("convert", "start.xlsx", "--to", "adf", "--output", "m2_workbook.adf")
    return {"m2_workbook.adf": ["cli:sheet"]}


# No minor-3 era: no commit ever wrote a 1.3 file. 758871d introduced minors 3
# and 4 together, and its writer stamped every logged file with the current
# minor (4), so a typed cell edit alone still produced 1.4. The m4 fixtures
# carry minor 3's typed cell operations.


def era_m4_workbook(era):
    era.input("start.xlsx")
    first = era.transact("start.xlsx", "m4_workbook_1.adf", [
        {"command": "set_cell", "sheet": 0, "cell": {"row": 1, "column": 1, "formula": "2*21", "value": {"type": "empty"}}},
        {"command": "set_cell", "sheet": 0, "cell": {"row": 10, "column": 0, "value": {"type": "text", "value": "Added in minor 4"}}},
        {"command": "recalculate"},
    ])
    era.transact("m4_workbook_1.adf", "m4_workbook.adf", [
        {"command": "clear_cell", "sheet": 0, "row": 0, "column": 1},
    ])
    return {"m4_workbook.adf": ["workbook"]}


def structure(axis, delete, at, count):
    return {"axis": axis, "delete": delete, "at": at, "count": count}


def era_m5_structure(era):
    # Minor 5: structural sheet edits (insert/delete rows and columns).
    era.input("start.xlsx")
    era.transact("start.xlsx", "m5_structure_1.adf", [
        {"command": "structural_edit", "sheet": 0, "edit": structure("row", False, 1, 2)},
    ])
    era.transact("m5_structure_1.adf", "m5_structure.adf", [
        {"command": "structural_edit", "sheet": 0, "edit": structure("column", False, 0, 1)},
    ])
    return {"m5_structure.adf": ["workbook"]}


def era_m6_delete_undo(era):
    # Minor 6: an undo of a structural delete restores the deleted layout.
    era.input("start.xlsx")
    deleted = era.transact("start.xlsx", "m6_delete_1.adf", [
        {"command": "structural_edit", "sheet": 0, "edit": structure("row", True, 2, 1)},
    ])
    era.transact("m6_delete_1.adf", "m6_delete_undo.adf", [
        {"command": "undo", "transaction": deleted["transaction"]},
    ])
    return {"m6_delete_undo.adf": ["workbook"]}


def era_m7_frozen_undo(era):
    # Minor 7: an undo of a delete that shrank a frozen pane restores the pane.
    # frozen.xlsx freezes its first row; deleting that row removes the freeze.
    era.input("frozen.xlsx")
    deleted = era.transact("frozen.xlsx", "m7_frozen_1.adf", [
        {"command": "structural_edit", "sheet": 0, "edit": structure("row", True, 0, 1)},
    ])
    era.transact("m7_frozen_1.adf", "m7_frozen_undo.adf", [
        {"command": "undo", "transaction": deleted["transaction"]},
    ])
    return {"m7_frozen_undo.adf": ["workbook"]}


def era_m8_merge(era):
    # Minor 8: merge and unmerge as commands.
    era.input("start.xlsx")
    era.transact("start.xlsx", "m8_merge_1.adf", [
        {"command": "merge_cells", "sheet": 0, "range": "C12:D13"},
    ])
    era.transact("m8_merge_1.adf", "m8_merge.adf", [
        {"command": "set_cell", "sheet": 0, "cell": {"row": 11, "column": 2, "value": {"type": "text", "value": "merged in minor 8"}}},
    ])
    return {"m8_merge.adf": ["workbook"]}


def section_block(state, section, text):
    for node, block in state["sections"][section]["blocks"]:
        if text in json.dumps(block):
            return node
    raise SystemExit(f"no block containing {text!r} in section {section}")


def era_m9_sections(era):
    # Minor 9: prose sections after the first are edited through the log.
    era.input("sections.html")
    s = era.state("sections.html")
    era.transact("sections.html", "m9_sections.adf", [
        {"command": "replace_block", "target": section_block(s, 1, "Alpha two."), "block": para("Alpha two, revised in minor 9.")},
        {"command": "insert_block", "after": None, "section": 2, "block": para("Intro three.")},
        {"command": "insert_block", "after": section_block(s, 2, "Gamma three."), "section": 2, "block": para("Delta three.")},
    ])
    return {"m9_sections.adf": ["sections"]}


def era_m10_keyed(era):
    # Minor 10: a keyed transaction records its request fingerprint.
    era.input("prose.md")
    s = era.state("prose.md")
    era.transact("prose.md", "m10_keyed.adf", [
        {"command": "replace_block", "target": block_id(s, 2), "block": para("Replaced by a keyed transaction.")},
    ], idempotency_key="adf-compat-minor-10")
    return {"m10_keyed.adf": ["blocks"]}


def era_m11_proposal(era):
    # Minor 11: a staged proposal and its review queue.
    era.input("prose.md")
    s = era.state("prose.md")
    era.transact("prose.md", "m11_proposal.adf", [
        {"command": "insert_block", "after": block_id(s, 1), "block": para("Proposed in minor 11.")},
    ], flags=("--propose", "--rationale", "compatibility fixture"))
    return {"m11_proposal.adf": ["blocks", "cli:proposals"]}


def era_m12_undo_unit(era):
    # Minor 12: edits that join one undo unit. The window is the widest allowed
    # (60 s) because each CLI run stamps its own clock, seconds apart.
    era.input("prose.md")
    s = era.state("prose.md")
    target = block_id(s, 2)
    unit = {"group": "adf-compat-typing", "window_ms": 60000}
    era.transact("prose.md", "m12_unit_1.adf", [
        {"command": "replace_block", "target": target, "block": para("Typed once.")},
    ], coalesce=unit)
    era.transact("m12_unit_1.adf", "m12_undo_unit.adf", [
        {"command": "replace_block", "target": target, "block": para("Typed once, twice.")},
    ], coalesce=unit)
    return {"m12_undo_unit.adf": ["blocks"]}


def era_m13_compacted(era):
    # Minor 13: a compaction record, written by `irondoc compact`.
    era.input("prose.md")
    s = era.state("prose.md")
    era.transact("prose.md", "m13_history_1.adf", [
        {"command": "replace_block", "target": block_id(s, 2), "block": para("First edit.")},
    ])
    s = era.state("m13_history_1.adf")
    era.transact("m13_history_1.adf", "m13_history_2.adf", [
        {"command": "replace_block", "target": block_id(s, 3), "block": para("Second edit.")},
    ])
    era.cli("compact", "m13_history_2.adf", "--keep-last", "1", "--output", "m13_compacted.adf")
    return {"m13_compacted.adf": ["blocks"]}


def era_m14_sheets(era):
    # Minor 14: worksheet add, remove and rename as one logged operation.
    era.input("start.xlsx")
    era.transact("start.xlsx", "m14_sheets_1.adf", [
        {"command": "add_sheet", "name": "Added in minor 14", "index": None},
    ])
    era.transact("m14_sheets_1.adf", "m14_sheets.adf", [
        {"command": "rename_sheet", "sheet": 0, "name": "Renamed in minor 14"},
    ])
    return {"m14_sheets.adf": ["workbook"]}


def era_m15_styles(era):
    # Minor 15: cell styles in the Styles chunk, and the set-style operation.
    # Not built at ea02f16, which introduced minor 15: that commit added the
    # storage but no importer produced styles yet, so nothing it could write was
    # stamped 15. 9f379c3 is the last minor-15 commit and imports xlsx styles
    # and sets them with `irondoc style`, so this exercises both halves.
    era.input("styled.xlsx")
    era.transact("styled.xlsx", "m15_styles_1.adf", [
        {"command": "set_cell", "sheet": 0, "cell": {"row": 30, "column": 0, "value": {"type": "text", "value": "Edited in minor 15"}}},
    ])
    era.cli("style", "m15_styles_1.adf", "--range", "A31:B31", "--bold", "--fill", "#FFEE88", "--output", "m15_styles.adf")
    return {"m15_styles.adf": ["workbook"]}


def era_m17_sheet_layout(era):
    # Minor 17: sheet move, hide and show, and row height and column width.
    era.input("start.xlsx")
    era.transact("start.xlsx", "m17_layout_1.adf", [
        {"command": "add_sheet", "name": "Second", "index": None},
        {"command": "move_sheet", "sheet": 1, "to": 0},
    ])
    era.transact("m17_layout_1.adf", "m17_sheet_layout.adf", [
        {"command": "set_sheet_hidden", "sheet": 0, "hidden": True},
        {"command": "resize", "sheet": 1, "axis": "column", "at": 0, "sizes": [24.5, 9.0]},
        {"command": "resize", "sheet": 1, "axis": "row", "at": 2, "sizes": [30.0]},
    ])
    return {"m17_sheet_layout.adf": ["workbook"]}


def era_m16_slides(era):
    # Minor 16: slide add, move, title and notes as logged operations. No read
    # command of this era applied them (only the reader app did, through
    # `Editor::slides`), so the golden cannot record their effect; SLIDES below
    # states it instead, from the operations applied here.
    era.input("deck.pptx")
    era.transact("deck.pptx", "m16_slides.adf", [
        {"command": "add_slide", "at": 1, "title": "Added in minor 16", "notes": "Notes added in minor 16"},
        {"command": "set_slide_title", "id": 1, "title": "Retitled in minor 16"},
        {"command": "set_slide_notes", "id": 2, "notes": "Notes set in minor 16"},
    ])
    return {"m16_slides.adf": ["sections"]}


def frame(x, y, text):
    return {"block": "frame", "x": x, "y": y, "width": 200.0, "height": 80.0, "blocks": [para(text)]}


def era_m18_frames(era):
    # Minor 18: a slide frame block, inserted and then moved with place_frame.
    era.input("deck.pptx")
    s = era.state("deck.pptx")
    anchor = s["sections"][0]["blocks"][-1][0]
    era.transact("deck.pptx", "m18_frames_1.adf", [
        {"command": "insert_block", "after": anchor, "block": frame(40.0, 60.0, "Framed in minor 18")},
    ])
    s = era.state("m18_frames_1.adf")
    placed = [node for node, block in s["sections"][0]["blocks"] if block.get("block") == "frame"]
    era.transact("m18_frames_1.adf", "m18_frames.adf", [
        {"command": "place_frame", "target": placed[0], "x": 120.0, "y": 90.0, "width": 240.0, "height": 100.0},
    ])
    return {"m18_frames.adf": ["sections"]}


def node_arg(node):
    return f"{node['counter']}:{node['actor']}"


def propose_and_accept(era, source, staged, output, commands):
    """Agent notebook and PDF edits were proposal-only in their era: stage the
    batch as a proposal, then accept it as the user, as the reader would."""
    era.transact(source, staged, commands, flags=("--propose", "--rationale", "compatibility fixture"))
    proposal = json.loads(era.cli("proposals", "list", staged))["proposals"][-1]["id"]
    era.cli("proposals", "accept", staged, node_arg(proposal), "--output", output)


def era_m19_notebook(era):
    # Minor 19: notebook sections and pages and their structural edits. The
    # notebook starts from `create_notebook`; section and page ids follow the
    # era's own test support (the new section is 2, its pages 3 and 4).
    era.cli("create_notebook", "--title", "Compatibility notes", "--output", "m19_blank.adf")
    propose_and_accept(era, "m19_blank.adf", "m19_proposed.adf", "m19_notebook.adf", [
        {"command": "edit_notebook", "edit": "add_section", "title": "Field work"},
        {"command": "edit_notebook", "edit": "add_page", "section": 2, "title": "First survey"},
        {"command": "edit_notebook", "edit": "add_page", "section": 2, "title": "Second survey"},
        {"command": "insert_block", "after": None, "section": 4, "block": para("Return to the basalt outcrop.")},
        {"command": "edit_notebook", "edit": "toggle_tag", "id": 4, "tag": "Field observations"},
    ])
    return {"m19_notebook.adf": ["notebook", "sections", "cli:proposals"]}


def era_m20_pdf_annotations(era):
    # Minor 20: the embedded PDF source chunk and PDF annotation operations.
    era.input("page.pdf")
    propose_and_accept(era, "page.pdf", "m20_proposed.adf", "m20_pdf_annotations.adf", [
        {"command": "set_pdf_annotation", "annotation": {"kind": "highlight", "page": 1, "bounds": [0.1, 0.8, 0.6, 0.86]}},
        {"command": "set_pdf_annotation", "annotation": {"kind": "note", "page": 1, "anchor": [0.5, 0.5], "text": "Noted in minor 20."}},
    ])
    return {"m20_pdf_annotations.adf": ["pdf_annotations", "cli:proposals"]}


def era_m21_comments(era):
    # Minor 21: anchored comment threads, with a reply and a resolution.
    era.input("prose.md")
    s = era.state("prose.md")
    node = block_id(s, 2)
    era.cli("comments", "add", "prose.md", "--body", "Is this still true? @reviewer",
            "--node", node_arg(node), "--output", "m21_comment_1.adf")
    thread = node_arg(json.loads(era.cli("comments", "list", "m21_comment_1.adf"))["comments"][0]["id"])
    era.cli("comments", "reply", "m21_comment_1.adf", thread, "--body", "Yes, checked in minor 21.",
            "--output", "m21_comment_2.adf")
    era.cli("comments", "resolve", "m21_comment_2.adf", thread, "--output", "m21_comments.adf")
    return {"m21_comments.adf": ["blocks", "cli:comments"]}


def era_m22_list_items(era):
    # Minor 22: list items promoted to child nodes on first edit (tag 25), with
    # item edit, insert, delete and list numbering attributes.
    era.input("list.md")
    s = era.state("list.md")
    target = block_id(s, 1)
    era.transact("list.md", "m22_list_1.adf", [
        {"command": "edit_list_item", "target": target, "item": 0, "blocks": [para("First item, edited in minor 22.")]},
    ])
    era.transact("m22_list_1.adf", "m22_list_2.adf", [
        {"command": "insert_list_item", "target": target, "at": 1, "blocks": [para("Inserted in minor 22.")]},
        {"command": "delete_list_item", "target": target, "item": 3},
    ])
    era.transact("m22_list_2.adf", "m22_list_items.adf", [
        {"command": "set_block_style", "target": target, "ordered": True, "start": 1},
    ])
    return {"m22_list_items.adf": ["blocks"]}


def era_m23_table_cells(era):
    # Minor 23: table rows and cells promoted to child nodes on first edit
    # (tags 26 and 27), with cell edit, row insert/delete, table attributes,
    # promoted child ids in state and a cell-anchored comment. Built at ad90737
    # (the minor-23 era commit that added child ids to state and child comments)
    # so the golden pins both the table layout and child ids/anchors.
    era.input("table.md")
    s = era.state("table.md")
    target = block_id(s, 1)
    era.transact("table.md", "m23_table_1.adf", [
        {"command": "edit_table_cell", "target": target, "row": 1, "column": 1, "blocks": [para("Ana (minor 23)")]},
    ])
    era.transact("m23_table_1.adf", "m23_table_2.adf", [
        {"command": "insert_table_row", "target": target, "at": 2, "cells": [[para("East")], [para("Cy")]]},
        {"command": "set_table_attributes", "target": target, "caption": "Regional leads", "header_rows": 1, "column_widths": [0.4, 0.6]},
    ])
    era.transact("m23_table_2.adf", "m23_table_3.adf", [
        {"command": "delete_table_row", "target": target, "row": 3},
    ])
    s = era.state("m23_table_3.adf")
    cell_node = s["children"][0]["rows"][1]["cells"][1]
    era.cli("comments", "add", "m23_table_3.adf", "--body", "Verified cell in minor 23.",
            "--node", node_arg(cell_node), "--output", "m23_table_cells.adf")
    return {"m23_table_cells.adf": ["blocks", "children", "cli:comments"]}


# What `Editor::slides` listed for these fixtures, where no command of the era
# reported it. Recorded by running that era's own library on the fixture (a
# throwaway example calling `Editor::open(..).slides()` at the era's commit),
# not written by hand: slide ids are assigned at import, so id 1 is the second
# imported slide and id 2 the one added here.
SLIDES = {
    "m16_slides.adf": [
        {"id": 0, "title": "Quarterly Review", "notes": ""},
        {"id": 2, "title": "Added in minor 16", "notes": "Notes set in minor 16"},
        {"id": 1, "title": "Retitled in minor 16", "notes": "Mention the lambda tolerance."},
    ],
}


# Golden entries named `cli:<name>` record an old CLI command's JSON output
# for the fixture; the test runs today's CLI with the same arguments.
def cli_output(text):
    """A command's output as JSON, or as its text when it is not JSON."""
    try:
        return json.loads(text)
    except json.JSONDecodeError:
        return text


CLI_GOLDENS = {
    "markdown": ["markdown"],
    "sheet": ["sheet", "--format", "json"],
    "proposals": ["proposals", "list"],
    "comments": ["comments", "list"],
}


# Where the crate and its CLI lived at commits before the rename to
# IronDocuments (83b405a); every later commit uses irondocuments-rs and irondoc.
LAYOUT = {
    "5ab6c86": ("agenticpdf-rs", "apdf"),
}


ERAS = {
    # name: (commit, minor the fixtures must carry, writer)
    "m1_prose": ("5ab6c86", 1, era_m1_prose),
    "m2_workbook": ("83b405a", 2, era_m2_workbook),
    "m4_prose": ("758871d", 4, era_m4_prose),
    "m4_workbook": ("758871d", 4, era_m4_workbook),
    "m5_structure": ("7123d5c", 5, era_m5_structure),
    "m6_delete_undo": ("10e37f1", 6, era_m6_delete_undo),
    "m7_frozen_undo": ("c21066a", 7, era_m7_frozen_undo),
    "m8_merge": ("86a30af", 8, era_m8_merge),
    "m9_sections": ("17d8e9c", 9, era_m9_sections),
    "m10_keyed": ("e090849", 10, era_m10_keyed),
    "m11_proposal": ("b0caef3", 11, era_m11_proposal),
    "m12_undo_unit": ("79d5afd", 12, era_m12_undo_unit),
    "m13_compacted": ("578ba01", 13, era_m13_compacted),
    "m14_sheets": ("ddb5d56", 14, era_m14_sheets),
    "m15_styles": ("9f379c3", 15, era_m15_styles),
    "m16_slides": ("eece165", 16, era_m16_slides),
    "m17_sheet_layout": ("9d94ea8", 17, era_m17_sheet_layout),
    "m18_frames": ("daf8f4d", 18, era_m18_frames),
    "m19_notebook": ("7b3cd1a", 19, era_m19_notebook),
    "m20_pdf_annotations": ("7b3cd1a", 20, era_m20_pdf_annotations),
    "m21_comments": ("4f36bc5", 21, era_m21_comments),
    "m22_list_items": ("949e1cb", 22, era_m22_list_items),
    "m23_table_cells": ("ad90737", 23, era_m23_table_cells),
}


def main():
    if len(sys.argv) < 2:
        raise SystemExit(__doc__)
    work = Path(sys.argv[1])
    wanted = sys.argv[2:] or list(ERAS)
    manifest_path = HERE / "manifest.json"
    manifest = json.loads(manifest_path.read_text()) if manifest_path.exists() else {}
    for name in wanted:
        commit, minor, writer = ERAS[name]
        era = Era(work, commit)
        print(f"{name}: CLI at {commit}", flush=True)
        era.build()
        for fixture, keys in writer(era).items():
            path = era.out / fixture
            major, got = adf_minor(path)
            if (major, got) != (1, minor):
                raise SystemExit(f"{fixture}: header says {major}.{got}, expected 1.{minor}; it does not exercise its era")
            state_keys = [key for key in keys if not key.startswith("cli:")]
            state = era.state(fixture) if state_keys else {}
            golden = {key: state[key] for key in state_keys}
            cli = {}
            for key in keys:
                if key.startswith("cli:"):
                    args = CLI_GOLDENS[key[4:]]
                    golden[key] = cli_output(era.cli(*args, fixture))
                    cli[key[4:]] = args
            if "workbook" in keys:
                golden["sheet"] = json.loads(era.cli("sheet", "--format", "json", fixture))
            shutil.copy(path, HERE / fixture)
            (HERE / fixture.replace(".adf", ".golden.json")).write_text(json.dumps(golden, indent=1, sort_keys=True) + "\n")
            manifest[fixture] = {"commit": commit, "minor": minor, "era": name, "keys": keys}
            if cli:
                manifest[fixture]["cli"] = cli
            if fixture in SLIDES:
                manifest[fixture]["slides"] = SLIDES[fixture]
            # Saved per fixture, so a later era that fails leaves the ones
            # already copied registered rather than present but untested.
            manifest_path.write_text(json.dumps(manifest, indent=1, sort_keys=True) + "\n")
            print(f"  wrote {fixture} (ADF 1.{minor})")


if __name__ == "__main__":
    main()
