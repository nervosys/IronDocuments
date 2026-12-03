// SPDX-License-Identifier: AGPL-3.0-or-later
// The live window's suite.
//
//   node test/gui-suite.mjs [--exe <path>] [--shot <dir>]
//
// Runs the release executable unless --exe names another. Exit codes: 0 all
// passed, 1 failures, 2 it could not run.

import { copyFileSync, existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { launch, refuse, releaseExe, screenshot, WORKSPACE } from "./automation-client.mjs";

const args = process.argv.slice(2);
const option = (name) => (args.includes(name) ? (args[args.indexOf(name) + 1] ?? refuse(`${name} needs a value`)) : null);
const exe = option("--exe") ?? releaseExe();
const shots = option("--shot");
if (!existsSync(exe)) refuse(`no executable at ${exe}`);
if (shots) mkdirSync(shots, { recursive: true });

const results = [];
function record(name, pass, detail = "") {
  results.push(pass);
  console.log(`${pass ? "ok  " : "FAIL"} ${name}${pass || !detail ? "" : `: ${detail}`}`);
}

const scratch = mkdtempSync(join(tmpdir(), "irondoc-gui-"));
let copies = 0;
/** A fresh copy of a fixture: Save writes beside the file it opened. */
function fixture(name) {
  const directory = join(scratch, String(++copies));
  mkdirSync(directory);
  const path = join(directory, name);
  if (name.endsWith(".md")) writeFileSync(path, "# Title\n\nA paragraph.\n");
  else copyFileSync(join(WORKSPACE, "tests", "fixtures", name), path);
  return path;
}

async function suite(name, file, body) {
  let window;
  try {
    window = await launch(exe, file ? [fixture(file)] : []);
    await body(window);
    if (shots) screenshot(window.pid, join(shots, `${name}.png`));
    const code = await window.close();
    record(`${name}: the window quit cleanly`, code === 0, `exit ${code}`);
  } catch (error) {
    record(`${name}: ran`, false, error.message);
    await window?.close();
  }
}

// Controls that are not registry operations: where the window is looking, not
// what it does to a document. Each must still match something, so an entry
// cannot outlive its control.
const EXEMPT = [
  [/^SidePanel\(/, "chooses the side panel's list"],
  [/^RibbonTab\(/, "chooses a ribbon tab"],
  [/^RibbonScroll\(/, "scrolls the ribbon"],
  [/^ActivateTab\(/, "chooses a document tab"],
  [/^OpenMenu\(/, "opens a menu"],
  [/^SelectCell\(/, "selects a cell"],
  [/^SelectSheet\(/, "selects a worksheet"],
  [/^NoteSection\(/, "selects a notebook section"],
  [/^NotePage\(/, "selects a note page"],
  // Direct manipulation of the document: an agent does each with an action.
  [/^CloseTabAt\(/, "closes one tab; agents call close"],
  [/^EditInline\(/, "edits a block in place; agents call replace_block"],
  [/^EditPageText$/, "edits the page's text; agents call replace_block"],
  [/^EditCell\(/, "edits the selected cell; agents call set_cell"],
  [/^NoteTitle\(/, "renames a notebook section or page; agents call edit_notebook"],
];
const exempted = new Set();

const enabledControls = async (window) => (await window.send("controls")).controls;

/** Visit every ribbon tab, scrolled to its end, and every menu. */
async function everyControl(window) {
  const seen = new Set();
  const collect = async () => {
    const controls = await enabledControls(window);
    for (const control of controls) seen.add(control.control);
    return controls.map((control) => control.control);
  };
  const click = async (control) => {
    const reply = await window.send("click", { control });
    if (reply.error) throw new Error(reply.error);
    await window.until();
  };
  const tabs = (await collect()).filter((name) => name.startsWith("RibbonTab("));
  for (const tab of tabs) {
    await click(tab);
    for (let step = 0; step < 20; step += 1) {
      const right = (await collect()).find((name) => /^RibbonScroll\(\d/.test(name));
      const before = (await window.send("state")).ribbon_scroll;
      if (!right) break;
      await click(right);
      if ((await window.send("state")).ribbon_scroll === before) break;
    }
  }
  for (const menu of (await collect()).filter((name) => name.startsWith("OpenMenu("))) {
    await click(menu);
    await collect();
    await window.send("key", { key: "Esc" });
    await window.until();
  }
  return seen;
}

async function contract(name, window) {
  const { operations } = await window.send("ontology");
  const declared = new Set(operations.flatMap((operation) => operation.controls));
  const seen = await everyControl(window);

  const undeclared = [...seen].filter((control) => {
    if (declared.has(control)) return false;
    const exemption = EXEMPT.find(([pattern]) => pattern.test(control));
    if (exemption) exempted.add(exemption);
    return !exemption;
  });
  record(`${name}: every control is a declared operation`, undeclared.length === 0, undeclared.join(", "));

  const { workspace } = await window.send("state");
  const missing = operations
    .filter((operation) => operation.workspace === workspace)
    .filter((operation) => !operation.controls.some((control) => seen.has(control)))
    .map((operation) => operation.operation);
  record(`${name}: every ${workspace} ribbon operation has a control`, missing.length === 0, missing.join(", "));
}

for (const [name, file] of [
  ["document", "report.docx"],
  ["markdown", "notes.md"],
  ["spreadsheet", "book.xlsx"],
  ["slides", "deck.pptx"],
]) {
  await suite(`contract-${name}`, file, (window) => contract(name, window));
}
await suite("contract-notes", null, async (window) => {
  await window.send("click", { control: 'OpenMenu("Insert")' });
  await window.until();
  await window.send("click", { control: 'Run("new_notebook")' });
  await window.until({ expect: { workspace: "Notes" } });
  await contract("notes", window);
});
const stale = EXEMPT.filter((exemption) => !exempted.has(exemption)).map(([pattern]) => String(pattern));
record("every exemption still matches a control", stale.length === 0, stale.join(", "));

await suite("slide-show-and-edits", "deck.pptx", async (window) => {
  await window.send("key", { key: "F5" });
  await window.until({ expect: { presenting: true } });
  record("F5 starts the slide show and the window still answers", true);
  await window.send("key", { key: "Esc" });
  await window.until({ expect: { presenting: false } });

  const greyed = (await enabledControls(window)).find((control) => !control.enabled);
  const clicked = await window.send("click", { control: greyed?.control });
  record("a greyed button says why", /not available yet/.test(clicked.status ?? ""), JSON.stringify(clicked));

  await window.send("click", { control: 'Run("slide_new")' });
  await window.until({ expect: { pages: 3 }, status: "Added slide" });
  await window.send("click", { control: 'Run("undo")' });
  await window.until({ expect: { pages: 2 } });
  await window.send("click", { control: 'Run("redo")' });
  await window.until({ expect: { pages: 3 } });
  record("new slide, undo and redo change the slide count", true);

  // The deck was imported, so Save asks where; unanswered, it is cancelled.
  await window.send("click", { control: 'Run("save")' });
  await window.until({ status: "Save cancelled" });
  await window.send("dialog", { path: join(scratch, "saved.adf") });
  await window.send("click", { control: 'Run("save")' });
  const saved = await window.until({ status: "Saved " });
  record("save asks where, then reports where it wrote", saved.tabs[0].dirty === false, saved.status);

  const { text } = await window.send("text");
  record("the drawn text can be read back", text.some((item) => item.text === "Slides"), `${text.length} strings`);
});

await suite("spreadsheet-edits", "book.xlsx", async (window) => {
  // Type a number, Tab, a formula that doubles it, Enter.
  const start = (await window.send("state")).cell;
  const cell = (row, column) => JSON.stringify([start[0] + row, start[1] + column]);
  const column = String.fromCharCode(65 + start[1]);
  for (const [text, key] of [["21", "Tab"], [`=${column}${start[0] + 1}*2`, "Enter"]]) {
    await window.send("type", { text });
    await window.send("key", { key });
    await window.until({ expect: { editing: false } });
  }
  const moved = (await window.send("state")).cell;
  record("Tab then Enter apply and move", JSON.stringify(moved) === cell(1, 1), JSON.stringify(moved));
  const drawn = async () => (await window.send("text")).text.map((item) => item.text);
  record("the formula's result is drawn", (await drawn()).includes("42"));

  const grid = (await enabledControls(window)).find((control) => control.control.startsWith("SelectCell("));
  const [x, y] = grid.rect;
  await window.send("scroll", { x: x + 5, y: y + 5, dy: -1 });
  await window.until({ expect: { first_visible: [3, 0], cell: [start[0] + 1, start[1] + 1] } });
  record("the wheel scrolls the grid and keeps the selection", true);

  const out = join(scratch, "out.xlsx");
  await window.send("dialog", { path: out });
  await window.send("click", { control: 'OpenMenu("File")' });
  const exported = await window.send("click", { control: 'Run("export_xlsx")' });
  await window.until({ status: "Exported" });
  record("the workbook exports as XLSX", existsSync(out), JSON.stringify(exported));
  if (shots) copyFileSync(out, join(shots, "exported.xlsx"));
});

await suite("sheet-layout", "book.xlsx", async (window) => {
  const send = async (op, fields) => {
    const reply = await window.send(op, fields);
    if (reply.error) throw new Error(`${op} ${JSON.stringify(fields)}: ${reply.error}`);
    return reply;
  };
  // A button may be past the ribbon's right edge: scroll until it is drawn.
  const press = async (id) => {
    const control = `Run("${id}")`;
    for (let step = 0; step < 24; step += 1) {
      const controls = await enabledControls(window);
      if (controls.some((item) => item.control === control)) break;
      // Rightwards first, then back to the left.
      const way = step < 12 ? /^RibbonScroll\(\d/ : /^RibbonScroll\(-/;
      const scroll = controls.find((item) => way.test(item.control));
      if (scroll) {
        await send("click", { control: scroll.control });
        await window.until();
      }
    }
    await send("click", { control });
    await window.until();
  };
  const ask = async (id, text) => {
    await press(id);
    await send("type", { text });
    await send("key", { key: "Enter" });
    await window.until({ expect: { editing: false } });
  };
  const cellRect = async () => {
    const { cell } = await window.send("state");
    const controls = await enabledControls(window);
    return controls.find((item) => item.control === `SelectCell(${cell[0]}, ${cell[1]})`).rect;
  };
  const before = await cellRect();
  await ask("cell_row_height", "45");
  await ask("cell_col_width", "20");
  const after = await cellRect();
  record("the row and column draw at their new sizes", after[2] > before[2] * 2 && after[3] > before[3] * 2,
    `${JSON.stringify(before)} then ${JSON.stringify(after)}`);

  const sheet = async () => (await window.send("state")).worksheet;
  const tabs = async () =>
    (await enabledControls(window)).filter((item) => item.control.startsWith("SelectSheet(")).length;
  await press("cell_add_sheet");
  await press("cell_sheet_right");
  const right = await sheet();
  await press("cell_sheet_left");
  const left = await sheet();
  record("a sheet moves right and left and stays on screen", right === 1 && left === 0, `${right}, ${left}`);

  const both = await tabs();
  await press("cell_hide_sheet");
  const one = await tabs();
  await press("cell_unhide_sheet");
  await send("key", { key: "Enter" });
  await window.until({ expect: { editing: false } });
  const again = await tabs();
  record("a sheet hides and unhides", one === both - 1 && again === both, `${both}, ${one}, ${again}`);

  const out = join(scratch, "layout.xlsx");
  await send("dialog", { path: out });
  await send("click", { control: 'OpenMenu("File")' });
  await send("click", { control: 'Run("export_xlsx")' });
  await window.until({ status: "Exported" });
  record("the resized workbook exports", existsSync(out));
  if (shots) copyFileSync(out, join(shots, "layout.xlsx"));
});

await suite("slide-frames", "deck.pptx", async (window) => {
  const send = async (op, fields) => {
    const reply = await window.send(op, fields);
    if (reply.error) throw new Error(`${op} ${JSON.stringify(fields)}: ${reply.error}`);
    return reply;
  };
  const press = async (control) => {
    await send("click", { control });
    await window.until();
  };
  const box = async () => {
    const reply = await send("action", { action: "get_slides", params: {} });
    return (reply.result ?? reply).slides[0].frames;
  };
  await window.until();
  await press('RibbonTab(1)');
  await press('Run("slide_text_box")');
  const [added] = await box();
  record("Text box adds one frame, read back with its geometry", added?.width > 0, JSON.stringify(added));
  await send("drag", { control: "PickFrame(0)", dx: 60, dy: 30 });
  await window.until();
  const [moved] = await box();
  record("dragging the frame moves it and keeps its size",
    moved.x > added.x && moved.y > added.y && moved.width === added.width, JSON.stringify(moved));
  await send("drag", { control: "SizeFrame(0)", dx: 40, dy: 0 });
  await window.until();
  const [sized] = await box();
  record("dragging its corner resizes it", sized.width > moved.width && sized.x === moved.x, JSON.stringify(sized));
  await send("key", { key: "Left" });
  await window.until();
  record("an arrow nudges it", (await box())[0].x === sized.x - 8);
  await press('Run("undo")');
  record("one undo takes back one step", (await box())[0].x === sized.x);

  if (shots) screenshot(window.pid, join(shots, "slide-frames-picked.png"));
  const out = join(scratch, "frames.pptx");
  await send("dialog", { path: out });
  await send("click", { control: 'OpenMenu("File")' });
  await send("click", { control: 'Run("export_pptx")' });
  await window.until({ status: "Exported" });
  record("the deck exports to PowerPoint", existsSync(out));
  if (shots) copyFileSync(out, join(shots, "frames.pptx"));
});

await suite("notes-workspace", null, async (window) => {
  const send = async (op, fields) => {
    const reply = await window.send(op, fields);
    if (reply.error) throw new Error(`${op} ${JSON.stringify(fields)}: ${reply.error}`);
    return reply;
  };
  const press = async (id) => {
    const control = `Run("${id}")`;
    for (let step = 0; step < 24; step += 1) {
      const controls = await enabledControls(window);
      if (controls.some((item) => item.control === control)) break;
      const way = step < 12 ? /^RibbonScroll\(\d/ : /^RibbonScroll\(-/;
      const scroll = controls.find((item) => way.test(item.control));
      if (scroll) {
        await send("click", { control: scroll.control });
        await window.until();
      }
    }
    await send("click", { control });
    await window.until();
  };
  await send("click", { control: 'OpenMenu("Insert")' });
  await window.until();
  await send("click", { control: 'Run("new_notebook")' });
  await window.until({ expect: { workspace: "Notes" } });

  await press("notes_new_section");
  await press("notes_new_page");
  await send("key", { key: "n", modifiers: ["ctrl", "alt"] });
  await window.until();

  const hierarchy = (await send("action", { action: "get_notebook", params: {} })).result.notebook;
  record(
    "notes creates two sections and three pages",
    hierarchy.sections.length === 2 && hierarchy.sections.reduce((n, s) => n + s.pages.length, 0) === 3,
    JSON.stringify(hierarchy),
  );

  // Add a paragraph inline on the third page and a task + tag.
  const pageId = hierarchy.sections[1].pages[1].id;
  await send("click", { control: `EditInline(InlineTarget { section: ${pageId}, block: None })` });
  await window.until();
  await send("type", { text: "Basalt ridge sample collected." });
  await send("key", { key: "Enter" });
  await window.until();

  await press("notes_tag");
  await send("type", { text: "Pack core boxes" });
  await send("key", { key: "Enter" });
  await window.until({ expect: { editing: false } });
  await press("notes_tag_important");

  const taskControl = (await enabledControls(window)).find((item) => item.control.startsWith("NoteTask("));
  record("notes draws a clickable task toggle", Boolean(taskControl), JSON.stringify(taskControl));
  if (taskControl) {
    await send("click", { control: taskControl.control });
    await window.until({ status: "Task complete." });
  }

  // Navigate back to section 0 page 1, then verify search finds the closed page.
  await send("click", { control: "NoteSection(0)" });
  await window.until();
  const hits = (await send("action", { action: "search_notebook", params: { query: "Basalt" } })).result.hits;
  record("search_notebook finds a hit on a closed page", hits.length === 1 && hits[0].page === pageId, JSON.stringify(hits));

  // Switch back to the populated section for the screenshot.
  await send("click", { control: "NoteSection(2)" });
  await window.until();
  await send("click", { control: `NotePage(${pageId})` });
  await window.until();

  const savedPath = join(scratch, "notes.adf");
  await send("dialog", { path: savedPath });
  await send("click", { control: 'Run("save")' });
  const saved = await window.until({ status: "Saved " });
  record("notebook saves cleanly as ADF", existsSync(savedPath) && saved.tabs[0].dirty === false, saved.status);
});

rmSync(scratch, { recursive: true, force: true });
const passed = results.filter(Boolean).length;
console.log(`${passed}/${results.length} passed`);
process.exit(passed === results.length ? 0 : 1);
