// SPDX-License-Identifier: AGPL-3.0-or-later
//! Slide frames in the window: pick one, move or resize it by dragging or with
//! the arrow keys, add a text box, edit its words and delete it. Every change is
//! one `execute_transaction` as the person, the command an agent proposes, so
//! each is one undo step.
use super::{App, Msg, canvas};
use dewey::event::{KeyCode, KeyModifiers};
use dewey::prelude::*;
use irondocuments::adf::oplog::OpId;
use irondocuments::command;
use irondocuments::doc::{Block, Frame as SlideFrame};

/// Points a frame moves or grows per arrow press.
const NUDGE: f64 = 8.0;
/// The smallest size dragging or the arrows will leave a frame.
const SMALLEST: f64 = 8.0;
/// Side of the resize handle, in pixels.
const HANDLE: f32 = 12.0;
/// A pointer that moved less than this many pixels was a click.
const SLOP: f32 = 3.0;

/// The frame picked on a slide: the slide's identity and the frame's place among
/// that slide's frames, so a new text box can be picked before it has an id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Pick {
    slide: u32,
    index: usize,
}

/// A drag under way on the picked frame.
#[derive(Debug, Clone, Copy)]
pub(super) struct Grab {
    resize: bool,
    from: Position,
}

/// `frame` after being dragged by `(dx, dy)` points.
fn dragged(frame: &SlideFrame, resize: bool, dx: f64, dy: f64) -> [f64; 4] {
    let half = |value: f64| (value * 2.0).round() / 2.0;
    if resize {
        [
            frame.x,
            frame.y,
            half(frame.width + dx).max(SMALLEST),
            half(frame.height + dy).max(SMALLEST),
        ]
    } else {
        [
            half(frame.x + dx),
            half(frame.y + dy),
            frame.width,
            frame.height,
        ]
    }
}

fn screen_rect(transform: canvas::Transform, [x, y, width, height]: [f64; 4]) -> Rect {
    let scale = transform.scale;
    Rect::new(
        transform.origin.x + x as f32 * scale,
        transform.origin.y + y as f32 * scale,
        width as f32 * scale,
        height as f32 * scale,
    )
}

fn outline(frame: &mut Frame<'_>, rect: Rect, colour: Color, width: f32) {
    let corners = [
        Position::new(rect.x, rect.y),
        Position::new(rect.right(), rect.y),
        Position::new(rect.right(), rect.bottom()),
        Position::new(rect.x, rect.bottom()),
    ];
    for index in 0..4 {
        frame
            .painter()
            .line(corners[index], corners[(index + 1) % 4], colour, width);
    }
}

/// The paragraphs of a text box as lines, if editing them as plain lines would
/// lose nothing.
pub(super) fn plain_lines(frame: &SlideFrame) -> Option<String> {
    let mut lines = Vec::new();
    for block in &frame.blocks {
        let Block::Paragraph {
            content,
            align,
            indent,
        } = block
        else {
            return None;
        };
        if *align != irondocuments::doc::Align::Left || *indent != 0.0 {
            return None;
        }
        match content.as_slice() {
            [] => lines.push(String::new()),
            [irondocuments::doc::Inline::Run(run)]
                if serde_json::to_value(&run.style).ok()
                    == serde_json::to_value(irondocuments::doc::TextStyle::default()).ok() =>
            {
                lines.push(run.text.clone());
            }
            _ => return None,
        }
    }
    Some(lines.join("\n"))
}

impl App {
    /// The frames of the slide on screen, with the slide's identity. Empty for
    /// anything that is not a deck.
    pub(super) fn slide_frames(&self) -> Option<(u32, Vec<(OpId, SlideFrame)>)> {
        let session = self.session()?;
        let slides = session.slides();
        let slide = slides.get(session.page().saturating_sub(1))?;
        Some((slide.id, session.frames(slide.id)))
    }

    /// The picked frame, if the pick still names one on the slide on screen.
    pub(super) fn picked_frame(&self) -> Option<(OpId, SlideFrame)> {
        let pick = self.pick?;
        let (slide, mut frames) = self.slide_frames()?;
        (slide == pick.slide && pick.index < frames.len()).then(|| frames.swap_remove(pick.index))
    }

    /// Outline each frame of the slide and register it, and the picked frame's
    /// resize handle, for the pointer.
    pub(super) fn view_frames(
        &self,
        transform: canvas::Transform,
        area: Rect,
        frame: &mut Frame<'_>,
    ) {
        self.page_transform.set(Some(transform));
        let Some((slide, frames)) = self.slide_frames() else {
            return;
        };
        let palette = self.palette();
        let mut order: Vec<usize> = (0..frames.len()).collect();
        // Higher `z` is registered later, so the pointer finds it first.
        order.sort_by_key(|&index| frames[index].1.z);
        for index in order {
            let held = &frames[index].1;
            let rect = screen_rect(transform, [held.x, held.y, held.width, held.height]);
            let Some(visible) = rect.intersection(&area) else {
                continue;
            };
            let picked = self.pick == Some(Pick { slide, index });
            let (colour, width) = if picked {
                (palette.accent, 2.0)
            } else {
                (palette.border, 1.0)
            };
            frame.painter().push_clip(area);
            outline(frame, rect, colour, width);
            self.buttons
                .borrow_mut()
                .push((visible, Msg::PickFrame(index)));
            if picked {
                let handle = Rect::new(
                    rect.right() - HANDLE / 2.0,
                    rect.bottom() - HANDLE / 2.0,
                    HANDLE,
                    HANDLE,
                );
                frame.painter().fill_rect(handle, palette.accent, 2.0);
                if let Some(visible) = handle.intersection(&area) {
                    self.buttons
                        .borrow_mut()
                        .push((visible, Msg::SizeFrame(index)));
                }
                if let (Some(grab), Some(at), Some(transform)) =
                    (self.grab, self.pointer, self.page_transform.get())
                {
                    let scale = f64::from(transform.scale);
                    let moved = dragged(
                        held,
                        grab.resize,
                        f64::from(at.x - grab.from.x) / scale,
                        f64::from(at.y - grab.from.y) / scale,
                    );
                    outline(frame, screen_rect(transform, moved), palette.accent, 1.0);
                }
            }
            frame.painter().pop_clip();
        }
    }

    pub(super) fn grab_frame(&mut self, index: usize, resize: bool, from: Position) {
        let Some((slide, frames)) = self.slide_frames() else {
            return;
        };
        if index >= frames.len() {
            return;
        }
        self.pick = Some(Pick { slide, index });
        self.grab = Some(Grab { resize, from });
        self.status =
            "Frame picked. Drag or use the arrows to move it, Shift to resize, Enter to edit."
                .into();
    }

    pub(super) fn drop_frame(&mut self, at: Position) {
        let Some(grab) = self.grab.take() else { return };
        let (dx, dy) = (at.x - grab.from.x, at.y - grab.from.y);
        if dx.abs() < SLOP && dy.abs() < SLOP {
            return;
        }
        let (Some((id, held)), Some(transform)) = (self.picked_frame(), self.page_transform.get())
        else {
            return;
        };
        let scale = f64::from(transform.scale);
        let place = dragged(
            &held,
            grab.resize,
            f64::from(dx) / scale,
            f64::from(dy) / scale,
        );
        self.place_frame(id, place, if grab.resize { "Resized" } else { "Moved" });
    }

    pub(super) fn unpick_frame(&mut self) {
        self.pick = None;
        self.grab = None;
    }

    /// Move or, with `resize`, grow the picked frame by one step each way.
    pub(super) fn nudge_frame(&mut self, resize: bool, right: i8, down: i8) {
        let Some((id, held)) = self.picked_frame() else {
            return;
        };
        let place = dragged(
            &held,
            resize,
            f64::from(right) * NUDGE,
            f64::from(down) * NUDGE,
        );
        self.place_frame(id, place, if resize { "Resized" } else { "Moved" });
    }

    fn place_frame(&mut self, id: OpId, [x, y, width, height]: [f64; 4], verb: &str) {
        self.frame_command(
            serde_json::json!({"command": "place_frame", "target": id, "x": x, "y": y, "width": width, "height": height}),
            format!("{verb} the frame to {x}, {y}, {width} by {height}. Undo reverts it."),
        );
    }

    fn frame_command(&mut self, command: serde_json::Value, done: String) {
        let Some(base) = self
            .session()
            .map(|session| serde_json::json!(command::revision(session.log())))
        else {
            return;
        };
        self.workbook_transaction(base, serde_json::json!([command]), done);
    }

    pub(super) fn delete_frame(&mut self) {
        let Some((id, _)) = self.picked_frame() else {
            return;
        };
        self.unpick_frame();
        self.frame_command(
            serde_json::json!({"command": "delete_block", "target": id}),
            "Deleted the frame. Undo brings it back.".into(),
        );
    }

    /// Put a new text box in the middle of the slide on screen and pick it.
    pub(super) fn add_text_box(&mut self) {
        let Some((slide, frames)) = self.slide_frames() else {
            self.status = "Open a slide deck first.".into();
            return;
        };
        let Some(session) = self.session() else {
            return;
        };
        let Ok(page) = session.display_list() else {
            return;
        };
        let (width, height) = (page.width, page.height);
        // After the slide's last block, so the box reads after what is there.
        let after = session
            .editable_blocks(slide)
            .and_then(|blocks| blocks.last().map(|(id, _)| *id));
        // Each further box steps down, so it does not hide the one before.
        let step = frames.len() as f64 * 16.0;
        let block = serde_json::json!({
            "block": "frame",
            "x": (width * 0.25).round() + step,
            "y": (height * 0.4).round() + step,
            "width": (width * 0.5).round(),
            "height": 48,
            "z": frames.len(),
            "blocks": [Block::paragraph("Text")],
        });
        self.pick = Some(Pick {
            slide,
            index: frames.len(),
        });
        self.frame_command(
            serde_json::json!({"command": "insert_block", "after": after, "section": slide, "block": block}),
            "Added a text box. Press Enter to edit its words.".into(),
        );
    }

    /// What a key means while a frame is picked.
    pub(super) fn frame_key(&self, code: KeyCode, modifiers: KeyModifiers) -> Option<Msg> {
        if modifiers.contains(KeyModifiers::CONTROL)
            || modifiers.contains(KeyModifiers::ALT)
            || self.picked_frame().is_none()
        {
            return None;
        }
        let resize = modifiers.contains(KeyModifiers::SHIFT);
        let step = |right, down| Some(Msg::NudgeFrame(resize, right, down));
        match code {
            KeyCode::Left => step(-1, 0),
            KeyCode::Right => step(1, 0),
            KeyCode::Up => step(0, -1),
            KeyCode::Down => step(0, 1),
            KeyCode::Delete => Some(Msg::DeleteFrame),
            KeyCode::Enter => Some(Msg::EditFrame),
            KeyCode::Esc => Some(Msg::UnpickFrame),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dragging_moves_or_resizes_in_half_points_and_never_to_nothing() {
        let frame = SlideFrame {
            x: 10.0,
            y: 20.0,
            width: 100.0,
            height: 40.0,
            z: 0,
            blocks: Vec::new(),
        };
        assert_eq!(dragged(&frame, false, 5.2, -1.3), [15.0, 18.5, 100.0, 40.0]);
        assert_eq!(
            dragged(&frame, true, -500.0, 3.0),
            [10.0, 20.0, SMALLEST, 43.0]
        );
    }
}
