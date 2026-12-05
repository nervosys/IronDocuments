// SPDX-License-Identifier: AGPL-3.0-or-later
//! The desktop event loop. Dewey still paints the reader and supplies its UI
//! nodes. Owning the eframe boundary lets the reader publish those nodes.

use std::time::{Duration, Instant};

use dewey::backend::egui_backend::EguiPainter;
use dewey::event::{
    HitMap, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use dewey::prelude::{Command, Event, Frame, KeyCode, Model, Position, Rect};
use eframe::egui;

use super::{App, Msg, desktop_accessibility::Accessibility};

const TICK_RATE: Duration = Duration::from_millis(32);

pub(super) fn run(app: App) -> Result<(), eframe::Error> {
    let title = app.title().to_owned();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1400.0, 800.0]),
        ..Default::default()
    };
    eframe::run_native(
        &title,
        options,
        Box::new(move |_| {
            Ok(Box::new(Host {
                app,
                hits: HitMap::new(),
                accessibility: Accessibility::default(),
                last_tick: Instant::now(),
                quitting: false,
            }))
        }),
    )
}

struct Host {
    app: App,
    hits: HitMap,
    accessibility: Accessibility,
    last_tick: Instant,
    quitting: bool,
}

impl Host {
    fn command(&mut self, command: Command<Msg>) {
        match command {
            Command::None => {}
            Command::Quit => self.quitting = true,
            Command::Batch(commands) => {
                for command in commands {
                    self.command(command);
                }
            }
            Command::Message(message) => {
                let command = self.app.update(message);
                self.command(command);
            }
            _ => unreachable!("the desktop reader performs its effects through its own backend"),
        }
    }

    fn event(&mut self, event: Event) {
        if let Some(message) = self.app.handle_event(event) {
            let command = self.app.update(message);
            self.command(command);
        }
    }
}

impl eframe::App for Host {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        if self.quitting {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        let (events, close) =
            ctx.input(|input| (input.events.clone(), input.viewport().close_requested()));
        for event in events {
            if let egui::Event::AccessKitActionRequest(request) = &event {
                let command = self.accessibility.request(&mut self.app, request);
                self.command(command);
            } else if let Some(event) = translate(event) {
                self.event(event);
            }
        }
        if close {
            self.event(Event::CloseRequested);
        }
        if self.last_tick.elapsed() >= TICK_RATE {
            self.last_tick = Instant::now();
            self.event(Event::Tick);
        }
        if self.quitting {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }

        self.hits.clear();
        let area = ctx.available_rect();
        let area = Rect::new(area.min.x, area.min.y, area.width(), area.height());
        egui::CentralPanel::default().show(ctx, |ui| {
            let mut painter = EguiPainter::new(ctx);
            let mut frame = Frame::new(area, &mut self.hits, &mut painter);
            self.app.view(&mut frame);
            self.accessibility
                .publish(ui, &self.app, frame.take_nodes());
        });
        ctx.request_repaint_after(TICK_RATE);
    }
}

fn modifiers(raw: egui::Modifiers) -> KeyModifiers {
    let mut modifiers = KeyModifiers::empty();
    if raw.shift {
        modifiers |= KeyModifiers::SHIFT;
    }
    if raw.ctrl || raw.command {
        modifiers |= KeyModifiers::CONTROL;
    }
    if raw.alt {
        modifiers |= KeyModifiers::ALT;
    }
    modifiers
}

fn translate(event: egui::Event) -> Option<Event> {
    let mouse = |kind, position, modifiers| {
        Event::Mouse(MouseEvent {
            kind,
            position,
            modifiers,
        })
    };
    Some(match event {
        egui::Event::Key {
            key,
            pressed,
            modifiers: keys,
            ..
        } => Event::Key(KeyEvent {
            code: key_code(key)?,
            kind: if pressed {
                KeyEventKind::Press
            } else {
                KeyEventKind::Release
            },
            modifiers: modifiers(keys),
        }),
        egui::Event::Text(text) => Event::TextInput(text),
        egui::Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: keys,
        } => {
            let button = match button {
                egui::PointerButton::Secondary => MouseButton::Right,
                egui::PointerButton::Middle => MouseButton::Middle,
                _ => MouseButton::Left,
            };
            let kind = if pressed {
                MouseEventKind::Click(button)
            } else {
                MouseEventKind::Release(button)
            };
            mouse(kind, Position::new(pos.x, pos.y), modifiers(keys))
        }
        egui::Event::PointerMoved(pos) => mouse(
            MouseEventKind::Move,
            Position::new(pos.x, pos.y),
            KeyModifiers::empty(),
        ),
        egui::Event::MouseWheel { delta, .. } => mouse(
            MouseEventKind::Scroll {
                delta_x: delta.x,
                delta_y: delta.y,
            },
            Position::ZERO,
            KeyModifiers::empty(),
        ),
        _ => return None,
    })
}

fn key_code(key: egui::Key) -> Option<KeyCode> {
    use egui::Key as E;
    Some(match key {
        E::ArrowUp => KeyCode::Up,
        E::ArrowDown => KeyCode::Down,
        E::ArrowLeft => KeyCode::Left,
        E::ArrowRight => KeyCode::Right,
        E::Escape => KeyCode::Esc,
        E::Tab => KeyCode::Tab,
        E::Backspace => KeyCode::Backspace,
        E::Enter => KeyCode::Enter,
        E::Space => KeyCode::Char(' '),
        E::Insert => KeyCode::Insert,
        E::Delete => KeyCode::Delete,
        E::Home => KeyCode::Home,
        E::End => KeyCode::End,
        E::PageUp => KeyCode::PageUp,
        E::PageDown => KeyCode::PageDown,
        _ => {
            let name = key.name();
            if let [byte] = name.as_bytes()
                && byte.is_ascii_alphanumeric()
            {
                KeyCode::Char(byte.to_ascii_lowercase() as char)
            } else {
                let number = name.strip_prefix('F')?.parse().ok()?;
                if !(1..=12).contains(&number) {
                    return None;
                }
                KeyCode::F(number)
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_input_keeps_shortcut_modifiers_and_release_events() {
        let key = translate(egui::Event::Key {
            key: egui::Key::K,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers {
                command: true,
                shift: true,
                ..Default::default()
            },
        });
        let Some(Event::Key(key)) = key else {
            panic!("keyboard event was lost")
        };
        assert_eq!(key.code, KeyCode::Char('k'));
        assert_eq!(key.kind, KeyEventKind::Press);
        assert_eq!(key.modifiers, KeyModifiers::SHIFT | KeyModifiers::CONTROL);
        assert_eq!(key_code(egui::Key::F12), Some(KeyCode::F(12)));
        let release = translate(egui::Event::PointerButton {
            pos: egui::pos2(10.0, 12.0),
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        let Some(Event::Mouse(release)) = release else {
            panic!("pointer release was lost")
        };
        assert_eq!(release.kind, MouseEventKind::Release(MouseButton::Left));
    }
}
