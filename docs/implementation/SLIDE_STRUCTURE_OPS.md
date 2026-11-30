# Slide structure operations (G6)

Status: built. The design was decided by the owner (new section ops in the op
log). Order-of-work steps 1 to 5 are in place, with `duplicate_slide` added as a
command that applies as `add_slide` plus `insert_block`, so it adds no operation
kind. Not done: a check of an exported PPTX or DOCX file (only the text exports
are tested), and a live-window check of the Slides tab, the notes pane and the
slide show. The sections below are the design as written beforehand.

## Problem

A deck is a list of `Section`s of kind `Slide`. The op log addresses a section
only by its index, as the parent of its blocks (`section_parent(n)`), and it
holds nothing about the section itself. A slide's title, notes, page size and
kind come from the import snapshot. So today a slide cannot be added, deleted or
moved, its title and notes cannot be edited, and none of it can be undone or
proposed.

## Precedent to copy

Worksheets had the same gap and were closed by `Change::SheetStructure`
(ADF 1.14, tag 17, deflated JSON, refused by tag by a 1.13 reader) with a
`SheetEdit` command, a `SheetRestore` for undo, and a `Command` variant. Slides
follow it one for one.

## Design

1. **Stable slide identity.** The index at import stays the slide's identity
   (`section_parent(n)`), so every existing block parent stays valid. A new
   slide takes the next unused number. A slide's position is separate from its
   identity.
2. **`Change::SlideStructure { edit: SlideEdit, restore: SlideRestore }`**, ADF
   minor 16, tag 21, deflated JSON.
   - `SlideEdit::Add { id, at, title, layout }` where `at` is a position.
   - `SlideEdit::Remove { id }` keeps the slide's blocks in the log, tombstoned
     by the section, so undo restores them.
   - `SlideEdit::Move { id, to }`.
   - `SlideEdit::SetTitle { id, title }` and `SetNotes { id, notes }`.
   - `SlideRestore` carries what a remove destroyed (title, notes, position).
3. **Order and metadata are derived from the log.** A new `OpLog::slides()`
   returns the ordered slide list with each slide's title and notes, starting
   from the import snapshot and applying `SlideStructure` ops in log order.
   `sections_with_ids` keeps returning blocks per identity.
4. **`Session::materialized`** reorders `semantic.sections` by `slides()` and
   applies titles and notes, so display, export and search all see the edit.
5. **Commands.** `Command::AddSlide`, `RemoveSlide`, `MoveSlide`, `SetSlideTitle`,
   `SetSlideNotes`, each undoable as one transaction. They are valid only for a
   document whose sections are slides, and refused otherwise with a reason.
6. **Agent path.** All five are reachable through `execute_transaction` and
   `propose_transaction`, so an agent proposes and a person accepts. `get_slides`
   (done) reads the result back, and gains the stable `id`.

## Refusals and compatibility

- A 1.15 reader meets tag 21 and refuses the file by name, as for tag 17.
- A log with no slide ops keeps its bytes and its minor.
- Removing the last slide is refused. Moving to the current position is a no-op,
  not an operation.
- A slide that the log does not address (blocks only in the snapshot) can still
  be moved, removed and retitled, because those ops name the identity, not the
  blocks. Editing its blocks keeps the existing read-only rule.

## Gates

- **[H]** ADF round trip of a log with each op, and a 1.15 reader refusing tag 21.
- **[H]** each op is one undo step; undo of a remove restores blocks, title,
  notes and position; redo repeats it.
- **[H]** a move proposed by an agent applies nothing until accepted, and
  `get_slides` reads the new order after accept.
- **[H]** PPTX import, reorder, export to ODS-like check is not available, so the
  export gate is the reader's own `export` of the deck text in the new order.
- **[A]** every op declared in the ontology, reachable on CLI, MCP and reader,
  with a cross-surface test on slide order and notes.
- **[S]** the navigator with five slides, and after a reorder.

## Order of work

1. Engine: `SlideEdit`, `Change::SlideStructure`, ADF tag 21 and minor 16,
   `OpLog::slides()`, refusal test. No reader change.
2. Engine: the `Command` variants, undo, preview and proposal support.
3. Reader: `materialized`, `get_slides` with ids, actions through
   `execute_transaction`.
4. GUI: navigator buttons (add, duplicate, delete, move up, move down) over the
   existing ribbon ids, which are currently planned.
5. Notes separation from the slide page, then Present mode.

Steps 1 and 2 are one engine change and should land together with their tests.
