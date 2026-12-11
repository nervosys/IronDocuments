// SPDX-License-Identifier: AGPL-3.0-or-later
//! Publish the Dewey view through eframe's native accessibility provider.

use std::collections::HashMap;

use dewey::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use dewey::prelude::{Command, Event, Model, Position, Rect, SemanticRole, UiNode};
use eframe::egui::{self, accesskit};

use super::{App, CloseChoice, Msg};

#[derive(Default)]
pub(super) struct Accessibility {
    targets: HashMap<accesskit::NodeId, Target>,
    model_focus: Option<egui::Id>,
    drawn_tab: Option<String>,
    drawn_query: Option<String>,
}

struct Target {
    position: Position,
    message: Msg,
}

impl Accessibility {
    pub(super) fn publish(&mut self, ui: &mut egui::Ui, app: &App, nodes: Vec<UiNode>) {
        self.targets.clear();
        self.drawn_tab = app.tabs.active().map(|tab| tab.recovery_id().to_owned());
        self.drawn_query = app
            .command_palette
            .as_ref()
            .map(|palette| palette.query.clone());
        let selected = if app.confirm_close.is_some() {
            Some(Msg::ConfirmClose(CloseChoice::Cancel))
        } else {
            app.command_palette
                .as_ref()
                .map(|palette| Msg::PaletteRun(palette.selected))
        };
        let mut focused = None;
        let mut occurrences = HashMap::<String, usize>::new();
        for node in nodes {
            if !self.publish_node(
                ui,
                app,
                node,
                selected.as_ref(),
                &mut focused,
                &mut occurrences,
            ) {
                break; // The platform hasn't requested an accessibility tree.
            }
        }
        if focused != self.model_focus {
            if let Some(id) = focused {
                ui.memory_mut(|memory| memory.request_focus(id));
            }
            self.model_focus = focused;
        }
    }

    fn publish_node(
        &mut self,
        ui: &mut egui::Ui,
        app: &App,
        node: UiNode,
        selected: Option<&Msg>,
        focused: &mut Option<egui::Id>,
        occurrences: &mut HashMap<String, usize>,
    ) -> bool {
        if let (Some(agent_id), Some(bounds), Some(label)) =
            (&node.agent_id, node.bounds, label(&node))
        {
            let rect = egui::Rect::from_min_size(
                egui::pos2(bounds.x, bounds.y),
                egui::vec2(bounds.width, bounds.height),
            );
            let visible = rect.intersect(ui.ctx().screen_rect());
            if visible.is_positive() && visible.is_finite() {
                let occurrence = occurrences.entry(agent_id.clone()).or_default();
                let id = ui.make_persistent_id(("dewey", agent_id, *occurrence));
                *occurrence += 1;
                let disabled = node.accessibility.disabled == Some(true)
                    || node
                        .state
                        .get("enabled")
                        .and_then(serde_json::Value::as_bool)
                        == Some(false);
                let target = (!disabled
                    && matches!(node.role, SemanticRole::Action | SemanticRole::Tab))
                .then(|| {
                    let rect = Rect::new(bounds.x, bounds.y, bounds.width, bounds.height);
                    let position = Position::new(visible.center().x, visible.center().y);
                    target_at(app, rect, position)
                })
                .flatten();
                let focusable = target.is_some() || (!disabled && node.role == SemanticRole::Input);
                if ui
                    .ctx()
                    .accesskit_node_builder(id, |output| {
                        populate(output, &node, label, visible, disabled);
                        if focusable {
                            output.add_action(accesskit::Action::Focus);
                        }
                        if target.is_some() {
                            output.add_action(accesskit::Action::Click);
                        }
                    })
                    .is_none()
                {
                    return false;
                }
                // This is large enough to focus but doesn't generate a second
                // pointer click. The host handles accessibility requests below.
                if focusable {
                    ui.interact(visible, id, egui::Sense::focusable_noninteractive());
                }
                if agent_id == "edit_draft" {
                    *focused = Some(id);
                }
                if let Some(target) = target {
                    if selected == Some(&target.message) {
                        *focused = Some(id);
                    }
                    self.targets.insert(id.value().into(), target);
                }
            }
        }
        for child in node.children {
            if !self.publish_node(ui, app, child, selected, focused, occurrences) {
                return false;
            }
        }
        true
    }

    pub(super) fn request(
        &self,
        app: &mut App,
        request: &accesskit::ActionRequest,
    ) -> Command<Msg> {
        if self.drawn_tab.as_deref() != app.tabs.active().map(|tab| tab.recovery_id())
            || self.drawn_query.as_deref()
                != app
                    .command_palette
                    .as_ref()
                    .map(|palette| palette.query.as_str())
        {
            return Command::None;
        }
        let Some(target) = self.targets.get(&request.target) else {
            return Command::None;
        };
        match request.action {
            accesskit::Action::Click => {
                let event = |kind| {
                    Event::Mouse(MouseEvent {
                        kind,
                        position: target.position,
                        modifiers: KeyModifiers::empty(),
                    })
                };
                let Some(message) =
                    app.handle_event(event(MouseEventKind::Click(MouseButton::Left)))
                else {
                    return Command::None;
                };
                // The requested control can disappear while an OS action is
                // in transit. Never activate a different control in its place.
                if message != target.message {
                    return Command::None;
                }
                let click = app.update(message);
                match app.handle_event(event(MouseEventKind::Release(MouseButton::Left))) {
                    Some(message) => Command::Batch(vec![click, app.update(message)]),
                    None => click,
                }
            }
            accesskit::Action::Focus => {
                if let (Some(palette), Msg::PaletteRun(index)) =
                    (&app.command_palette, &target.message)
                {
                    return app.update(Msg::PaletteMove(
                        *index as isize - palette.selected as isize,
                    ));
                }
                Command::None
            }
            _ => Command::None,
        }
    }
}

fn label(node: &UiNode) -> Option<&str> {
    node.label
        .as_deref()
        .into_iter()
        .chain(
            ["label", "text", "title", "placeholder"]
                .into_iter()
                .filter_map(|name| node.state.get(name).and_then(serde_json::Value::as_str)),
        )
        .find(|text| !text.trim().is_empty())
}

fn target_at(app: &App, bounds: Rect, position: Position) -> Option<Target> {
    app.buttons
        .borrow()
        .iter()
        .rev()
        .find(|(rect, _)| rect.contains(position))
        .filter(|(rect, _)| *rect == bounds)
        .map(|(_, message)| Target {
            position,
            message: message.clone(),
        })
}

fn populate(
    output: &mut accesskit::Node,
    node: &UiNode,
    label: &str,
    rect: egui::Rect,
    disabled: bool,
) {
    use accesskit::Role;
    let role = match node.role {
        SemanticRole::Action => Role::Button,
        SemanticRole::Input => Role::TextInput,
        SemanticRole::Display => Role::Label,
        SemanticRole::Canvas => {
            if node.accessibility.value_text.is_some() {
                Role::Document
            } else {
                Role::Canvas
            }
        }
        SemanticRole::Tab => Role::Tab,
        SemanticRole::Navigation => Role::Navigation,
        SemanticRole::Selection => Role::ListBox,
        SemanticRole::Scrollable => Role::ScrollView,
        SemanticRole::Progress => Role::ProgressIndicator,
        SemanticRole::Modal => Role::Dialog,
        SemanticRole::Menu => Role::Menu,
        SemanticRole::Toolbar => Role::Toolbar,
        SemanticRole::TreeNode => Role::TreeItem,
        SemanticRole::Media => Role::Image,
        SemanticRole::DataVisualization => Role::Figure,
        _ => Role::Group,
    };
    output.set_role(role);
    output.set_bounds(accesskit::Rect::new(
        rect.min.x.into(),
        rect.min.y.into(),
        rect.max.x.into(),
        rect.max.y.into(),
    ));
    output.set_label(label);
    let info = &node.accessibility;
    if let Some(description) = &info.description {
        output.set_description(description.as_str());
    }
    if let Some(value) = &info.value_text {
        output.set_value(value.as_str());
    }
    if let Some(shortcut) = &info.shortcut {
        output.set_keyboard_shortcut(shortcut.as_str());
    }
    if let Some(expanded) = info.expanded {
        output.set_expanded(expanded);
    }
    // Windows treats a selected button as a selection item instead of an
    // invocable button. Palette focus already identifies the current command.
    if matches!(node.role, SemanticRole::Tab | SemanticRole::TreeNode)
        && let Some(selected) = info.selected
    {
        output.set_selected(selected);
    }
    if disabled {
        output.set_disabled();
    }
    if info.required == Some(true) {
        output.set_required();
    }
    match info.live.as_deref() {
        Some("polite") => output.set_live(accesskit::Live::Polite),
        Some("assertive") => output.set_live(accesskit::Live::Assertive),
        _ if matches!(
            node.agent_id.as_deref(),
            Some("status") | Some("page_position")
        ) =>
        {
            output.set_live(accesskit::Live::Polite);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dewey::backend::test::TestBackend;
    use dewey::event::HitMap;
    use dewey::prelude::Frame;

    fn native_tree(app: &App, bridge: &mut Accessibility) -> accesskit::TreeUpdate {
        let context = egui::Context::default();
        context.enable_accesskit();
        let mut hits = HitMap::new();
        let mut canvas = TestBackend::new(900.0, 600.0);
        let mut frame = Frame::new(Rect::new(0.0, 0.0, 900.0, 600.0), &mut hits, &mut canvas);
        app.view(&mut frame);
        let mut nodes = Some(frame.take_nodes());
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 600.0),
            )),
            ..Default::default()
        };
        context
            .run(input, |context| {
                egui::CentralPanel::default().show(context, |ui| {
                    if let Some(nodes) = nodes.take() {
                        bridge.publish(ui, app, nodes);
                    }
                });
            })
            .platform_output
            .accesskit_update
            .unwrap()
    }

    #[test]
    fn the_native_tree_focuses_the_palette_selection_and_invokes_its_command() {
        let mut app = App::new();
        app.update(Msg::OpenPalette);
        app.update(Msg::PaletteText("reduce_motion".into()));
        let mut bridge = Accessibility::default();
        let tree = native_tree(&app, &mut bridge);
        assert!(tree.nodes.iter().any(|(_, node)| {
            node.role() == accesskit::Role::TextInput && node.label() == Some("Search commands")
        }));
        assert!(
            !tree
                .nodes
                .iter()
                .any(|(_, node)| node.label() == Some("Open"))
        );
        let (selected, button) = tree
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some("Reduce motion"))
            .unwrap();
        assert_eq!(tree.focus, *selected);
        assert!(button.supports_action(accesskit::Action::Click));
        assert_eq!(button.is_selected(), None);
        assert!(!app.reduced_motion);
        bridge.request(
            &mut app,
            &accesskit::ActionRequest {
                action: accesskit::Action::Click,
                target: *selected,
                data: None,
            },
        );
        assert!(app.reduced_motion);
        assert!(app.command_palette.is_none());
    }

    #[test]
    fn a_stale_native_request_cannot_activate_the_replacement_at_its_position() {
        let mut app = App::new();
        let original_mode = app.mode;
        app.update(Msg::OpenPalette);
        app.update(Msg::PaletteText("reduce_motion".into()));
        let mut bridge = Accessibility::default();
        let tree = native_tree(&app, &mut bridge);
        let (target, _) = tree
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some("Reduce motion"))
            .unwrap();
        app.update(Msg::ClosePalette);
        app.update(Msg::OpenPalette);
        app.update(Msg::PaletteText("theme_dark".into()));
        // PaletteRun(0) names a different command before the next repaint.
        bridge.request(
            &mut app,
            &accesskit::ActionRequest {
                action: accesskit::Action::Click,
                target: *target,
                data: None,
            },
        );
        assert_eq!(app.mode, original_mode);
        assert!(!app.reduced_motion);
    }

    #[test]
    fn the_native_tree_exposes_document_page_text_and_polite_status() {
        let mut app = App::new();
        let md = b"# Accessibility Audit\n\nScreen readers can read every line on this page.\n";
        let session = irondoc_reader::session::Session::open(md.to_vec()).unwrap();
        app.open_session(session);
        app.status = "Loaded accessibility document.".into();

        let mut bridge = Accessibility::default();
        let tree = native_tree(&app, &mut bridge);

        let page_node = tree
            .nodes
            .iter()
            .find(|(_, node)| node.role() == accesskit::Role::Document)
            .map(|(_, node)| node)
            .expect("AccessKit tree must expose Document role for rendered page text");
        assert!(
            page_node
                .value()
                .unwrap_or_default()
                .contains("Screen readers can read every line"),
            "page text missing from AccessKit value: {:?}",
            page_node.value()
        );
        assert_eq!(page_node.live(), Some(accesskit::Live::Polite));

        let status_node = tree
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some("Loaded accessibility document."))
            .map(|(_, node)| node)
            .expect("status label must be exposed in AccessKit tree");
        assert_eq!(status_node.live(), Some(accesskit::Live::Polite));
    }
}
