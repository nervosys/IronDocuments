// SPDX-License-Identifier: AGPL-3.0-or-later
//! Driving the live window from a test or an agent.
//!
//! `irondoc-reader --automation [files]` reads one JSON request per line on
//! stdin and writes one JSON response per line on stdout. There is no socket:
//! only the process that started the window can drive it. A request is handled
//! on the window's own thread, between frames, and a click, key or scroll goes
//! through [`App::handle_event`] exactly as one from the mouse or keyboard
//! does. See `docs/implementation/GUI_AUTOMATION.md`.
//!
//! Automation acts as the person at the window, so it can do what a person can,
//! including accepting proposals. It is a test hook, not an agent's way to edit:
//! agents edit through `action`, the CLI or MCP.

use std::collections::VecDeque;
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dewey::backend::test::{RenderOp, TestBackend};
use dewey::event::{HitMap, KeyEvent, KeyEventKind, MouseButton, MouseEvent, MouseEventKind};
use dewey::prelude::*;
use irondoc_reader::chrome::Workspace;
use irondoc_reader::dialogs::FileDialogs;
use irondoc_reader::ontology::{Binding, CHROME_COMMANDS};
use irondoc_reader::ribbon;
use serde_json::{Value, json};

use super::{App, Msg};

/// How many window events are kept for the `events` request.
const LOG_LIMIT: usize = 200;
/// How long `wait` waits for background work before giving up.
const WAIT_LIMIT: Duration = Duration::from_secs(60);

/// Answers for the file dialogs, queued by the `dialog` request. A dialog with
/// no queued answer is cancelled, so an automated run never blocks on one.
#[derive(Default, Clone)]
pub(super) struct QueuedDialogs(Arc<Mutex<VecDeque<PathBuf>>>);

impl FileDialogs for QueuedDialogs {
    fn pick_open(&mut self) -> Option<PathBuf> {
        self.0.lock().ok()?.pop_front()
    }

    fn pick_save(&mut self, _suggested_name: &str, _extension: &str) -> Option<PathBuf> {
        self.0.lock().ok()?.pop_front()
    }
}

pub(super) struct Automation {
    requests: Receiver<String>,
    dialogs: QueuedDialogs,
    /// A `wait` request not met yet, and when it gives up.
    waiting: Option<(Value, Instant)>,
}

impl Automation {
    /// Read requests from stdin on a thread of its own. The end of input closes
    /// the window, so a test that dies does not leave one behind.
    pub(super) fn from_stdin(dialogs: QueuedDialogs) -> Automation {
        let (send, requests) = channel();
        std::thread::spawn(move || {
            for line in std::io::stdin().lock().lines() {
                let Ok(line) = line else { break };
                if send.send(line).is_err() {
                    return;
                }
            }
            let _ = send.send(r#"{"op":"quit"}"#.to_string());
        });
        Automation {
            requests,
            dialogs,
            waiting: None,
        }
    }
}

fn reply(id: Value, mut body: Value) {
    body["id"] = id;
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{body}");
    let _ = out.flush();
}

fn key_code(name: &str) -> Option<KeyCode> {
    let mut chars = name.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return Some(KeyCode::Char(c));
    }
    Some(match name {
        "Enter" => KeyCode::Enter,
        "Esc" => KeyCode::Esc,
        "Tab" => KeyCode::Tab,
        "Space" => KeyCode::Char(' '),
        "Backspace" => KeyCode::Backspace,
        "Delete" => KeyCode::Delete,
        "Up" => KeyCode::Up,
        "Down" => KeyCode::Down,
        "Left" => KeyCode::Left,
        "Right" => KeyCode::Right,
        "Home" => KeyCode::Home,
        "End" => KeyCode::End,
        "PageUp" => KeyCode::PageUp,
        "PageDown" => KeyCode::PageDown,
        _ => KeyCode::F(name.strip_prefix('F')?.parse().ok()?),
    })
}

impl App {
    /// Keep a record of what the window received and what the app made of it,
    /// so a test can tell input that never arrived from input that was ignored.
    pub(super) fn log_input(&self, event: &Event, message: Option<&Msg>) {
        if matches!(event, Event::Tick)
            || matches!(event, Event::Mouse(mouse) if matches!(mouse.kind, MouseEventKind::Move))
        {
            return;
        }
        let mut log = self.input_log.borrow_mut();
        if log.len() == LOG_LIMIT {
            log.pop_front();
        }
        log.push_back(json!({
            "source": if self.injecting.get() { "automation" } else { "window" },
            "event": format!("{event:?}"),
            "message": message.map(|message| format!("{message:?}")),
        }));
    }

    /// Handle one waiting request. Called on every tick, one request at a time,
    /// so the window redraws between them.
    pub(super) fn pump_automation(&mut self) -> Command<Msg> {
        let Some(mut automation) = self.automation.take() else {
            return Command::None;
        };
        let mut command = Command::None;
        if let Some((request, deadline)) = automation.waiting.take() {
            if !self.wait_met(&request) && Instant::now() < deadline {
                automation.waiting = Some((request, deadline));
            } else {
                let (body, _) = self.automate(&request);
                reply(request["id"].clone(), body);
            }
        } else if self.drawn.get()
            && let Ok(line) = automation.requests.try_recv()
        {
            match serde_json::from_str::<Value>(&line) {
                Err(error) => reply(Value::Null, json!({"error": format!("not JSON: {error}")})),
                Ok(request) => {
                    let id = request["id"].clone();
                    match request["op"].as_str() {
                        Some("wait") => {
                            let limit = request["timeout_ms"]
                                .as_u64()
                                .map_or(WAIT_LIMIT, |ms| Duration::from_millis(ms).min(WAIT_LIMIT));
                            automation.waiting = Some((request, Instant::now() + limit));
                        }
                        Some("dialog") => match request["path"].as_str() {
                            Some(path) => {
                                if let Ok(mut queue) = automation.dialogs.0.lock() {
                                    queue.push_back(PathBuf::from(path));
                                }
                                reply(id, json!({"queued": path}));
                            }
                            None => reply(id, json!({"error": "dialog requires path"})),
                        },
                        _ => {
                            let (body, wanted) = self.automate(&request);
                            command = wanted;
                            reply(id, body);
                        }
                    }
                }
            }
        }
        self.automation = Some(automation);
        command
    }

    pub(super) fn is_busy(&self) -> bool {
        self.tabs.iter().any(|tab| tab.is_busy())
    }

    /// Send one event as the window would, and report what it became.
    fn inject(&mut self, event: Event, commands: &mut Vec<Command<Msg>>) -> Option<String> {
        self.injecting.set(true);
        let message = self.handle_event(event);
        let named = message.as_ref().map(|message| format!("{message:?}"));
        if let Some(message) = message {
            let command = self.update(message);
            if !matches!(command, Command::None) {
                commands.push(command);
            }
        }
        self.injecting.set(false);
        named
    }

    /// The controls drawn in the last frame, topmost last, each named by the
    /// message it sends.
    fn controls(&self) -> Vec<(String, Rect)> {
        let mut controls: Vec<(String, Rect)> = Vec::new();
        for (rect, message) in self.buttons.borrow().iter() {
            let name = format!("{message:?}");
            controls.retain(|(existing, _)| *existing != name);
            controls.push((name, *rect));
        }
        controls
    }

    /// Why a control would change nothing: a ribbon button not built yet.
    fn disabled_reason(name: &str) -> Option<&'static str> {
        let id = name.strip_prefix("Run(\"")?.strip_suffix("\")")?;
        match ribbon::find_button(id)?.binding {
            Binding::Planned { reason, .. } => Some(reason),
            _ => None,
        }
    }

    /// Whether what a `wait` asks for holds: no tab working, every field of
    /// `expect` equal in the state, and the status line containing `status`.
    fn wait_met(&self, request: &Value) -> bool {
        if self.is_busy() {
            return false;
        }
        let state = self.automation_state();
        request["expect"]
            .as_object()
            .into_iter()
            .flatten()
            .all(|(key, value)| state.get(key) == Some(value))
            && request["status"]
                .as_str()
                .is_none_or(|part| self.status.contains(part))
    }

    /// The text of the next frame, drawn off screen at the window's size.
    fn drawn_text(&self) -> Vec<Value> {
        let area = self.last_area.get();
        let mut backend = TestBackend::new(area.width, area.height);
        let mut hits = HitMap::new();
        self.view(&mut Frame::new(area, &mut hits, &mut backend));
        backend
            .ops()
            .iter()
            .filter_map(|op| match op {
                RenderOp::Text { position, text, .. } => {
                    Some(json!({"text": text, "at": [position.x, position.y]}))
                }
                _ => None,
            })
            .collect()
    }

    /// Every operation the registry declares, with the controls that send it,
    /// so a suite can check the window against it in both directions.
    fn declared_operations(&self) -> Vec<Value> {
        let binding = |binding: Binding| match binding {
            Binding::Action(action) => json!({"action": action}),
            Binding::GuiOnly(reason) => json!({"gui_only": reason}),
            Binding::Planned { action, reason } => json!({"planned": action, "reason": reason}),
        };
        let sends = |id: &str| self.command_msg(id).map(|message| format!("{message:?}"));
        let mut operations = Vec::new();
        for workspace in Workspace::ALL {
            for (index, tab) in ribbon::tabs(workspace).iter().enumerate() {
                for button in ribbon::groups(workspace, tab)
                    .iter()
                    .flat_map(|group| group.buttons)
                {
                    let mut controls = vec![format!("{:?}", Msg::Run(button.id))];
                    controls.extend(sends(button.id));
                    operations.push(json!({
                        "operation": button.id,
                        "label": button.label,
                        "workspace": format!("{workspace:?}"),
                        "ribbon_tab": index,
                        "binding": binding(button.binding),
                        "controls": controls,
                    }));
                }
            }
        }
        for command in CHROME_COMMANDS {
            let mut controls = vec![format!("{:?}", Msg::Run(command.id))];
            controls.extend(sends(command.id));
            operations.push(json!({
                "operation": command.id,
                "label": command.label,
                "menu": command.menu,
                "binding": binding(command.binding),
                "controls": controls,
            }));
        }
        operations
    }

    pub(super) fn automation_state(&self) -> Value {
        let tab = self.tabs.active();
        let session = tab.and_then(|tab| tab.session());
        let area = self.last_area.get();
        json!({
            "status": self.status,
            "tabs": self.tabs.iter().map(|tab| json!({
                "title": tab.session().map(|session| session.display_title()),
                "busy": tab.is_busy(),
                "dirty": tab.session().is_some_and(|session| session.is_dirty()),
            })).collect::<Vec<_>>(),
            "active_tab": self.tabs.active_index(),
            "pane": format!("{:?}", self.pane),
            "side_panel": format!("{:?}", self.side_panel),
            "workspace": format!("{:?}", self.workspace),
            "ribbon_tab": self.ribbon_tab,
            "ribbon_scroll": self.ribbon_scroll,
            "ribbon_peek": self.ribbon_peek,
            "inspector_open": self.inspector_open,
            "open_menu": self.open_menu,
            "mode": format!("{:?}", self.mode),
            "zoom": session.map(|session| session.zoom()),
            "zoom_mode": session.map(|session| session.zoom_mode().as_str()),
            "page_scroll": tab.map(|tab| tab.page_scroll.get()),
            "confirm_close": self.confirm_close.is_some(),
            "page": session.map(|session| session.page()),
            "pages": session.map(|session| session.page_count()),
            "selected": self.selected(),
            "selected_node": self.selected_node(),
            "selected_within": self.selected_within(),
            "worksheet": tab.map(|tab| tab.worksheet),
            "cell": self.active_cell().map(|(_, row, column)| [row, column]),
            "first_visible": tab.map(|tab| [tab.origin.get().0, tab.origin.get().1]),
            "editing": self.draft.is_some(),
            "presenting": self.presenting,
            "palette_open": self.command_palette.is_some(),
            "busy": self.is_busy(),
            "window": [area.width, area.height],
        })
    }

    /// Answer one request. `wait` and `dialog` are answered by the pump.
    pub(super) fn automate(&mut self, request: &Value) -> (Value, Command<Msg>) {
        let mut commands = Vec::new();
        let number = |name: &str| request[name].as_f64().map(|value| value as f32);
        let body = match request["op"].as_str() {
            Some("state") => self.automation_state(),
            Some("wait") if self.wait_met(request) => self.automation_state(),
            Some("wait") => json!({"error": "wait not met", "state": self.automation_state()}),
            Some("ontology") => json!({"operations": self.declared_operations()}),
            Some("text") => json!({"text": self.drawn_text()}),
            Some("controls") => json!({
                "controls": self.controls().into_iter().map(|(name, rect)| {
                    let why = Self::disabled_reason(&name);
                    json!({
                        "control": name,
                        "rect": [rect.x, rect.y, rect.width, rect.height],
                        "enabled": why.is_none(),
                        "disabled_reason": why,
                    })
                }).collect::<Vec<_>>(),
            }),
            Some("events") => json!({"events": self.input_log.borrow().iter().collect::<Vec<_>>()}),
            Some("click") => {
                let target = match (request["control"].as_str(), number("x"), number("y")) {
                    (Some(name), _, _) => match self
                        .controls()
                        .into_iter()
                        .find(|(drawn, _)| drawn == name)
                    {
                        Some((_, rect)) => Ok((
                            Position::new(rect.x + rect.width / 2.0, rect.y + rect.height / 2.0),
                            Some(name.to_string()),
                        )),
                        None => Err(format!("no control {name} is drawn; ask for controls")),
                    },
                    (None, Some(x), Some(y)) => Ok((Position::new(x, y), None)),
                    _ => Err("click requires control, or x and y".to_string()),
                };
                match target {
                    Err(error) => json!({"error": error}),
                    Ok((position, wanted)) => {
                        let top = self
                            .buttons
                            .borrow()
                            .iter()
                            .rev()
                            .find(|(rect, _)| rect.contains(position))
                            .map(|(_, message)| format!("{message:?}"));
                        match (&wanted, &top) {
                            (Some(wanted), Some(top)) if wanted != top => {
                                json!({"error": format!("{wanted} is covered by {top}")})
                            }
                            _ => {
                                let mouse = |kind| {
                                    Event::Mouse(MouseEvent {
                                        kind,
                                        position,
                                        modifiers: KeyModifiers::empty(),
                                    })
                                };
                                let sent = self.inject(
                                    mouse(MouseEventKind::Click(MouseButton::Left)),
                                    &mut commands,
                                );
                                self.inject(
                                    mouse(MouseEventKind::Release(MouseButton::Left)),
                                    &mut commands,
                                );
                                json!({"sent": sent, "status": self.status})
                            }
                        }
                    }
                }
            }
            // Press on a control, move by dx, dy pixels and release.
            Some("drag") => {
                let found = request["control"]
                    .as_str()
                    .and_then(|name| self.controls().into_iter().find(|(drawn, _)| drawn == name));
                match (found, number("dx"), number("dy")) {
                    (Some((_, rect)), Some(dx), Some(dy)) => {
                        let start =
                            Position::new(rect.x + rect.width / 2.0, rect.y + rect.height / 2.0);
                        let end = Position::new(start.x + dx, start.y + dy);
                        let mouse = |kind, position| {
                            Event::Mouse(MouseEvent {
                                kind,
                                position,
                                modifiers: KeyModifiers::empty(),
                            })
                        };
                        let sent = self.inject(
                            mouse(MouseEventKind::Click(MouseButton::Left), start),
                            &mut commands,
                        );
                        self.inject(mouse(MouseEventKind::Move, end), &mut commands);
                        self.inject(
                            mouse(MouseEventKind::Release(MouseButton::Left), end),
                            &mut commands,
                        );
                        json!({"sent": sent, "status": self.status})
                    }
                    _ => json!({"error": "drag requires a drawn control, dx and dy"}),
                }
            }
            Some("key") => match request["key"].as_str().and_then(key_code) {
                None => json!({"error": "key requires a key such as \"a\", \"Enter\" or \"F5\""}),
                Some(code) => {
                    let mut modifiers = KeyModifiers::empty();
                    for name in request["modifiers"].as_array().into_iter().flatten() {
                        match name.as_str() {
                            Some("ctrl") => modifiers |= KeyModifiers::CONTROL,
                            Some("shift") => modifiers |= KeyModifiers::SHIFT,
                            Some("alt") => modifiers |= KeyModifiers::ALT,
                            _ => {}
                        }
                    }
                    let sent = self.inject(
                        Event::Key(KeyEvent {
                            code,
                            modifiers,
                            kind: KeyEventKind::Press,
                        }),
                        &mut commands,
                    );
                    json!({"sent": sent, "status": self.status})
                }
            },
            Some("type") => match request["text"].as_str() {
                None => json!({"error": "type requires text"}),
                Some(text) => {
                    let sent = self.inject(Event::TextInput(text.to_string()), &mut commands);
                    json!({"sent": sent, "status": self.status})
                }
            },
            Some("scroll") => match (number("x"), number("y"), number("dy")) {
                (Some(x), Some(y), Some(delta_y)) => {
                    let position = Position::new(x, y);
                    let mouse = |kind| {
                        Event::Mouse(MouseEvent {
                            kind,
                            position,
                            modifiers: KeyModifiers::empty(),
                        })
                    };
                    self.inject(mouse(MouseEventKind::Move), &mut commands);
                    let sent = self.inject(
                        mouse(MouseEventKind::Scroll {
                            delta_x: 0.0,
                            delta_y,
                        }),
                        &mut commands,
                    );
                    json!({"sent": sent})
                }
                _ => json!({"error": "scroll requires x, y and dy"}),
            },
            Some("action") => match request["action"].as_str() {
                None => json!({"error": "action requires action"}),
                Some(action) => {
                    let params = request.get("params").cloned().unwrap_or_else(|| json!({}));
                    json!({"result": self.execute_action("automation", action, &params)})
                }
            },
            Some("quit") => {
                commands.push(Command::Quit);
                json!({"quitting": true})
            }
            _ => {
                json!({"error": "op must be state, controls, ontology, text, events, click, key, type, scroll, action, dialog, wait or quit"})
            }
        };
        let command = match commands.len() {
            0 => Command::None,
            1 => commands.remove(0),
            _ => Command::Batch(commands),
        };
        (body, command)
    }
}
