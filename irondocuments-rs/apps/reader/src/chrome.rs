// SPDX-License-Identifier: AGPL-3.0-or-later
//! The window's shell: where each region sits, and the workspace rail.
//!
//! The regions are computed in one place so that drawing and hit-testing agree,
//! and so a test can check that they tile the window without overlap at the
//! sizes the app is held to.

use dewey::prelude::{Color, Painter, Position, Rect};

/// Height of the menu bar along the top.
pub const MENU_HEIGHT: f32 = 36.0;
/// Height of the tab strip under the menu bar, one tab per open document.
pub const TAB_HEIGHT: f32 = 30.0;
/// Height of the status bar along the bottom.
pub const STATUS_HEIGHT: f32 = 24.0;
/// Width of the workspace rail on the left.
pub const RAIL_WIDTH: f32 = 48.0;
/// Width of the inspector on the right, when it is open.
pub const INSPECTOR_WIDTH: f32 = 280.0;

/// The rectangles of every region of the window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shell {
    pub menu: Rect,
    /// The row of open-document tabs under the menu bar.
    pub tabs: Rect,
    pub rail: Rect,
    pub content: Rect,
    /// Zero-width when the inspector is closed.
    pub inspector: Rect,
    pub status: Rect,
}

impl Shell {
    /// The regions in drawing order, for partition checks.
    pub fn regions(&self) -> [Rect; 6] {
        [self.menu, self.tabs, self.rail, self.content, self.inspector, self.status]
    }
}

/// Lay out the window. The menu bar and status bar span the full width; the
/// rail, content and inspector share the body between them.
pub fn shell(window: Rect, inspector_open: bool) -> Shell {
    let body_y = window.y + MENU_HEIGHT + TAB_HEIGHT;
    let body_height = (window.height - MENU_HEIGHT - TAB_HEIGHT - STATUS_HEIGHT).max(0.0);
    let inspector_width = if inspector_open {
        // Never more than 40% of the window, so a narrow window keeps its
        // document readable.
        INSPECTOR_WIDTH.min(window.width * 0.4)
    } else {
        0.0
    };
    let content_width = (window.width - RAIL_WIDTH - inspector_width).max(0.0);
    Shell {
        menu: Rect::new(window.x, window.y, window.width, MENU_HEIGHT),
        tabs: Rect::new(window.x, window.y + MENU_HEIGHT, window.width, TAB_HEIGHT),
        rail: Rect::new(window.x, body_y, RAIL_WIDTH, body_height),
        content: Rect::new(
            window.x + RAIL_WIDTH,
            body_y,
            content_width,
            body_height,
        ),
        inspector: Rect::new(
            window.x + window.width - inspector_width,
            body_y,
            inspector_width,
            body_height,
        ),
        status: Rect::new(
            window.x,
            window.y + window.height - STATUS_HEIGHT,
            window.width,
            STATUS_HEIGHT,
        ),
    }
}

/// Side of one workspace button on the rail.
pub const RAIL_BUTTON_SIZE: f32 = 40.0;
/// Distance from one workspace button to the next.
pub const RAIL_BUTTON_STEP: f32 = 52.0;

/// Where the workspace button at `index` sits on the rail. Drawing and
/// hit-testing both take their rectangle from here.
pub fn rail_button(rail: Rect, index: usize) -> Rect {
    Rect::new(
        rail.x + 4.0,
        rail.y + 8.0 + index as f32 * RAIL_BUTTON_STEP,
        RAIL_BUTTON_SIZE,
        RAIL_BUTTON_SIZE,
    )
}

/// Height of the ribbon's tab row. Collapsed, the tab row is the whole ribbon.
pub const RIBBON_TAB_ROW: f32 = 24.0;
/// Height of the group band under the tab row, shown when the ribbon is open.
pub const RIBBON_GROUP_BAND: f32 = 72.0;
/// At or below this body height the ribbon collapses unless it is pinned.
pub const RIBBON_COLLAPSE_HEIGHT: f32 = 540.0;
/// Narrower than this content width the ribbon collapses unless it is pinned.
pub const RIBBON_COLLAPSE_WIDTH: f32 = 700.0;

/// Whether the ribbon's group band is shown by default for a content region.
/// A pure function of the rectangle, so a test can check both held sizes.
pub fn ribbon_expanded(content: Rect, pinned: bool) -> bool {
    pinned || (content.height > RIBBON_COLLAPSE_HEIGHT && content.width >= RIBBON_COLLAPSE_WIDTH)
}

/// Split the content region into the ribbon at its top and the canvas below.
/// The ribbon is the tab row, plus the group band when it is expanded.
pub fn ribbon_band(content: Rect, expanded: bool) -> (Rect, Rect) {
    let wanted = RIBBON_TAB_ROW + if expanded { RIBBON_GROUP_BAND } else { 0.0 };
    let height = wanted.min(content.height.max(0.0));
    let ribbon = Rect::new(content.x, content.y, content.width, height);
    let canvas = Rect::new(
        content.x,
        content.y + height,
        content.width,
        (content.height - height).max(0.0),
    );
    (ribbon, canvas)
}

/// The group band under the tab row. An expanded ribbon draws it in place; a
/// collapsed one draws it over the canvas when its tab is opened.
pub fn ribbon_group_band(content: Rect) -> Rect {
    Rect::new(
        content.x,
        content.y + RIBBON_TAB_ROW,
        content.width,
        RIBBON_GROUP_BAND.min((content.height - RIBBON_TAB_ROW).max(0.0)),
    )
}

/// The four workspaces the app is becoming. Only those the engine has a model
/// for are enabled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Workspace {
    Documents,
    Spreadsheets,
    Notes,
    Slides,
}

impl Workspace {
    pub const ALL: [Workspace; 4] = [
        Workspace::Documents,
        Workspace::Spreadsheets,
        Workspace::Notes,
        Workspace::Slides,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Workspace::Documents => "Documents",
            Workspace::Spreadsheets => "Spreadsheets",
            Workspace::Notes => "Notes",
            Workspace::Slides => "Slides",
        }
    }

    /// The `Session` kind that creates this workspace's files, if the engine
    /// has one. Notes has no notebook model yet.
    pub fn session_kind(self) -> Option<&'static str> {
        match self {
            Workspace::Documents => Some("document"),
            Workspace::Spreadsheets => Some("spreadsheet"),
            Workspace::Slides => Some("presentation"),
            Workspace::Notes => None,
        }
    }

    pub fn available(self) -> bool {
        self.session_kind().is_some()
    }

    /// The command-registry id of this workspace's rail button.
    pub fn command_id(self) -> &'static str {
        match self {
            Workspace::Documents => "ws_documents",
            Workspace::Spreadsheets => "ws_spreadsheets",
            Workspace::Notes => "ws_notes",
            Workspace::Slides => "ws_slides",
        }
    }
}

/// Draw one workspace's glyph inside `area` in a single colour. Monoline, so it
/// stays crisp at any DPI: the glyph is strokes, not a bitmap.
pub fn draw_workspace_icon(painter: &mut dyn Painter, workspace: Workspace, area: Rect, color: Color) {
    let stroke = 1.5;
    // A 20 px glyph centred in the button.
    let glyph = Rect::new(area.x + (area.width - 20.0) / 2.0, area.y + (area.height - 20.0) / 2.0, 20.0, 20.0);
    let (x, y, w, h) = (glyph.x, glyph.y, glyph.width, glyph.height);
    match workspace {
        Workspace::Documents => {
            painter.stroke_rect(glyph, color, stroke, 2.0);
            for i in 1..=3 {
                let ly = y + 5.0 + i as f32 * 3.5;
                painter.line(Position::new(x + 4.0, ly), Position::new(x + w - 4.0, ly), color, stroke);
            }
        }
        Workspace::Spreadsheets => {
            painter.stroke_rect(glyph, color, stroke, 1.0);
            painter.line(Position::new(x, y + h / 2.0), Position::new(x + w, y + h / 2.0), color, stroke);
            painter.line(Position::new(x + w / 2.0, y), Position::new(x + w / 2.0, y + h), color, stroke);
        }
        Workspace::Notes => {
            painter.stroke_rect(glyph, color, stroke, 2.0);
            painter.line(Position::new(x + 5.0, y), Position::new(x + 5.0, y + h), color, stroke);
            painter.line(Position::new(x + 8.0, y + 6.0), Position::new(x + w - 4.0, y + 6.0), color, stroke);
            painter.line(Position::new(x + 8.0, y + 10.0), Position::new(x + w - 4.0, y + 10.0), color, stroke);
        }
        Workspace::Slides => {
            let screen = Rect::new(x, y, w, h * 0.7);
            painter.stroke_rect(screen, color, stroke, 2.0);
            let base_y = y + h * 0.7 + 1.0;
            painter.line(Position::new(x + w / 2.0, base_y), Position::new(x + w / 2.0, y + h), color, stroke);
            painter.line(Position::new(x + 4.0, y + h), Position::new(x + w - 4.0, y + h), color, stroke);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn overlaps(a: Rect, b: Rect) -> bool {
        if a.width <= 0.0 || a.height <= 0.0 || b.width <= 0.0 || b.height <= 0.0 {
            return false;
        }
        a.x < b.right() && b.x < a.right() && a.y < b.bottom() && b.y < a.bottom()
    }

    fn assert_partitions(window: Rect, inspector_open: bool) {
        let shell = shell(window, inspector_open);
        let regions = shell.regions();
        for (i, a) in regions.iter().enumerate() {
            assert!(a.x >= window.x - 1e-3 && a.y >= window.y - 1e-3, "{a:?} starts outside {window:?}");
            assert!(a.right() <= window.right() + 1e-3, "{a:?} runs past the right edge");
            assert!(a.bottom() <= window.bottom() + 1e-3, "{a:?} runs past the bottom edge");
            for b in regions.iter().skip(i + 1) {
                assert!(!overlaps(*a, *b), "{a:?} overlaps {b:?} at {window:?}");
            }
        }
        let area: f32 = regions.iter().map(|r| r.width.max(0.0) * r.height.max(0.0)).sum();
        let whole = window.width * window.height;
        assert!(
            (area - whole).abs() < 1.0,
            "regions cover {area} of {whole} px at {window:?}"
        );
    }

    #[test]
    fn regions_partition_the_window_at_the_held_sizes() {
        for (w, h) in [(1400.0, 800.0), (900.0, 600.0)] {
            let window = Rect::new(0.0, 0.0, w, h);
            assert_partitions(window, true);
            assert_partitions(window, false);
        }
    }

    #[test]
    fn the_inspector_never_takes_more_than_forty_percent_of_a_narrow_window() {
        let shell = shell(Rect::new(0.0, 0.0, 600.0, 400.0), true);
        assert!(shell.inspector.width <= 240.0 + 1e-3, "{:?}", shell.inspector);
        assert!(shell.content.width > 0.0);
    }

    #[test]
    fn a_closed_inspector_gives_its_width_to_the_content() {
        let open = shell(Rect::new(0.0, 0.0, 1400.0, 800.0), true);
        let closed = shell(Rect::new(0.0, 0.0, 1400.0, 800.0), false);
        assert_eq!(closed.inspector.width, 0.0);
        assert!((closed.content.width - open.content.width - INSPECTOR_WIDTH).abs() < 1e-3);
    }

    fn inside(inner: Rect, outer: Rect) -> bool {
        inner.x >= outer.x - 1e-3
            && inner.y >= outer.y - 1e-3
            && inner.right() <= outer.right() + 1e-3
            && inner.bottom() <= outer.bottom() + 1e-3
    }

    #[test]
    fn ribbon_stays_inside_content_at_both_held_sizes() {
        for (w, h) in [(1400.0, 800.0), (900.0, 600.0)] {
            for inspector_open in [true, false] {
                let content = shell(Rect::new(0.0, 0.0, w, h), inspector_open).content;
                for expanded in [true, false] {
                    let (ribbon, canvas) = ribbon_band(content, expanded);
                    assert!(inside(ribbon, content), "{ribbon:?} leaves {content:?}");
                    assert!(inside(canvas, content), "{canvas:?} leaves {content:?}");
                    let group = ribbon_group_band(content);
                    assert!(inside(group, content), "{group:?} leaves {content:?}");
                }
            }
        }
    }

    #[test]
    fn ribbon_and_canvas_tile_content_without_overlap() {
        for (w, h) in [(1400.0, 800.0), (900.0, 600.0)] {
            for inspector_open in [true, false] {
                let content = shell(Rect::new(0.0, 0.0, w, h), inspector_open).content;
                for expanded in [true, false] {
                    let (ribbon, canvas) = ribbon_band(content, expanded);
                    assert!(
                        (ribbon.height + canvas.height - content.height).abs() < 1e-3,
                        "ribbon {} + canvas {} != content {}",
                        ribbon.height,
                        canvas.height,
                        content.height
                    );
                    assert!((canvas.y - ribbon.bottom()).abs() < 1e-3);
                    assert!(!overlaps(ribbon, canvas));
                }
            }
        }
    }

    #[test]
    fn collapsed_ribbon_is_only_the_tab_row() {
        let content = shell(Rect::new(0.0, 0.0, 900.0, 600.0), true).content;
        let (ribbon, _) = ribbon_band(content, false);
        assert_eq!(ribbon.height, RIBBON_TAB_ROW);
        let (open, _) = ribbon_band(content, true);
        assert_eq!(open.height, RIBBON_TAB_ROW + RIBBON_GROUP_BAND);
    }

    #[test]
    fn the_ribbon_collapses_at_900_by_600_and_opens_at_1400_by_800() {
        let wide = shell(Rect::new(0.0, 0.0, 1400.0, 800.0), true).content;
        assert!(ribbon_expanded(wide, false), "{wide:?}");
        let (ribbon, canvas) = ribbon_band(wide, ribbon_expanded(wide, false));
        assert_eq!(ribbon.height, RIBBON_TAB_ROW + RIBBON_GROUP_BAND);
        assert_eq!(canvas.height, wide.height - 96.0);

        for inspector_open in [true, false] {
            let narrow = shell(Rect::new(0.0, 0.0, 900.0, 600.0), inspector_open).content;
            assert!(!ribbon_expanded(narrow, false), "{narrow:?} opened by default");
            assert!(ribbon_expanded(narrow, true), "a pinned ribbon stays open");
        }
        let narrow = shell(Rect::new(0.0, 0.0, 900.0, 600.0), true).content;
        let (ribbon, _) = ribbon_band(narrow, ribbon_expanded(narrow, false));
        assert_eq!(ribbon.height, RIBBON_TAB_ROW);
    }

    #[test]
    fn only_workspaces_with_a_session_kind_are_enabled() {
        let enabled: Vec<_> = Workspace::ALL.iter().filter(|w| w.available()).collect();
        assert_eq!(
            enabled,
            [&Workspace::Documents, &Workspace::Spreadsheets, &Workspace::Slides]
        );
        assert_eq!(Workspace::Notes.session_kind(), None);
    }
}
