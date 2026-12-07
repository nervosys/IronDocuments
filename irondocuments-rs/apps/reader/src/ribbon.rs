// SPDX-License-Identifier: AGPL-3.0-or-later
//! The ribbon: Office-style tabs of grouped buttons, one set per workspace.
//!
//! Every button is a row in [`RIBBON`] with one of three bindings. An
//! [`Binding::Action`] runs an agent action through the same dispatcher an agent
//! uses. A [`Binding::GuiOnly`] changes only window state and says why. A
//! [`Binding::Planned`] is drawn disabled, says what engine capability it waits
//! for, and runs nothing. The owner asked for the standard buttons to all be
//! visible, so a planned button is shown rather than hidden.
//!
//! The layout is a pure function of the band rectangle and the scroll offset, so
//! the window's drawing and its hit-testing take their rectangles from the same
//! place, and the geometry tests check the same numbers the window draws.

use crate::chrome::Workspace;
use crate::ontology::{Binding, CHROME_COMMANDS, ChromeCommand, VIEW_STATE};
use dewey::prelude::{Color, Painter, Position, Rect, Style};

/// Width of one ribbon button's hit box.
pub const BUTTON_WIDTH: f32 = 64.0;
/// Height of one ribbon button's hit box.
pub const BUTTON_HEIGHT: f32 = 44.0;
/// Space between a group's edge and its first and last button.
const GROUP_PADDING: f32 = 8.0;
/// Space between one group and the next.
const GROUP_GAP: f32 = 6.0;
/// Width of each scroll arrow, drawn only when the groups overflow.
pub const ARROW_WIDTH: f32 = 18.0;
/// How far one arrow click scrolls the group band.
pub const SCROLL_STEP: f32 = 360.0;
/// Side of one Quick Access Toolbar button, and the distance to the next.
pub const QAT_SIZE: f32 = 24.0;
pub const QAT_STEP: f32 = 26.0;

/// One ribbon button.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RibbonButton {
    /// Unique within its workspace. Shared controls reuse a registry id.
    pub id: &'static str,
    pub label: &'static str,
    /// The key that triggers it, or empty. Planned controls show the Office
    /// standard even though the key does nothing yet.
    pub shortcut: &'static str,
    pub glyph: Glyph,
    pub binding: Binding,
}

/// A named group of buttons on one tab of one workspace.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RibbonGroup {
    pub workspace: Workspace,
    pub tab: &'static str,
    pub name: &'static str,
    pub buttons: &'static [RibbonButton],
}

const fn b(
    id: &'static str,
    label: &'static str,
    shortcut: &'static str,
    glyph: Glyph,
    binding: Binding,
) -> RibbonButton {
    RibbonButton {
        id,
        label,
        shortcut,
        glyph,
        binding,
    }
}

const fn act(action: &'static str) -> Binding {
    Binding::Action(action)
}

const fn plan(action: &'static str, reason: &'static str) -> Binding {
    Binding::Planned { action, reason }
}

const fn gui(reason: &'static str) -> Binding {
    Binding::GuiOnly(reason)
}

// Why each planned control waits. Each names the engine gap or the stage that
// closes it, so the tooltip says what is missing rather than just "later".
const CLIPBOARD: &str = "needs a clipboard model (GUI_RIBBON gap 2)";
const CLIPBOARD_RANGE: &str = "needs range copy and paste (gap 2, R2)";
const RUN: &str = "needs run-range formatting (gap 1, R1)";
const BREAK: &str =
    "needs section and column breaks in the model; page breaks use insert_block (R1)";
const BLOCK: &str = "needs paragraph formatting in the model (R1)";
const PICKER: &str = "needs a value picker; R0 has no pickers";
const NUMBER_PICKER: &str = "needs a number-format picker (R2)";
const P1: &str = "a P1 control, due after R0 (GUI_RIBBON 2.3)";
const GRID: &str = "needs a cell range selection; R2 adds the grid";
const AUTOFIT: &str = "needs the text of a column measured (R2)";
const SORT: &str = "needs sort and filter commands (gap 7, R2)";
const FREEZE: &str = "freeze panes are not imported or modelled (gap 7, R2)";
const REPLACE: &str = "needs a cell-range replace; find_replace covers document prose only (R2)";
const TABLE: &str = "needs a table-cell command (R1)";
const PICTURE: &str = "needs an image insert path (R1)";
const LINK: &str = "needs inline links in prose (gap 13, R4)";
const HEADER: &str = "needs header and footer fields (gap 8, R4)";
const TEXT: &str = "needs a text insert command (R1)";
const SHAPE: &str = "needs a positioned shape model (gap 9, R7)";
const COMMENT: &str = "needs a comment model (gap 5, R3)";
const FOOTNOTE: &str = "the DOCX writer refuses footnotes (R4)";
const LAYOUT: &str = "needs page setup fields (gap 8, R5)";
const SPELL: &str = "needs a spellcheck engine (Q3, R3)";
const WORD_COUNT: &str = "needs a word-count action (R3)";
const TRACK: &str = "needs a tracked-change model; R3 maps it to the proposal queue (Q7)";
const PROPOSAL_NAV: &str = "needs a proposal selection in the inspector (R3)";
const CHART: &str = "needs a chart model (gap 4, R8)";
const PIVOT: &str = "needs a pivot model (P2)";
const FUNCTION: &str = "needs a function browser over the formula parser (R2)";
const NAME: &str = "defined names are read-only in the model (R2)";
const AUDIT: &str = "needs dependency tracing (P2)";
const VALIDATION: &str = "needs a data-validation model (P2)";
const OUTLINE: &str = "needs row grouping (P2)";
const PROTECT: &str = "needs sheet protection (P2)";
const NAMED_STYLE: &str = "needs named cell styles (gap 14, P2)";
const TABLE_OBJECT: &str = "needs a table object (P2)";
const PRESENT: &str = "needs a presenter view with notes and timings (R6)";
const SHOW: &str = "the show is a view of the window; it changes no document state";
const SECTION: &str = "needs section commands (gap 3, R6)";
const THEME: &str = "needs a theme and master model (R7)";
const TRANSITION: &str = "needs a transition and animation model (gap 10, R7)";
const NOTEBOOK: &str = "this Notes command is planned";
const INK: &str = "needs an ink model (R9)";
const SLIDE_SORTER: &str = "the slide sorter view is not built (R6)";
const GRID_VIEW: &str = "the grid view is not built (R2)";
const FORMULA_VIEW: &str = "the formula display toggle is not built (R2)";
const PRINT: &str = "needs a PDF writer (gap 12, R5)";
const DICTATE: &str = "needs a speech-to-text input path (R3)";
const DIFF: &str = "needs a document comparison action (R3)";
const ACCESS: &str = "needs an accessibility checker (R3)";
const CONDITIONAL: &str = "needs a conditional-format model (P2)";
const SELECTION: &str = "needs a document selection; the outline selects one block (R1)";

const DOC: Workspace = Workspace::Documents;
const SHEET: Workspace = Workspace::Spreadsheets;
const SLIDES: Workspace = Workspace::Slides;
const NOTEBOOK_WS: Workspace = Workspace::Notes;

use self::Glyph as G;

/// The ribbon, in tab order. Groups of one tab appear in the order they are drawn.
pub const RIBBON: &[RibbonGroup] = &[
    // Documents: Home
    RibbonGroup {
        workspace: DOC,
        tab: "Home",
        name: "Clipboard",
        buttons: &[
            b(
                "doc_paste",
                "Paste",
                "Ctrl+V",
                G::Generic,
                plan("clipboard_paste", CLIPBOARD),
            ),
            b(
                "doc_cut",
                "Cut",
                "Ctrl+X",
                G::Generic,
                plan("clipboard_cut", CLIPBOARD),
            ),
            b(
                "doc_copy",
                "Copy",
                "Ctrl+C",
                G::Generic,
                plan("clipboard_copy", CLIPBOARD),
            ),
            b(
                "doc_format_painter",
                "Format painter",
                "",
                G::Generic,
                plan("format_painter", CLIPBOARD),
            ),
        ],
    },
    RibbonGroup {
        workspace: DOC,
        tab: "Home",
        name: "Font",
        buttons: &[
            b(
                "doc_font",
                "Font",
                "Ctrl+Shift+F",
                G::Text("Aa"),
                plan("format_text", RUN),
            ),
            b(
                "doc_size",
                "Font size",
                "Ctrl+Shift+P",
                G::Text("12"),
                plan("format_text", RUN),
            ),
            b(
                "doc_bold",
                "Bold",
                "Ctrl+B",
                G::Text("B"),
                plan("format_text", RUN),
            ),
            b(
                "doc_italic",
                "Italic",
                "Ctrl+I",
                G::Text("I"),
                plan("format_text", RUN),
            ),
            b(
                "doc_underline",
                "Underline",
                "Ctrl+U",
                G::Text("U"),
                plan("format_text", RUN),
            ),
            b(
                "doc_strike",
                "Strikethrough",
                "",
                G::Text("S"),
                plan("format_text", RUN),
            ),
            b(
                "doc_font_colour",
                "Font colour",
                "",
                G::Text("A"),
                plan("format_text", RUN),
            ),
            b(
                "doc_highlight",
                "Highlight",
                "",
                G::Fill,
                plan("format_text", RUN),
            ),
            b(
                "doc_clear_format",
                "Clear formatting",
                "Ctrl+Space",
                G::Generic,
                plan("clear_format", RUN),
            ),
            b(
                "doc_grow_font",
                "Grow font",
                "Ctrl+Shift+>",
                G::Text("A\u{25B2}"),
                plan("format_text", RUN),
            ),
            b(
                "doc_shrink_font",
                "Shrink font",
                "Ctrl+Shift+<",
                G::Text("A\u{25BC}"),
                plan("format_text", RUN),
            ),
            b(
                "doc_subscript",
                "Subscript",
                "Ctrl+=",
                G::Text("x\u{2082}"),
                plan("set_script", RUN),
            ),
            b(
                "doc_superscript",
                "Superscript",
                "Ctrl+Shift+=",
                G::Text("x\u{00B2}"),
                plan("set_script", RUN),
            ),
            b(
                "doc_change_case",
                "Change case",
                "",
                G::Text("Aa"),
                plan("change_case", RUN),
            ),
        ],
    },
    RibbonGroup {
        workspace: DOC,
        tab: "Home",
        name: "Paragraph",
        buttons: &[
            b(
                "doc_bullets",
                "Bullets",
                "",
                G::List,
                plan("format_list", BLOCK),
            ),
            b(
                "doc_numbering",
                "Numbering",
                "",
                G::Text("1."),
                plan("format_list", BLOCK),
            ),
            b(
                "doc_align_left",
                "Align left",
                "Ctrl+L",
                G::AlignLeft,
                plan("format_paragraph", BLOCK),
            ),
            b(
                "doc_align_centre",
                "Center",
                "Ctrl+E",
                G::AlignCentre,
                plan("format_paragraph", BLOCK),
            ),
            b(
                "doc_align_right",
                "Align right",
                "Ctrl+R",
                G::AlignRight,
                plan("format_paragraph", BLOCK),
            ),
            b(
                "doc_justify",
                "Justify",
                "Ctrl+J",
                G::AlignJustify,
                plan("format_paragraph", BLOCK),
            ),
            b(
                "doc_outdent",
                "Decrease indent",
                "Ctrl+Shift+M",
                G::Generic,
                plan("format_paragraph", BLOCK),
            ),
            b(
                "doc_indent",
                "Increase indent",
                "Ctrl+M",
                G::Generic,
                plan("format_paragraph", BLOCK),
            ),
            b(
                "doc_multilevel",
                "Multilevel list",
                "",
                G::List,
                plan("format_list", BLOCK),
            ),
            b(
                "doc_sort_paragraphs",
                "Sort",
                "",
                G::Sort,
                plan("sort_paragraphs", BLOCK),
            ),
            b(
                "doc_show_marks",
                "Show marks",
                "Ctrl+Shift+8",
                G::Text("\u{00B6}"),
                gui("formatting-mark display; no document state"),
            ),
            b(
                "doc_shading",
                "Shading",
                "",
                G::Fill,
                plan("set_shading", BLOCK),
            ),
            b(
                "doc_borders",
                "Borders",
                "",
                G::Borders,
                plan("set_border_style", BLOCK),
            ),
        ],
    },
    RibbonGroup {
        workspace: DOC,
        tab: "Home",
        name: "Styles",
        buttons: &[
            b(
                "doc_style_normal",
                "Normal",
                "Ctrl+Shift+N",
                G::Text("N"),
                act("replace_block"),
            ),
            b(
                "doc_style_heading_1",
                "Heading 1",
                "Ctrl+Alt+1",
                G::Text("H1"),
                act("replace_block"),
            ),
            b(
                "doc_style_heading_2",
                "Heading 2",
                "Ctrl+Alt+2",
                G::Text("H2"),
                act("replace_block"),
            ),
            b(
                "doc_style_heading_3",
                "Heading 3",
                "Ctrl+Alt+3",
                G::Text("H3"),
                act("replace_block"),
            ),
            b(
                "doc_style_quote",
                "Quote",
                "",
                G::Text("\u{201C}"),
                plan("set_block_style", BLOCK),
            ),
            b(
                "doc_style_code",
                "Code",
                "",
                G::Text("</>"),
                plan("set_block_style", BLOCK),
            ),
            b(
                "doc_named_styles",
                "Styles gallery",
                "",
                G::Generic,
                plan("set_block_style", BLOCK),
            ),
        ],
    },
    RibbonGroup {
        workspace: DOC,
        tab: "Home",
        name: "Editing",
        buttons: &[
            b("find", "Find", "Ctrl+F", G::Find, act("search")),
            b(
                "doc_replace",
                "Replace",
                "Ctrl+H",
                G::Find,
                act("find_replace"),
            ),
            b(
                "doc_select_all",
                "Select all",
                "Ctrl+A",
                G::Generic,
                plan("select_all", SELECTION),
            ),
            b("delete_block", "Delete", "", G::Cross, act("delete_block")),
            b(
                "doc_dictate",
                "Dictate",
                "",
                G::Generic,
                plan("dictate", DICTATE),
            ),
        ],
    },
    // Documents: Insert
    RibbonGroup {
        workspace: DOC,
        tab: "Insert",
        name: "Text",
        buttons: &[
            b(
                "doc_insert_paragraph",
                "Paragraph",
                "",
                G::Text("\u{00B6}"),
                act("insert_block"),
            ),
            b(
                "doc_insert_heading_1",
                "Heading 1",
                "",
                G::Text("H1"),
                act("insert_block"),
            ),
            b(
                "doc_insert_heading_2",
                "Heading 2",
                "",
                G::Text("H2"),
                act("insert_block"),
            ),
            b(
                "doc_insert_heading_3",
                "Heading 3",
                "",
                G::Text("H3"),
                act("insert_block"),
            ),
            b(
                "doc_insert_list",
                "List",
                "",
                G::Text("\u{2022}"),
                act("insert_block"),
            ),
        ],
    },
    RibbonGroup {
        workspace: DOC,
        tab: "Insert",
        name: "Pages",
        buttons: &[
            b(
                "doc_page_break",
                "Page break",
                "Ctrl+Enter",
                G::Break,
                act("insert_block"),
            ),
            b("doc_divider", "Divider", "", G::Break, act("insert_block")),
            b(
                "doc_insert_quote",
                "Quote block",
                "",
                G::Text("\u{201C}"),
                act("insert_block"),
            ),
            b(
                "doc_insert_code",
                "Code block",
                "",
                G::Text("</>"),
                act("insert_block"),
            ),
        ],
    },
    RibbonGroup {
        workspace: DOC,
        tab: "Insert",
        name: "Tables and figures",
        buttons: &[
            b(
                "doc_table",
                "Table",
                "",
                G::Grid,
                plan("insert_table", TABLE),
            ),
            b(
                "doc_picture",
                "Picture",
                "",
                G::Picture,
                plan("insert_picture", PICTURE),
            ),
            b(
                "doc_add_row_column",
                "Add row or column",
                "",
                G::Grid,
                plan("insert_table_row", TABLE),
            ),
            b(
                "doc_shapes",
                "Shapes",
                "",
                G::Generic,
                plan("insert_shape", SHAPE),
            ),
            b(
                "doc_icons",
                "Icons and 3D models",
                "",
                G::Picture,
                plan("insert_picture", PICTURE),
            ),
            b(
                "doc_chart",
                "Chart",
                "",
                G::Chart,
                plan("insert_chart", CHART),
            ),
            b(
                "doc_smartart",
                "SmartArt",
                "",
                G::Generic,
                plan("insert_smartart", SHAPE),
            ),
        ],
    },
    RibbonGroup {
        workspace: DOC,
        tab: "Insert",
        name: "Links",
        buttons: &[
            b("doc_link", "Link", "", G::Link, plan("insert_link", LINK)),
            b(
                "doc_bookmark",
                "Bookmark",
                "",
                G::Link,
                plan("insert_bookmark", LINK),
            ),
            b(
                "doc_cross_reference",
                "Cross-reference",
                "",
                G::Link,
                plan("insert_cross_reference", LINK),
            ),
        ],
    },
    RibbonGroup {
        workspace: DOC,
        tab: "Insert",
        name: "Header and footer",
        buttons: &[
            b(
                "doc_header",
                "Header",
                "",
                G::Header,
                plan("set_header_footer", HEADER),
            ),
            b(
                "doc_footer",
                "Footer",
                "",
                G::Footer,
                plan("set_header_footer", HEADER),
            ),
            b(
                "doc_page_number",
                "Page number",
                "",
                G::Generic,
                plan("insert_field", HEADER),
            ),
        ],
    },
    RibbonGroup {
        workspace: DOC,
        tab: "Insert",
        name: "Text",
        buttons: &[
            b(
                "doc_text_box",
                "Text box",
                "",
                G::Generic,
                plan("insert_text_box", SHAPE),
            ),
            b(
                "doc_date_time",
                "Date and time",
                "",
                G::Generic,
                plan("insert_text", TEXT),
            ),
            b(
                "doc_symbol",
                "Symbol",
                "",
                G::Text("\u{03A9}"),
                plan("insert_text", TEXT),
            ),
            b(
                "doc_equation",
                "Equation",
                "",
                G::Text("\u{03C0}"),
                plan("insert_equation", TEXT),
            ),
        ],
    },
    RibbonGroup {
        workspace: DOC,
        tab: "Insert",
        name: "Comments and notes",
        buttons: &[
            b(
                "doc_comment",
                "Comment",
                "Ctrl+Alt+M",
                G::Comment,
                plan("add_comment", COMMENT),
            ),
            b(
                "doc_footnote",
                "Footnote",
                "Ctrl+Alt+F",
                G::Text("1"),
                plan("insert_footnote", FOOTNOTE),
            ),
            b(
                "doc_endnote",
                "Endnote",
                "Ctrl+Alt+D",
                G::Text("i"),
                plan("insert_footnote", FOOTNOTE),
            ),
        ],
    },
    // Documents: Layout
    RibbonGroup {
        workspace: DOC,
        tab: "Layout",
        name: "Page setup",
        buttons: &[
            b(
                "doc_margins",
                "Margins",
                "",
                G::Generic,
                plan("set_page_setup", LAYOUT),
            ),
            b(
                "doc_orientation",
                "Orientation",
                "",
                G::Generic,
                plan("set_page_setup", LAYOUT),
            ),
            b(
                "doc_page_size",
                "Size",
                "",
                G::Generic,
                plan("set_page_setup", LAYOUT),
            ),
            b(
                "doc_columns",
                "Columns",
                "",
                G::Generic,
                plan("set_page_setup", LAYOUT),
            ),
            b(
                "doc_line_numbers",
                "Line numbers",
                "",
                G::List,
                plan("set_page_setup", LAYOUT),
            ),
            b(
                "doc_watermark",
                "Watermark",
                "",
                G::Generic,
                plan("set_page_setup", LAYOUT),
            ),
            b(
                "doc_page_colour",
                "Page colour",
                "",
                G::Fill,
                plan("set_page_setup", LAYOUT),
            ),
            b(
                "doc_page_borders",
                "Page borders",
                "",
                G::Borders,
                plan("set_page_setup", LAYOUT),
            ),
        ],
    },
    RibbonGroup {
        workspace: DOC,
        tab: "Layout",
        name: "Paragraph",
        buttons: &[
            b(
                "doc_layout_indent",
                "Indent",
                "",
                G::Generic,
                plan("format_paragraph", BLOCK),
            ),
            b(
                "doc_spacing",
                "Spacing",
                "",
                G::Generic,
                plan("set_line_spacing", BLOCK),
            ),
        ],
    },
    RibbonGroup {
        workspace: DOC,
        tab: "Layout",
        name: "Breaks",
        buttons: &[b(
            "doc_breaks",
            "Breaks",
            "",
            G::Break,
            plan("insert_break", BREAK),
        )],
    },
    RibbonGroup {
        workspace: DOC,
        tab: "Layout",
        name: "Export",
        buttons: &[b(
            "doc_print",
            "Print",
            "Ctrl+P",
            G::Print,
            plan("print", PRINT),
        )],
    },
    // Documents: Review
    RibbonGroup {
        workspace: DOC,
        tab: "Review",
        name: "Proofing",
        buttons: &[
            b(
                "doc_spelling",
                "Spelling and grammar",
                "F7",
                G::Check,
                plan("spell_check", SPELL),
            ),
            b(
                "doc_thesaurus",
                "Thesaurus",
                "Shift+F7",
                G::Text("Th"),
                plan("thesaurus", SPELL),
            ),
            b(
                "doc_word_count",
                "Word count",
                "",
                G::Generic,
                plan("word_count", WORD_COUNT),
            ),
            b(
                "doc_accessibility",
                "Check accessibility",
                "",
                G::Check,
                plan("check_accessibility", ACCESS),
            ),
        ],
    },
    RibbonGroup {
        workspace: DOC,
        tab: "Review",
        name: "Comments",
        buttons: &[
            b(
                "doc_new_comment",
                "New comment",
                "Ctrl+Alt+M",
                G::Comment,
                plan("add_comment", COMMENT),
            ),
            b(
                "doc_delete_comment",
                "Delete comment",
                "",
                G::Cross,
                plan("delete_comment", COMMENT),
            ),
            b(
                "doc_prev_comment",
                "Previous",
                "",
                G::Generic,
                plan("list_comments", COMMENT),
            ),
            b(
                "doc_next_comment",
                "Next",
                "",
                G::Generic,
                plan("list_comments", COMMENT),
            ),
        ],
    },
    RibbonGroup {
        workspace: DOC,
        tab: "Review",
        name: "Tracking",
        buttons: &[
            b(
                "doc_track",
                "Track changes",
                "Ctrl+Shift+E",
                G::Generic,
                plan("track_changes", TRACK),
            ),
            b(
                "doc_show_markup",
                "Show markup",
                "",
                G::Pane,
                gui("markup display; no document state"),
            ),
        ],
    },
    RibbonGroup {
        workspace: DOC,
        tab: "Review",
        name: "Changes",
        buttons: &[
            b("doc_accept", "Accept", "", G::Check, act("accept_proposal")),
            b("doc_reject", "Reject", "", G::Cross, act("reject_proposal")),
            b(
                "doc_next_change",
                "Next change",
                "",
                G::Generic,
                plan("review_next_change", PROPOSAL_NAV),
            ),
            b(
                "doc_compare",
                "Compare",
                "",
                G::Generic,
                plan("compare_documents", DIFF),
            ),
        ],
    },
    // Documents: View
    RibbonGroup {
        workspace: DOC,
        tab: "View",
        name: "Views",
        buttons: &[
            b("show_page", "Page", "P", G::Pane, gui(VIEW_STATE)),
            b("show_outline", "Outline", "O", G::List, gui(VIEW_STATE)),
            b(
                "show_search",
                "Search results",
                "",
                G::Find,
                gui(VIEW_STATE),
            ),
        ],
    },
    RibbonGroup {
        workspace: DOC,
        tab: "View",
        name: "Zoom",
        buttons: &[
            b(
                "zoom_in",
                "Zoom in",
                "+",
                G::Zoom,
                gui("viewport zoom; no document state"),
            ),
            b(
                "zoom_out",
                "Zoom out",
                "-",
                G::Zoom,
                gui("viewport zoom; no document state"),
            ),
        ],
    },
    RibbonGroup {
        workspace: DOC,
        tab: "View",
        name: "Show",
        buttons: &[
            b(
                "toggle_inspector",
                "Inspector",
                "",
                G::Pane,
                gui(VIEW_STATE),
            ),
            b("theme_dark", "Dark theme", "", G::Dark, gui(DISPLAY_REASON)),
        ],
    },
    RibbonGroup {
        workspace: DOC,
        tab: "View",
        name: "Window",
        buttons: &[b(
            "next_tab",
            "Next tab",
            "Ctrl+Tab",
            G::Generic,
            act("switch_tab"),
        )],
    },
    // Spreadsheets: Home
    RibbonGroup {
        workspace: SHEET,
        tab: "Home",
        name: "Clipboard",
        buttons: &[
            b(
                "cell_paste",
                "Paste",
                "Ctrl+V",
                G::Generic,
                plan("copy_range", CLIPBOARD_RANGE),
            ),
            b(
                "cell_cut",
                "Cut",
                "Ctrl+X",
                G::Generic,
                plan("copy_range", CLIPBOARD_RANGE),
            ),
            b(
                "cell_copy",
                "Copy",
                "Ctrl+C",
                G::Generic,
                plan("copy_range", CLIPBOARD_RANGE),
            ),
            b(
                "cell_format_painter",
                "Format painter",
                "",
                G::Generic,
                plan("format_painter", CLIPBOARD),
            ),
            b(
                "cell_paste_values",
                "Paste values",
                "",
                G::Generic,
                plan("copy_range", CLIPBOARD_RANGE),
            ),
        ],
    },
    RibbonGroup {
        workspace: SHEET,
        tab: "Home",
        name: "Font",
        buttons: &[
            b(
                "cell_font",
                "Font",
                "",
                G::Text("Aa"),
                plan("set_font_family", PICKER),
            ),
            b(
                "cell_size",
                "Font size",
                "",
                G::Text("11"),
                plan("set_font_size", PICKER),
            ),
            b(
                "cell_bold",
                "Bold",
                "Ctrl+B",
                G::Text("B"),
                act("set_style"),
            ),
            b(
                "cell_italic",
                "Italic",
                "Ctrl+I",
                G::Text("I"),
                act("set_style"),
            ),
            b(
                "cell_underline",
                "Underline",
                "Ctrl+U",
                G::Text("U"),
                act("set_style"),
            ),
            b(
                "cell_strike",
                "Strikethrough",
                "",
                G::Text("S"),
                act("set_style"),
            ),
            b(
                "cell_red_font",
                "Red font",
                "",
                G::Text("A"),
                act("set_style"),
            ),
            b(
                "cell_yellow_fill",
                "Yellow fill",
                "",
                G::Fill,
                act("set_style"),
            ),
            b(
                "cell_superscript",
                "Superscript",
                "",
                G::Text("x2"),
                plan("set_script", P1),
            ),
        ],
    },
    RibbonGroup {
        workspace: SHEET,
        tab: "Home",
        name: "Borders",
        buttons: &[
            b(
                "cell_border_all",
                "All borders",
                "",
                G::Borders,
                act("set_style"),
            ),
            b(
                "cell_border_bottom",
                "Bottom border",
                "",
                G::Borders,
                act("set_style"),
            ),
            b(
                "cell_border_none",
                "No border",
                "",
                G::Cross,
                act("set_style"),
            ),
            b(
                "cell_border_styles",
                "Border styles",
                "",
                G::Borders,
                plan("set_border_style", P1),
            ),
        ],
    },
    RibbonGroup {
        workspace: SHEET,
        tab: "Home",
        name: "Alignment",
        buttons: &[
            b(
                "cell_align_left",
                "Align left",
                "",
                G::AlignLeft,
                act("set_style"),
            ),
            b(
                "cell_align_centre",
                "Center",
                "",
                G::AlignCentre,
                act("set_style"),
            ),
            b(
                "cell_align_right",
                "Align right",
                "",
                G::AlignRight,
                act("set_style"),
            ),
            b(
                "cell_align_top",
                "Top",
                "",
                G::Generic,
                plan("set_vertical_align", P1),
            ),
            b(
                "cell_align_middle",
                "Middle",
                "",
                G::Generic,
                plan("set_vertical_align", P1),
            ),
            b(
                "cell_align_bottom",
                "Bottom",
                "",
                G::Generic,
                plan("set_vertical_align", P1),
            ),
            b("cell_wrap", "Wrap text", "", G::Wrap, act("set_style")),
            b(
                "cell_merge",
                "Merge cells",
                "",
                G::Grid,
                act("execute_transaction"),
            ),
            b(
                "cell_indent",
                "Increase indent",
                "",
                G::Generic,
                plan("set_indent", P1),
            ),
            b(
                "cell_unmerge",
                "Unmerge cells",
                "",
                G::Grid,
                act("execute_transaction"),
            ),
        ],
    },
    RibbonGroup {
        workspace: SHEET,
        tab: "Home",
        name: "Number",
        buttons: &[
            b(
                "cell_num_general",
                "General",
                "",
                G::Text("123"),
                act("execute_transaction"),
            ),
            b(
                "cell_num_number",
                "Number",
                "",
                G::Text("0.00"),
                act("execute_transaction"),
            ),
            b(
                "cell_num_percent",
                "Percent",
                "",
                G::Text("%"),
                act("execute_transaction"),
            ),
            b(
                "cell_num_date",
                "Date",
                "",
                G::Text("Date"),
                act("execute_transaction"),
            ),
            b(
                "cell_currency",
                "Currency",
                "",
                G::Text("$"),
                plan("set_number_format", NUMBER_PICKER),
            ),
            b(
                "cell_comma",
                "Comma style",
                "",
                G::Text(","),
                plan("set_number_format", NUMBER_PICKER),
            ),
            b(
                "cell_inc_decimal",
                "Increase decimal",
                "",
                G::Text(".0"),
                plan("set_number_format", NUMBER_PICKER),
            ),
            b(
                "cell_dec_decimal",
                "Decrease decimal",
                "",
                G::Text(".00"),
                plan("set_number_format", NUMBER_PICKER),
            ),
        ],
    },
    RibbonGroup {
        workspace: SHEET,
        tab: "Home",
        name: "Styles",
        buttons: &[
            b(
                "cell_styles",
                "Cell styles",
                "",
                G::Generic,
                plan("define_cell_style", NAMED_STYLE),
            ),
            b(
                "cell_conditional",
                "Conditional formatting",
                "",
                G::Fill,
                plan("set_conditional_format", CONDITIONAL),
            ),
            b(
                "cell_new_style",
                "New cell style",
                "",
                G::Generic,
                plan("define_cell_style", NAMED_STYLE),
            ),
        ],
    },
    RibbonGroup {
        workspace: SHEET,
        tab: "Home",
        name: "Cells",
        buttons: &[
            b(
                "cell_insert",
                "Insert cells",
                "Ctrl+Shift+=",
                G::Grid,
                plan("insert_cells", GRID),
            ),
            b(
                "cell_delete_cells",
                "Delete cells",
                "Ctrl+-",
                G::Grid,
                plan("delete_cells", GRID),
            ),
            b(
                "cell_insert_row",
                "Insert row",
                "",
                G::Grid,
                act("execute_transaction"),
            ),
            b(
                "cell_insert_column",
                "Insert column",
                "",
                G::Grid,
                act("execute_transaction"),
            ),
            b(
                "cell_delete_row",
                "Delete row",
                "",
                G::Cross,
                act("execute_transaction"),
            ),
            b(
                "cell_delete_column",
                "Delete column",
                "",
                G::Cross,
                act("execute_transaction"),
            ),
            b(
                "cell_add_sheet",
                "Add sheet",
                "Shift+F11",
                G::Grid,
                act("execute_transaction"),
            ),
            b(
                "cell_delete_sheet",
                "Delete sheet",
                "",
                G::Cross,
                act("execute_transaction"),
            ),
            b(
                "cell_rename_sheet",
                "Rename sheet",
                "",
                G::Text("ab"),
                act("execute_transaction"),
            ),
            b(
                "cell_sheet_left",
                "Move sheet left",
                "",
                G::Generic,
                act("execute_transaction"),
            ),
            b(
                "cell_sheet_right",
                "Move sheet right",
                "",
                G::Generic,
                act("execute_transaction"),
            ),
            b(
                "cell_hide_sheet",
                "Hide sheet",
                "",
                G::Generic,
                act("execute_transaction"),
            ),
            b(
                "cell_unhide_sheet",
                "Unhide sheet",
                "",
                G::Generic,
                act("execute_transaction"),
            ),
            b(
                "cell_row_height",
                "Row height",
                "",
                G::Generic,
                act("execute_transaction"),
            ),
            b(
                "cell_col_width",
                "Column width",
                "",
                G::Generic,
                act("execute_transaction"),
            ),
            b(
                "cell_hide",
                "Hide",
                "Ctrl+9",
                G::Generic,
                plan("set_hidden", P1),
            ),
            b(
                "cell_autofit",
                "AutoFit",
                "",
                G::Generic,
                plan("set_column_width", AUTOFIT),
            ),
        ],
    },
    RibbonGroup {
        workspace: SHEET,
        tab: "Home",
        name: "Editing",
        buttons: &[
            b(
                "cell_autosum",
                "AutoSum",
                "Alt+=",
                G::Sum,
                plan("insert_formula", GRID),
            ),
            b(
                "cell_clear",
                "Clear contents",
                "",
                G::Cross,
                act("execute_transaction"),
            ),
            b(
                "cell_sort",
                "Sort A to Z",
                "",
                G::Sort,
                plan("sort_range", SORT),
            ),
            b(
                "cell_filter",
                "Filter",
                "Ctrl+Shift+L",
                G::Filter,
                plan("filter_range", SORT),
            ),
            b("cell_find", "Find", "Ctrl+F", G::Find, act("search")),
            b(
                "cell_replace",
                "Replace",
                "Ctrl+H",
                G::Find,
                plan("replace_cells", REPLACE),
            ),
            b(
                "cell_freeze",
                "Freeze panes",
                "",
                G::Pane,
                plan("freeze_panes", FREEZE),
            ),
            b(
                "cell_average",
                "Average",
                "",
                G::Sum,
                plan("insert_formula", GRID),
            ),
            b(
                "cell_count",
                "Count numbers",
                "",
                G::Sum,
                plan("insert_formula", GRID),
            ),
            b("cell_min", "Min", "", G::Sum, plan("insert_formula", GRID)),
            b("cell_max", "Max", "", G::Sum, plan("insert_formula", GRID)),
        ],
    },
    // Spreadsheets: Insert
    RibbonGroup {
        workspace: SHEET,
        tab: "Insert",
        name: "Tables and charts",
        buttons: &[
            b(
                "cell_table",
                "Format as table",
                "Ctrl+T",
                G::Grid,
                plan("format_as_table", TABLE_OBJECT),
            ),
            b(
                "cell_chart",
                "Chart",
                "",
                G::Chart,
                plan("insert_chart", CHART),
            ),
            b(
                "cell_pivot",
                "PivotTable",
                "",
                G::Grid,
                plan("create_pivot_table", PIVOT),
            ),
        ],
    },
    RibbonGroup {
        workspace: SHEET,
        tab: "Insert",
        name: "Links and notes",
        buttons: &[
            b(
                "cell_hyperlink",
                "Hyperlink",
                "",
                G::Link,
                plan("insert_link", LINK),
            ),
            b(
                "cell_note",
                "Note",
                "Shift+F2",
                G::Comment,
                plan("add_comment", COMMENT),
            ),
            b(
                "cell_symbol",
                "Symbol",
                "",
                G::Text("\u{03A9}"),
                plan("insert_text", TEXT),
            ),
        ],
    },
    // Spreadsheets: Page Layout
    RibbonGroup {
        workspace: SHEET,
        tab: "Page Layout",
        name: "Page setup",
        buttons: &[
            b(
                "cell_margins",
                "Margins",
                "",
                G::Generic,
                plan("set_page_setup", LAYOUT),
            ),
            b(
                "cell_orientation",
                "Orientation",
                "",
                G::Generic,
                plan("set_page_setup", LAYOUT),
            ),
            b(
                "cell_page_size",
                "Size",
                "",
                G::Generic,
                plan("set_page_setup", LAYOUT),
            ),
            b(
                "cell_print_area",
                "Print area",
                "",
                G::Generic,
                plan("set_print_area", LAYOUT),
            ),
            b(
                "cell_print_titles",
                "Print titles",
                "",
                G::Generic,
                plan("set_print_titles", LAYOUT),
            ),
        ],
    },
    RibbonGroup {
        workspace: SHEET,
        tab: "Page Layout",
        name: "Export",
        buttons: &[b(
            "cell_print",
            "Print",
            "Ctrl+P",
            G::Print,
            plan("print", PRINT),
        )],
    },
    // Spreadsheets: Formulas
    RibbonGroup {
        workspace: SHEET,
        tab: "Formulas",
        name: "Function library",
        buttons: &[b(
            "cell_insert_function",
            "Insert function",
            "Shift+F3",
            G::Text("fx"),
            plan("insert_function", FUNCTION),
        )],
    },
    RibbonGroup {
        workspace: SHEET,
        tab: "Formulas",
        name: "Defined names",
        buttons: &[b(
            "cell_name_manager",
            "Name manager",
            "Ctrl+F3",
            G::Generic,
            plan("define_name", NAME),
        )],
    },
    RibbonGroup {
        workspace: SHEET,
        tab: "Formulas",
        name: "Calculation",
        buttons: &[b(
            "cell_recalc",
            "Recalculate",
            "",
            G::Sum,
            act("execute_transaction"),
        )],
    },
    RibbonGroup {
        workspace: SHEET,
        tab: "Formulas",
        name: "Formula auditing",
        buttons: &[
            b(
                "cell_trace_precedents",
                "Trace precedents",
                "",
                G::Generic,
                plan("trace_precedents", AUDIT),
            ),
            b(
                "cell_trace_dependents",
                "Trace dependents",
                "",
                G::Generic,
                plan("trace_dependents", AUDIT),
            ),
            b(
                "cell_show_formulas",
                "Show formulas",
                "",
                G::Text("fx"),
                plan("show_formulas", FORMULA_VIEW),
            ),
        ],
    },
    // Spreadsheets: Data
    RibbonGroup {
        workspace: SHEET,
        tab: "Data",
        name: "Sort and filter",
        buttons: &[
            b(
                "cell_data_sort",
                "Sort",
                "",
                G::Sort,
                plan("sort_range", SORT),
            ),
            b(
                "cell_data_filter",
                "Filter",
                "",
                G::Filter,
                plan("filter_range", SORT),
            ),
        ],
    },
    RibbonGroup {
        workspace: SHEET,
        tab: "Data",
        name: "Tools",
        buttons: &[
            b(
                "cell_validation",
                "Data validation",
                "",
                G::Check,
                plan("set_data_validation", VALIDATION),
            ),
            b(
                "cell_group_rows",
                "Group",
                "",
                G::Generic,
                plan("group_rows", OUTLINE),
            ),
        ],
    },
    // Spreadsheets: Review
    RibbonGroup {
        workspace: SHEET,
        tab: "Review",
        name: "Changes",
        buttons: &[
            b(
                "cell_accept",
                "Accept",
                "",
                G::Check,
                act("accept_proposal"),
            ),
            b(
                "cell_reject",
                "Reject",
                "",
                G::Cross,
                act("reject_proposal"),
            ),
            b(
                "cell_review_next",
                "Next change",
                "",
                G::Generic,
                plan("review_next_change", PROPOSAL_NAV),
            ),
        ],
    },
    RibbonGroup {
        workspace: SHEET,
        tab: "Review",
        name: "Notes and protection",
        buttons: &[
            b(
                "cell_notes",
                "Notes",
                "",
                G::Comment,
                plan("add_comment", COMMENT),
            ),
            b(
                "cell_protect",
                "Protect sheet",
                "",
                G::Generic,
                plan("protect_sheet", PROTECT),
            ),
        ],
    },
    // Spreadsheets: View
    RibbonGroup {
        workspace: SHEET,
        tab: "View",
        name: "Show",
        buttons: &[
            b(
                "cell_gridlines",
                "Gridlines",
                "",
                G::Grid,
                plan("set_gridlines_visible", GRID_VIEW),
            ),
            b(
                "toggle_inspector",
                "Inspector",
                "",
                G::Pane,
                gui(VIEW_STATE),
            ),
            b("theme_dark", "Dark theme", "", G::Dark, gui(DISPLAY_REASON)),
        ],
    },
    RibbonGroup {
        workspace: SHEET,
        tab: "View",
        name: "Zoom",
        buttons: &[
            b(
                "zoom_in",
                "Zoom in",
                "+",
                G::Zoom,
                gui("viewport zoom; no document state"),
            ),
            b(
                "zoom_out",
                "Zoom out",
                "-",
                G::Zoom,
                gui("viewport zoom; no document state"),
            ),
        ],
    },
    RibbonGroup {
        workspace: SHEET,
        tab: "View",
        name: "Window",
        buttons: &[b(
            "next_tab",
            "Next tab",
            "Ctrl+Tab",
            G::Generic,
            act("switch_tab"),
        )],
    },
    // Slides
    RibbonGroup {
        workspace: SLIDES,
        tab: "Home",
        name: "Slides",
        buttons: &[
            b(
                "slide_new",
                "New slide",
                "Ctrl+M",
                G::Slide,
                act("execute_transaction"),
            ),
            b(
                "slide_duplicate",
                "Duplicate slide",
                "Ctrl+D",
                G::Slide,
                act("execute_transaction"),
            ),
            b(
                "slide_delete",
                "Delete slide",
                "",
                G::Cross,
                act("execute_transaction"),
            ),
            b(
                "slide_move_up",
                "Move up",
                "",
                G::Generic,
                act("execute_transaction"),
            ),
            b(
                "slide_move_down",
                "Move down",
                "",
                G::Generic,
                act("execute_transaction"),
            ),
            b(
                "slide_layout",
                "Layout",
                "",
                G::Generic,
                plan("set_slide_layout", SECTION),
            ),
            b(
                "slide_reset",
                "Reset slide",
                "",
                G::Slide,
                plan("set_slide_layout", SECTION),
            ),
            b(
                "slide_section",
                "Section",
                "",
                G::Generic,
                plan("add_slide_section", SECTION),
            ),
        ],
    },
    RibbonGroup {
        workspace: SLIDES,
        tab: "Home",
        name: "Font",
        buttons: &[
            b(
                "slide_bold",
                "Bold",
                "Ctrl+B",
                G::Text("B"),
                plan("format_text", RUN),
            ),
            b(
                "slide_italic",
                "Italic",
                "Ctrl+I",
                G::Text("I"),
                plan("format_text", RUN),
            ),
            b(
                "slide_underline",
                "Underline",
                "Ctrl+U",
                G::Text("U"),
                plan("format_text", RUN),
            ),
            b(
                "slide_font_colour",
                "Font colour",
                "",
                G::Text("A"),
                plan("format_text", RUN),
            ),
        ],
    },
    RibbonGroup {
        workspace: SLIDES,
        tab: "Home",
        name: "Paragraph",
        buttons: &[
            b(
                "slide_bullets",
                "Bullets",
                "",
                G::List,
                plan("format_list", BLOCK),
            ),
            b(
                "slide_align_centre",
                "Center",
                "Ctrl+E",
                G::AlignCentre,
                plan("format_paragraph", BLOCK),
            ),
        ],
    },
    RibbonGroup {
        workspace: SLIDES,
        tab: "Home",
        name: "Editing",
        buttons: &[
            b("slide_find", "Find", "Ctrl+F", G::Find, act("search")),
            b(
                "slide_replace",
                "Replace",
                "Ctrl+H",
                G::Find,
                act("find_replace"),
            ),
        ],
    },
    RibbonGroup {
        workspace: SLIDES,
        tab: "Insert",
        name: "Images and shapes",
        buttons: &[
            b(
                "slide_picture",
                "Picture",
                "",
                G::Picture,
                plan("insert_picture", PICTURE),
            ),
            b(
                "slide_shapes",
                "Shapes",
                "",
                G::Generic,
                plan("insert_shape", SHAPE),
            ),
            b(
                "slide_text_box",
                "Text box",
                "",
                G::Generic,
                act("execute_transaction"),
            ),
            b(
                "slide_arrange",
                "Arrange",
                "",
                G::Generic,
                act("execute_transaction"),
            ),
            b(
                "slide_shape_format",
                "Shape fill and outline",
                "",
                G::Fill,
                plan("format_shape", SHAPE),
            ),
            b(
                "slide_quick_styles",
                "Quick styles",
                "",
                G::Generic,
                plan("format_shape", SHAPE),
            ),
        ],
    },
    RibbonGroup {
        workspace: SLIDES,
        tab: "Insert",
        name: "Tables, charts and links",
        buttons: &[
            b(
                "slide_table",
                "Table",
                "",
                G::Grid,
                plan("insert_table", TABLE),
            ),
            b(
                "slide_chart",
                "Chart",
                "",
                G::Chart,
                plan("insert_chart", CHART),
            ),
            b("slide_link", "Link", "", G::Link, plan("insert_link", LINK)),
        ],
    },
    RibbonGroup {
        workspace: SLIDES,
        tab: "Design",
        name: "Themes",
        buttons: &[
            b(
                "slide_themes",
                "Themes",
                "",
                G::Generic,
                plan("set_theme", THEME),
            ),
            b(
                "slide_variants",
                "Variants",
                "",
                G::Generic,
                plan("set_theme", THEME),
            ),
        ],
    },
    RibbonGroup {
        workspace: SLIDES,
        tab: "Design",
        name: "Customize",
        buttons: &[
            b(
                "slide_size",
                "Slide size",
                "",
                G::Generic,
                plan("set_page_setup", LAYOUT),
            ),
            b(
                "slide_background",
                "Background style",
                "",
                G::Generic,
                plan("set_background", THEME),
            ),
        ],
    },
    RibbonGroup {
        workspace: SLIDES,
        tab: "Transitions",
        name: "Transition",
        buttons: &[
            b(
                "slide_transition",
                "Transition",
                "",
                G::Generic,
                plan("set_transition", TRANSITION),
            ),
            b(
                "slide_duration",
                "Duration",
                "",
                G::Generic,
                plan("set_transition", TRANSITION),
            ),
            b(
                "slide_apply_all",
                "Apply to all",
                "",
                G::Generic,
                plan("set_transition", TRANSITION),
            ),
        ],
    },
    RibbonGroup {
        workspace: SLIDES,
        tab: "Animations",
        name: "Animation",
        buttons: &[
            b(
                "slide_animation",
                "Animation",
                "",
                G::Generic,
                plan("set_animation", TRANSITION),
            ),
            b(
                "slide_anim_preview",
                "Preview",
                "",
                G::Generic,
                plan("preview_animation", TRANSITION),
            ),
        ],
    },
    RibbonGroup {
        workspace: SLIDES,
        tab: "Slide Show",
        name: "Start",
        buttons: &[
            b(
                "slide_from_start",
                "From beginning",
                "F5",
                G::Slide,
                gui(SHOW),
            ),
            b(
                "slide_from_current",
                "From current slide",
                "Shift+F5",
                G::Slide,
                gui(SHOW),
            ),
            b(
                "slide_presenter",
                "Presenter view",
                "",
                G::Slide,
                plan("start_presentation", PRESENT),
            ),
            b(
                "slide_rehearse",
                "Rehearse timings",
                "",
                G::Generic,
                plan("record_timings", PRESENT),
            ),
        ],
    },
    RibbonGroup {
        workspace: SLIDES,
        tab: "Review",
        name: "Proofing and comments",
        buttons: &[
            b(
                "slide_spelling",
                "Spelling",
                "F7",
                G::Check,
                plan("spell_check", SPELL),
            ),
            b(
                "slide_comment",
                "Comment",
                "Ctrl+Alt+M",
                G::Comment,
                plan("add_comment", COMMENT),
            ),
            b(
                "slide_notes",
                "Speaker notes",
                "",
                G::Generic,
                act("execute_transaction"),
            ),
        ],
    },
    RibbonGroup {
        workspace: SLIDES,
        tab: "View",
        name: "Views",
        buttons: &[
            b(
                "slide_sorter",
                "Slide sorter",
                "",
                G::Grid,
                plan("show_slide_sorter", SLIDE_SORTER),
            ),
            b(
                "toggle_inspector",
                "Inspector",
                "",
                G::Pane,
                gui(VIEW_STATE),
            ),
        ],
    },
    RibbonGroup {
        workspace: SLIDES,
        tab: "View",
        name: "Zoom",
        buttons: &[
            b(
                "zoom_in",
                "Zoom in",
                "+",
                G::Zoom,
                gui("viewport zoom; no document state"),
            ),
            b(
                "zoom_out",
                "Zoom out",
                "-",
                G::Zoom,
                gui("viewport zoom; no document state"),
            ),
        ],
    },
    RibbonGroup {
        workspace: NOTEBOOK_WS,
        tab: "Home",
        name: "Pages",
        buttons: &[
            b(
                "notes_new_page",
                "New page",
                "Ctrl+Alt+N",
                G::Slide,
                act("execute_transaction"),
            ),
            b(
                "notes_new_section",
                "New section",
                "",
                G::Generic,
                act("execute_transaction"),
            ),
            b(
                "notes_tag",
                "To do",
                "",
                G::Check,
                act("execute_transaction"),
            ),
            b(
                "notes_find",
                "Search",
                "Ctrl+F",
                G::Find,
                act("search_notebook"),
            ),
            b(
                "notes_section_group",
                "New section group",
                "",
                G::Generic,
                plan("new_section", NOTEBOOK),
            ),
            b(
                "notes_page_list",
                "Page list",
                "",
                G::List,
                plan("navigate_pages", NOTEBOOK),
            ),
            b(
                "notes_tag_important",
                "Important",
                "",
                G::Text("!"),
                act("execute_transaction"),
            ),
            b(
                "notes_tag_question",
                "Question",
                "",
                G::Text("?"),
                act("execute_transaction"),
            ),
            b(
                "notes_find_tags",
                "Find tags",
                "",
                G::Find,
                act("search_notebook"),
            ),
            b(
                "notes_templates",
                "Page templates",
                "",
                G::Generic,
                plan("apply_page_template", NOTEBOOK),
            ),
            b(
                "notes_quick_note",
                "Quick note",
                "",
                G::Slide,
                act("execute_transaction"),
            ),
            b(
                "notes_history",
                "Page versions",
                "",
                G::Generic,
                plan("page_history", NOTEBOOK),
            ),
            b(
                "notes_export",
                "Export notebook",
                "",
                G::Print,
                plan("export_notebook", NOTEBOOK),
            ),
        ],
    },
    RibbonGroup {
        workspace: NOTEBOOK_WS,
        tab: "Insert",
        name: "Content",
        buttons: &[
            b(
                "notes_picture",
                "Picture",
                "",
                G::Picture,
                plan("insert_picture", PICTURE),
            ),
            b(
                "notes_table",
                "Table",
                "",
                G::Grid,
                plan("insert_table", TABLE),
            ),
            b("notes_ink", "Draw", "", G::Generic, plan("add_ink", INK)),
            b(
                "notes_eraser",
                "Eraser and lasso",
                "",
                G::Cross,
                plan("edit_ink", INK),
            ),
            b(
                "notes_ink_to_text",
                "Ink to text",
                "",
                G::Text("T"),
                plan("ink_to_text", INK),
            ),
        ],
    },
    RibbonGroup {
        workspace: NOTEBOOK_WS,
        tab: "Review",
        name: "Proofing",
        buttons: &[b(
            "notes_spelling",
            "Spelling",
            "F7",
            G::Check,
            plan("spell_check", SPELL),
        )],
    },
    RibbonGroup {
        workspace: NOTEBOOK_WS,
        tab: "View",
        name: "Zoom",
        buttons: &[
            b(
                "zoom_in",
                "Zoom in",
                "+",
                G::Zoom,
                gui("viewport zoom; no document state"),
            ),
            b(
                "zoom_out",
                "Zoom out",
                "-",
                G::Zoom,
                gui("viewport zoom; no document state"),
            ),
        ],
    },
];

/// The reason the Dark theme button gives, shared with the registry.
const DISPLAY_REASON: &str = crate::ontology::DISPLAY;

/// The Quick Access Toolbar, left to right. Its labels and shortcuts come from
/// the window registry, so a menu item and its toolbar button cannot disagree.
pub const QUICK_ACCESS: [(&str, Glyph); 5] = [
    ("save", Glyph::Save),
    ("undo", Glyph::Undo),
    ("redo", Glyph::Redo),
    ("open", Glyph::Open),
    ("new_document", Glyph::New),
];

/// The tab names of a workspace's ribbon, in order.
pub fn tabs(workspace: Workspace) -> &'static [&'static str] {
    match workspace {
        Workspace::Documents => &["Home", "Insert", "Layout", "Review", "View"],
        Workspace::Spreadsheets => &[
            "Home",
            "Insert",
            "Page Layout",
            "Formulas",
            "Data",
            "Review",
            "View",
        ],
        Workspace::Slides => &[
            "Home",
            "Insert",
            "Design",
            "Transitions",
            "Animations",
            "Slide Show",
            "Review",
            "View",
        ],
        Workspace::Notes => &["Home", "Insert", "Review", "View"],
    }
}

/// The groups of one tab, in drawing order.
pub fn groups(workspace: Workspace, tab: &str) -> Vec<&'static RibbonGroup> {
    RIBBON
        .iter()
        .filter(|group| group.workspace == workspace && group.tab == tab)
        .collect()
}

/// Every ribbon button, in table order. A shared id appears once per workspace.
pub fn all_buttons() -> impl Iterator<Item = &'static RibbonButton> {
    RIBBON.iter().flat_map(|group| group.buttons.iter())
}

/// The first button with this id, in any workspace.
pub fn find_button(id: &str) -> Option<&'static RibbonButton> {
    all_buttons().find(|button| button.id == id)
}

/// Buttons that can run, each id once. The palette offers these.
pub fn runnable_buttons() -> Vec<&'static RibbonButton> {
    let mut seen = std::collections::HashSet::new();
    all_buttons()
        .filter(|button| !matches!(button.binding, Binding::Planned { .. }))
        .filter(|button| seen.insert(button.id))
        .collect()
}

/// The tooltip text: `Name (Shortcut) - agent: action`, `Name - GUI only: why`,
/// or `Name - not available yet: what it waits for`.
pub fn tooltip(label: &str, shortcut: &str, binding: Binding) -> String {
    let head = if shortcut.is_empty() {
        label.to_string()
    } else {
        format!("{label} ({shortcut})")
    };
    match binding {
        Binding::Action(action) => format!("{head} - agent: {action}"),
        Binding::GuiOnly(reason) => format!("{head} - GUI only: {reason}"),
        Binding::Planned { reason, .. } => format!("{head} - not available yet: {reason}"),
    }
}

/// The tooltip of a ribbon button.
pub fn button_tooltip(button: &RibbonButton) -> String {
    tooltip(button.label, button.shortcut, button.binding)
}

/// The tooltip of a Quick Access button: its registry entry, described the same way.
pub fn command_tooltip(command: &ChromeCommand) -> String {
    tooltip(command.label, command.shortcut, command.binding)
}

/// Where each tab button sits in the tab row. Widths follow the label, so a
/// long name is not cut, and the row lays out in one pass.
pub fn tab_rects(workspace: Workspace, row: Rect) -> Vec<Rect> {
    let mut x = row.x + 8.0;
    tabs(workspace)
        .iter()
        .map(|name| {
            let width = name.chars().count() as f32 * 7.0 + 18.0;
            let rect = Rect::new(x, row.y, width, row.height);
            x += width + 2.0;
            rect
        })
        .collect()
}

/// Where the Quick Access buttons sit, ending `right` px from the right, so the
/// toolbar keeps clear of the menu labels on the left.
pub fn quick_access_rects(right: f32, y: f32, height: f32) -> Vec<Rect> {
    let count = QUICK_ACCESS.len() as f32;
    let start = right - count * QAT_STEP + (QAT_STEP - QAT_SIZE);
    (0..QUICK_ACCESS.len())
        .map(|i| {
            Rect::new(
                start + i as f32 * QAT_STEP,
                y + (height - QAT_SIZE) / 2.0,
                QAT_SIZE,
                QAT_SIZE,
            )
        })
        .collect()
}

/// One button placed in the group band.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placed {
    pub button: &'static RibbonButton,
    pub group: &'static str,
    pub rect: Rect,
}

/// The group band laid out for one tab, scrolled by `scroll` pixels.
#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    /// The part of the band where buttons are shown, between the arrows.
    pub viewport: Rect,
    /// Whether the groups are wider than the band, so arrows are drawn.
    pub overflow: bool,
    /// The scroll actually applied, clamped to the groups' width.
    pub scroll: f32,
    /// Each group's name and its full rectangle, scrolled.
    pub groups: Vec<(&'static str, Rect)>,
    /// Every button, scrolled. A button is shown only when it lies inside the
    /// viewport, see [`Layout::visible`].
    pub buttons: Vec<Placed>,
}

impl Layout {
    /// The buttons that are wholly inside the viewport, which is the only set
    /// the window draws and answers clicks for.
    pub fn visible(&self) -> Vec<Placed> {
        self.buttons
            .iter()
            .copied()
            .filter(|placed| inside(placed.rect, self.viewport))
            .collect()
    }
}

/// Whether `inner` lies wholly inside `outer`.
pub fn inside(inner: Rect, outer: Rect) -> bool {
    inner.x >= outer.x - 1e-3
        && inner.y >= outer.y - 1e-3
        && inner.right() <= outer.right() + 1e-3
        && inner.bottom() <= outer.bottom() + 1e-3
}

/// A button is as wide as its label needs (11 pt text), never narrower than
/// [`BUTTON_WIDTH`], so no label is cut short.
pub fn button_width(button: &RibbonButton) -> f32 {
    (button.label.chars().count() as f32 * 6.2 + 12.0).clamp(BUTTON_WIDTH, 120.0)
}

/// Lay out the groups of one tab in a band, scrolled by `scroll`.
pub fn layout(workspace: Workspace, tab: &str, band: Rect, scroll: f32) -> Layout {
    let groups = groups(workspace, tab);
    let widths: Vec<f32> = groups
        .iter()
        .map(|group| {
            group
                .buttons
                .iter()
                .map(button_width)
                .sum::<f32>()
                .max(BUTTON_WIDTH)
                + 2.0 * GROUP_PADDING
        })
        .collect();
    let total: f32 = widths.iter().sum::<f32>() + GROUP_GAP * widths.len().saturating_sub(1) as f32;
    let overflow = total > band.width;
    let inset = if overflow { ARROW_WIDTH } else { 0.0 };
    let viewport = Rect::new(
        band.x + inset,
        band.y,
        (band.width - 2.0 * inset).max(0.0),
        band.height,
    );
    let scroll = if overflow {
        scroll.clamp(0.0, (total - viewport.width).max(0.0))
    } else {
        0.0
    };
    let mut x = viewport.x - scroll;
    let mut placed_groups = Vec::new();
    let mut buttons = Vec::new();
    for (group, width) in groups.iter().zip(&widths) {
        placed_groups.push((group.name, Rect::new(x, band.y, *width, band.height)));
        let mut at = x + GROUP_PADDING;
        for button in group.buttons.iter() {
            let wide = button_width(button);
            buttons.push(Placed {
                button,
                group: group.name,
                rect: Rect::new(at, band.y + 4.0, wide, BUTTON_HEIGHT),
            });
            at += wide;
        }
        x += width + GROUP_GAP;
    }
    Layout {
        viewport,
        overflow,
        scroll,
        groups: placed_groups,
        buttons,
    }
}

/// The registry as JSON, for `capabilities`: every ribbon button and what it is.
pub fn ribbon_json() -> serde_json::Value {
    serde_json::Value::Array(
        all_buttons()
            .map(|button| {
                let binding = match button.binding {
                    Binding::Action(action) => serde_json::json!({"action": action}),
                    Binding::GuiOnly(reason) => serde_json::json!({"gui_only": reason}),
                    Binding::Planned { action, reason } => {
                        serde_json::json!({"planned": action, "reason": reason})
                    }
                };
                serde_json::json!({
                    "id": button.id,
                    "label": button.label,
                    "shortcut": button.shortcut,
                    "binding": binding,
                })
            })
            .collect(),
    )
}

/// The registry entry behind a window command, if it has one.
pub fn registry_entry(id: &str) -> Option<&'static ChromeCommand> {
    CHROME_COMMANDS.iter().find(|command| command.id == id)
}

/// Icon shapes, drawn as monoline strokes in an 18 px box. A glyph is a shape,
/// not an image, so it stays sharp at any scale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Glyph {
    Save,
    Undo,
    Redo,
    Open,
    New,
    Find,
    Cross,
    Check,
    Fill,
    Borders,
    AlignLeft,
    AlignCentre,
    AlignRight,
    AlignJustify,
    Wrap,
    Grid,
    Picture,
    Link,
    Header,
    Footer,
    Comment,
    Chart,
    Sort,
    Filter,
    Zoom,
    Pane,
    Dark,
    Print,
    List,
    Slide,
    Break,
    Sum,
    /// A short word drawn as text, for controls whose icon is a letter.
    Text(&'static str),
    /// The fallback: a plain box, for a control without a shape of its own.
    Generic,
}

/// Draw a glyph centred in `area`, in one colour.
pub fn draw_glyph(painter: &mut dyn Painter, glyph: Glyph, area: Rect, color: Color) {
    let stroke = 1.5;
    let x = area.x + (area.width - 18.0) / 2.0;
    let y = area.y + (area.height - 18.0) / 2.0;
    let p = |dx: f32, dy: f32| Position::new(x + dx, y + dy);
    let rect = |dx: f32, dy: f32, w: f32, h: f32| Rect::new(x + dx, y + dy, w, h);
    match glyph {
        Glyph::Save => {
            painter.stroke_rect(rect(2.0, 2.0, 14.0, 14.0), color, stroke, 2.0);
            painter.stroke_rect(rect(5.0, 2.0, 8.0, 5.0), color, 1.0, 0.0);
            painter.line(p(5.0, 12.0), p(13.0, 12.0), color, 1.0);
        }
        Glyph::Undo | Glyph::Redo => {
            let flip = |dx: f32| if glyph == Glyph::Undo { dx } else { 18.0 - dx };
            painter.stroke_path(
                &[
                    Position::new(x + flip(3.0), y + 6.0),
                    Position::new(x + flip(12.0), y + 6.0),
                    Position::new(x + flip(15.0), y + 10.0),
                    Position::new(x + flip(15.0), y + 14.0),
                ],
                color,
                stroke,
            );
            painter.line(p(flip(3.0), 6.0), p(flip(7.0), 2.5), color, stroke);
            painter.line(p(flip(3.0), 6.0), p(flip(7.0), 9.5), color, stroke);
        }
        Glyph::Open => {
            painter.stroke_rect(rect(2.0, 5.0, 14.0, 11.0), color, stroke, 1.0);
            painter.line(p(2.0, 5.0), p(6.0, 2.0), color, stroke);
            painter.line(p(6.0, 2.0), p(10.0, 2.0), color, stroke);
        }
        Glyph::New => {
            painter.stroke_rect(rect(3.0, 2.0, 11.0, 14.0), color, stroke, 1.0);
            painter.line(p(12.0, 11.0), p(12.0, 17.0), color, stroke);
            painter.line(p(9.0, 14.0), p(15.0, 14.0), color, stroke);
        }
        Glyph::Find => {
            painter.stroke_circle(p(7.5, 7.5), 5.0, color, stroke);
            painter.line(p(11.0, 11.0), p(16.0, 16.0), color, stroke);
        }
        Glyph::Cross => {
            painter.line(p(4.0, 4.0), p(14.0, 14.0), color, stroke);
            painter.line(p(14.0, 4.0), p(4.0, 14.0), color, stroke);
        }
        Glyph::Check => {
            painter.stroke_path(&[p(3.0, 9.0), p(7.5, 14.0), p(15.0, 4.0)], color, stroke);
        }
        Glyph::Fill => {
            painter.fill_rect(rect(4.0, 9.0, 10.0, 7.0), color, 0.0);
            painter.stroke_path(&[p(9.0, 9.0), p(9.0, 3.0), p(14.0, 9.0)], color, 1.0);
        }
        Glyph::Borders | Glyph::Grid => {
            painter.stroke_rect(rect(2.0, 2.0, 14.0, 14.0), color, stroke, 0.0);
            painter.line(p(2.0, 9.0), p(16.0, 9.0), color, 1.0);
            painter.line(p(9.0, 2.0), p(9.0, 16.0), color, 1.0);
        }
        Glyph::AlignLeft | Glyph::AlignCentre | Glyph::AlignRight | Glyph::AlignJustify => {
            let rows = [(2.0, 14.0), (2.0, 10.0), (2.0, 14.0), (2.0, 10.0)];
            for (i, (start, end)) in rows.iter().enumerate() {
                let dy = 3.0 + i as f32 * 4.0;
                let width = end - start;
                let left = match glyph {
                    Glyph::AlignLeft => 2.0,
                    Glyph::AlignCentre => 2.0 + (14.0 - width) / 2.0,
                    Glyph::AlignRight => 16.0 - width,
                    _ => 2.0,
                };
                let right = if glyph == Glyph::AlignJustify {
                    16.0
                } else {
                    left + width
                };
                painter.line(p(left, dy), p(right, dy), color, stroke);
            }
        }
        Glyph::Wrap => {
            painter.line(p(2.0, 5.0), p(16.0, 5.0), color, stroke);
            painter.stroke_path(
                &[p(2.0, 9.0), p(12.0, 9.0), p(12.0, 13.0), p(8.0, 13.0)],
                color,
                stroke,
            );
            painter.line(p(2.0, 13.0), p(6.0, 13.0), color, stroke);
        }
        Glyph::Picture => {
            painter.stroke_rect(rect(2.0, 3.0, 14.0, 12.0), color, stroke, 1.0);
            painter.stroke_path(
                &[
                    p(3.0, 14.0),
                    p(8.0, 8.0),
                    p(11.0, 11.0),
                    p(13.0, 9.0),
                    p(15.0, 14.0),
                ],
                color,
                1.0,
            );
        }
        Glyph::Link => {
            painter.stroke_rect(rect(2.0, 6.0, 8.0, 6.0), color, stroke, 3.0);
            painter.stroke_rect(rect(8.0, 6.0, 8.0, 6.0), color, stroke, 3.0);
        }
        Glyph::Header => {
            painter.stroke_rect(rect(2.0, 2.0, 14.0, 14.0), color, stroke, 1.0);
            painter.fill_rect(rect(4.0, 4.0, 10.0, 3.0), color, 0.0);
        }
        Glyph::Footer => {
            painter.stroke_rect(rect(2.0, 2.0, 14.0, 14.0), color, stroke, 1.0);
            painter.fill_rect(rect(4.0, 11.0, 10.0, 3.0), color, 0.0);
        }
        Glyph::Comment => {
            painter.stroke_rect(rect(2.0, 3.0, 14.0, 9.0), color, stroke, 3.0);
            painter.line(p(6.0, 12.0), p(5.0, 16.0), color, stroke);
            painter.line(p(5.0, 16.0), p(10.0, 12.0), color, stroke);
        }
        Glyph::Chart => {
            painter.fill_rect(rect(3.0, 10.0, 3.0, 6.0), color, 0.0);
            painter.fill_rect(rect(8.0, 6.0, 3.0, 10.0), color, 0.0);
            painter.fill_rect(rect(13.0, 3.0, 3.0, 13.0), color, 0.0);
        }
        Glyph::Sort => {
            painter.line(p(4.0, 3.0), p(4.0, 15.0), color, stroke);
            painter.line(p(1.0, 12.0), p(4.0, 15.0), color, stroke);
            painter.line(p(7.0, 15.0), p(7.0, 3.0), color, stroke);
            painter.line(p(4.0, 6.0), p(7.0, 3.0), color, stroke);
        }
        Glyph::Filter => {
            painter.stroke_path(
                &[
                    p(2.0, 3.0),
                    p(16.0, 3.0),
                    p(11.0, 9.0),
                    p(11.0, 15.0),
                    p(7.0, 13.0),
                    p(7.0, 9.0),
                    p(2.0, 3.0),
                ],
                color,
                stroke,
            );
        }
        Glyph::Zoom => {
            painter.stroke_circle(p(8.0, 8.0), 5.5, color, stroke);
            painter.line(p(12.0, 12.0), p(16.0, 16.0), color, stroke);
        }
        Glyph::Pane => {
            painter.stroke_rect(rect(2.0, 2.0, 14.0, 14.0), color, stroke, 1.0);
            painter.line(p(11.0, 2.0), p(11.0, 16.0), color, 1.0);
        }
        Glyph::Dark => {
            painter.fill_circle(p(9.0, 9.0), 6.5, color);
        }
        Glyph::Print => {
            painter.stroke_rect(rect(2.0, 7.0, 14.0, 7.0), color, stroke, 1.0);
            painter.stroke_rect(rect(5.0, 2.0, 8.0, 5.0), color, 1.0, 0.0);
            painter.stroke_rect(rect(5.0, 11.0, 8.0, 5.0), color, 1.0, 0.0);
        }
        Glyph::List => {
            for dy in [4.0, 9.0, 14.0] {
                painter.fill_rect(rect(2.0, dy - 1.0, 2.5, 2.5), color, 0.0);
                painter.line(p(7.0, dy), p(16.0, dy), color, stroke);
            }
        }
        Glyph::Slide => {
            painter.stroke_rect(rect(2.0, 3.0, 14.0, 10.0), color, stroke, 1.0);
            painter.line(p(9.0, 13.0), p(9.0, 16.0), color, stroke);
            painter.line(p(5.0, 16.0), p(13.0, 16.0), color, stroke);
        }
        Glyph::Break => {
            painter.line(p(2.0, 9.0), p(16.0, 9.0), color, 1.0);
            painter.line(p(9.0, 2.0), p(9.0, 6.0), color, stroke);
            painter.line(p(9.0, 12.0), p(9.0, 16.0), color, stroke);
        }
        Glyph::Sum => {
            painter.stroke_path(
                &[
                    p(14.0, 3.0),
                    p(4.0, 3.0),
                    p(9.0, 9.0),
                    p(4.0, 15.0),
                    p(14.0, 15.0),
                ],
                color,
                stroke,
            );
        }
        Glyph::Text(text) => {
            let style = Style::new().fg(color).text_size(11.0).resolved_text();
            let width = painter.measure_text(text, &style).width;
            painter.text(
                Position::new(
                    area.x + (area.width - width) / 2.0,
                    area.y + (area.height - 14.0) / 2.0,
                ),
                text,
                &style,
            );
        }
        Glyph::Generic => {
            painter.stroke_rect(rect(2.0, 2.0, 14.0, 14.0), color, stroke, 3.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::ACTIONS;
    use crate::ontology::{PLANNED, planned_is_declared};
    use std::collections::{HashMap, HashSet};

    /// The registry check: every ribbon button resolves to an agent action, a
    /// recorded GUI-only exclusion with its reason, or a planned capability on
    /// the backlog. Nothing is left as a button that does nothing unexplained.
    #[test]
    fn every_ribbon_button_resolves_to_an_action_an_exclusion_or_a_plan() {
        for button in all_buttons() {
            match button.binding {
                Binding::Action(action) => assert!(
                    ACTIONS.contains(&action),
                    "{} names {action}, which is not an agent action",
                    button.id
                ),
                Binding::GuiOnly(reason) => assert!(
                    !reason.trim().is_empty(),
                    "{} is GUI-only without a reason",
                    button.id
                ),
                Binding::Planned { action, reason } => assert!(
                    planned_is_declared(action, reason),
                    "{} is planned as {action} without a listed capability",
                    button.id
                ),
            }
            assert!(
                !button.label.trim().is_empty(),
                "{} has no label",
                button.id
            );
        }
    }

    #[test]
    fn ids_are_unique_within_a_workspace_and_every_group_has_buttons() {
        for workspace in Workspace::ALL {
            let mut seen = HashSet::new();
            for group in RIBBON.iter().filter(|g| g.workspace == workspace) {
                assert!(!group.buttons.is_empty(), "{} has no buttons", group.name);
                assert!(
                    tabs(workspace).contains(&group.tab),
                    "{} is not a tab of {workspace:?}",
                    group.tab
                );
                for button in group.buttons {
                    assert!(
                        seen.insert(button.id),
                        "{} appears twice in {workspace:?}",
                        button.id
                    );
                }
            }
        }
    }

    #[test]
    fn every_tab_of_every_workspace_has_at_least_one_group() {
        for workspace in Workspace::ALL {
            for tab in tabs(workspace) {
                assert!(
                    !groups(workspace, tab).is_empty(),
                    "{workspace:?} {tab} is empty"
                );
            }
        }
    }

    #[test]
    fn every_planned_capability_is_on_the_backlog_and_every_backlog_name_is_used() {
        let used: HashSet<&str> = all_buttons()
            .filter_map(|button| match button.binding {
                Binding::Planned { action, .. } => Some(action),
                _ => None,
            })
            .collect();
        for action in &used {
            assert!(
                PLANNED.contains(action),
                "{action} is planned but not listed"
            );
            assert!(!ACTIONS.contains(action), "{action} is already an action");
        }
        for action in PLANNED {
            assert!(
                used.contains(action),
                "{action} is listed but no button uses it"
            );
        }
    }

    /// The inventory rows R0 left undrawn (GUI_RIBBON section 4, "R0
    /// reconciliation"). Each must now be on the ribbon in its own workspace, so
    /// the "every standard button is visible" rule has no unaccounted row.
    #[test]
    fn every_inventory_row_r0_omitted_is_now_drawn() {
        let omitted: &[(Workspace, &[&str])] = &[
            (
                Workspace::Documents,
                &[
                    "Grow font",
                    "Shrink font",
                    "Subscript",
                    "Superscript",
                    "Change case",
                    "Multilevel list",
                    "Sort",
                    "Show marks",
                    "Shading",
                    "Borders",
                    "Styles gallery",
                    "Dictate",
                    "Add row or column",
                    "Shapes",
                    "Icons and 3D models",
                    "Chart",
                    "SmartArt",
                    "Bookmark",
                    "Cross-reference",
                    "Equation",
                    "Endnote",
                    "Line numbers",
                    "Watermark",
                    "Page colour",
                    "Page borders",
                    "Show markup",
                    "Compare",
                    "Check accessibility",
                ],
            ),
            (
                Workspace::Spreadsheets,
                &[
                    "Unmerge cells",
                    "Conditional formatting",
                    "New cell style",
                    "AutoFit",
                    "Average",
                    "Count numbers",
                    "Min",
                    "Max",
                    "Paste values",
                ],
            ),
            (
                Workspace::Slides,
                &[
                    "Reset slide",
                    "Section",
                    "Arrange",
                    "Shape fill and outline",
                    "Quick styles",
                ],
            ),
            (
                Workspace::Notes,
                &[
                    "New section group",
                    "Page list",
                    "Important",
                    "Question",
                    "Find tags",
                    "Eraser and lasso",
                    "Ink to text",
                    "Page templates",
                    "Quick note",
                    "Page versions",
                    "Export notebook",
                ],
            ),
        ];
        let mut missing = Vec::new();
        for (workspace, labels) in omitted {
            for label in *labels {
                let drawn = RIBBON
                    .iter()
                    .filter(|group| group.workspace == *workspace)
                    .flat_map(|group| group.buttons)
                    .any(|button| button.label == *label);
                if !drawn {
                    missing.push(format!("{workspace:?}: {label}"));
                }
            }
        }
        assert!(missing.is_empty(), "undrawn inventory rows: {missing:?}");
    }

    #[test]
    fn the_quick_access_toolbar_is_the_five_standard_buttons() {
        let ids: Vec<&str> = QUICK_ACCESS.iter().map(|(id, _)| *id).collect();
        assert_eq!(ids, ["save", "undo", "redo", "open", "new_document"]);
        for id in ids {
            assert!(registry_entry(id).is_some(), "{id} is not in the registry");
        }
    }

    #[test]
    fn tooltips_name_the_shortcut_and_the_agent_action() {
        let bold = find_button("cell_bold").unwrap();
        assert_eq!(button_tooltip(bold), "Bold (Ctrl+B) - agent: set_style");
        let thesaurus = find_button("doc_thesaurus").unwrap();
        assert!(
            button_tooltip(thesaurus).starts_with("Thesaurus (Shift+F7) - not available yet: "),
            "{}",
            button_tooltip(thesaurus)
        );
        let zoom = find_button("zoom_in").unwrap();
        assert_eq!(
            button_tooltip(zoom),
            "Zoom in (+) - GUI only: viewport zoom; no document state"
        );
    }

    #[test]
    fn scrolling_reaches_every_button_at_the_narrow_size() {
        let band = Rect::new(0.0, 0.0, 572.0, 72.0);
        for workspace in Workspace::ALL {
            for tab in tabs(workspace) {
                let full = layout(workspace, tab, band, 0.0);
                let last = layout(workspace, tab, band, f32::MAX);
                let mut reached: HashMap<&str, bool> = full
                    .buttons
                    .iter()
                    .map(|placed| (placed.button.id, false))
                    .collect();
                let mut scroll = 0.0;
                loop {
                    let view = layout(workspace, tab, band, scroll);
                    for placed in view.visible() {
                        reached.insert(placed.button.id, true);
                    }
                    if scroll >= last.scroll {
                        break;
                    }
                    scroll = (scroll + SCROLL_STEP).min(last.scroll);
                }
                for (id, ok) in reached {
                    assert!(
                        ok,
                        "{id} in {workspace:?} {tab} can never be scrolled into view"
                    );
                }
            }
        }
    }

    #[test]
    fn a_wide_window_shows_a_tab_without_arrows_when_it_fits() {
        let band = Rect::new(0.0, 0.0, 1400.0, 72.0);
        let layout = layout(Workspace::Documents, "Review", band, 0.0);
        assert!(!layout.overflow);
        assert_eq!(layout.viewport, band);
        assert_eq!(layout.visible().len(), layout.buttons.len());
    }

    #[test]
    fn buttons_stay_inside_the_band_and_their_group() {
        for (w, h) in [(1400.0, 800.0), (900.0, 600.0)] {
            let content = crate::chrome::shell(Rect::new(0.0, 0.0, w, h), true).content;
            let band = crate::chrome::ribbon_group_band(content);
            for tab in tabs(Workspace::Spreadsheets) {
                let placed = layout(Workspace::Spreadsheets, tab, band, 0.0);
                for item in &placed.buttons {
                    // Wide tabs run past the band and scroll; each button stays
                    // within its own group's columns, and within the band's height.
                    assert!(
                        item.rect.y >= band.y && item.rect.bottom() <= band.bottom(),
                        "{} leaves the band at {w}x{h}",
                        item.button.id
                    );
                    let (_, group) = placed
                        .groups
                        .iter()
                        .find(|(name, _)| *name == item.group)
                        .unwrap();
                    assert!(
                        inside(item.rect, *group),
                        "{} leaves its group",
                        item.button.id
                    );
                }
            }
        }
    }

    #[test]
    fn the_quick_access_toolbar_fits_between_the_menus_and_the_command_bar() {
        // At 900 wide the menus end at x = 460 and the command bar starts at 604.
        let rects = quick_access_rects(604.0 - 8.0, 5.0, 26.0);
        assert_eq!(rects.len(), QUICK_ACCESS.len());
        assert!(rects[0].x >= 460.0, "{:?} runs into the menus", rects[0]);
        assert!(rects.last().unwrap().right() <= 604.0 - 8.0 + 1e-3);
    }
}
