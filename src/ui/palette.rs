//! The command palette (Ctrl+K).
//!
//! The best discoverability-per-pixel feature in the program: it costs no
//! permanent chrome at all and reaches every tool, every layer and every
//! view command by typing a few letters of its name.

use eframe::egui;

use crate::app::{Action, App};
use crate::search::score;
use crate::tools;

/// One palette entry.
struct Entry {
    label: String,
    hint: String,
    score: i32,
    action: EntryAction,
}

enum EntryAction {
    Act(fn() -> Action),
    SelectTool(&'static str),
    SelectLayer(u64),
    ZoomLayer(u64),
}

/// Draw the palette. Returns an action when the user picks something.
pub fn show(ctx: &egui::Context, app: &mut App) -> Option<Action> {
    if !app.palette_open {
        return None;
    }
    let mut action = None;
    let mut close = false;

    // Collect candidates. Tools first, then layers, then view commands.
    let query = app.palette_query.clone();
    let mut entries: Vec<Entry> = Vec::new();

    for tool in tools::TOOLS {
        let haystack = format!("{} {}", tool.name, tool.category);
        if let Some(s) = score(&query, &haystack) {
            entries.push(Entry {
                label: tool.name.to_string(),
                hint: tool.category.to_string(),
                score: s + if app.tool_available(tool) { 6 } else { -20 },
                action: EntryAction::SelectTool(tool.id),
            });
        }
    }

    for layer in app.layers.iter() {
        if let Some(s) = score(&query, &layer.name) {
            entries.push(Entry {
                label: format!("Zoom to {}", layer.name),
                hint: layer.kind_label(),
                score: s,
                action: EntryAction::ZoomLayer(layer.id),
            });
            entries.push(Entry {
                label: format!("Select {}", layer.name),
                hint: "Layer".into(),
                score: s - 1,
                action: EntryAction::SelectLayer(layer.id),
            });
        }
    }

    type PaletteCommand = (&'static str, &'static str, fn() -> Action);
    const COMMANDS: [PaletteCommand; 13] = [
        ("New project", "File", || Action::NewProject),
        ("Open project", "File", || Action::OpenProject),
        ("Save project", "File", || Action::SaveProject),
        ("Save project as", "File", || Action::SaveProjectAs),
        ("Add raster", "File", || Action::OpenRaster),
        ("Add vector", "File", || Action::OpenVector),
        ("Add layer", "File", || Action::OpenFile),
        ("Zoom to all layers", "View", || Action::ZoomToAll),
        ("Attribute table", "View", || Action::ShowAttributes),
        ("Metadata", "View", || Action::ShowMetadata),
        ("Processing log", "View", || Action::ShowLog),
        ("Console", "Tools", || Action::ShowConsole(None)),
        ("AI assistant", "Tools", || Action::ShowAssistant),
    ];
    for (label, hint, make) in COMMANDS {
        if let Some(s) = score(&query, label) {
            entries.push(Entry {
                label: label.to_string(),
                hint: hint.to_string(),
                score: s,
                action: EntryAction::Act(make),
            });
        }
    }

    entries.sort_by(|a, b| b.score.cmp(&a.score).then(a.label.cmp(&b.label)));
    entries.truncate(14);
    if entries.is_empty() {
        app.palette_selected = 0;
    } else {
        app.palette_selected = app.palette_selected.min(entries.len() - 1);
    }

    // Keys are read before the window so Escape works even while the text
    // field holds focus.
    ctx.input(|i| {
        if i.key_pressed(egui::Key::Escape) {
            close = true;
        }
        if i.key_pressed(egui::Key::ArrowDown) && !entries.is_empty() {
            app.palette_selected = (app.palette_selected + 1) % entries.len();
        }
        if i.key_pressed(egui::Key::ArrowUp) && !entries.is_empty() {
            app.palette_selected = app
                .palette_selected
                .checked_sub(1)
                .unwrap_or(entries.len() - 1);
        }
    });

    let screen = ctx.screen_rect();
    egui::Window::new("Find a command")
        .title_bar(false)
        .resizable(false)
        .collapsible(false)
        .fixed_pos(egui::pos2(
            screen.center().x - 260.0,
            screen.min.y + screen.height() * 0.16,
        ))
        .fixed_size(egui::vec2(520.0, 0.0))
        .show(ctx, |ui| {
            ui.add_space(4.0);
            let field = ui.add(
                egui::TextEdit::singleline(&mut app.palette_query)
                    .hint_text("Type a tool, a layer, or a command…")
                    .desired_width(f32::INFINITY)
                    .font(egui::TextStyle::Heading),
            );
            field.request_focus();

            let submit = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            ui.add_space(4.0);
            ui.separator();

            if entries.is_empty() {
                ui.add_space(6.0);
                ui.weak("Nothing matches.");
                ui.add_space(6.0);
                return;
            }

            for (i, entry) in entries.iter().enumerate() {
                let selected = i == app.palette_selected;
                let row =
                    ui.selectable_label(selected, egui::RichText::new(&entry.label).size(13.5));
                if selected {
                    // Keep the keyboard selection on screen.
                    row.scroll_to_me(None);
                }
                if row.clicked() || (selected && submit) {
                    action = Some(match entry.action {
                        EntryAction::Act(make) => make(),
                        EntryAction::SelectTool(id) => Action::SelectTool(id),
                        EntryAction::SelectLayer(id) => Action::SelectLayer(id),
                        EntryAction::ZoomLayer(id) => Action::ZoomToLayerId(id),
                    });
                    close = true;
                }
                ui.horizontal(|ui| {
                    ui.add_space(8.0);
                    ui.weak(egui::RichText::new(&entry.hint).size(10.0));
                });
            }
            ui.add_space(4.0);
            ui.weak(egui::RichText::new("↑ ↓ to move · Enter to run · Esc to close").size(10.0));
        });

    if close {
        app.palette_open = false;
        app.palette_query.clear();
        app.palette_selected = 0;
    }
    action
}
