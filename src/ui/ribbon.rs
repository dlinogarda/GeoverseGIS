//! Compact workflow ribbon. Every command has exactly one toolbar home.
use crate::{
    app::{Action, App},
    console::Language,
    tools,
};
use eframe::egui::{self, Color32, Pos2, Rect, Stroke, Vec2};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Home,
    Data,
    Projections,
    Analysis,
    Raster,
    View,
    Assistant,
    Publish,
}
impl Tab {
    pub const ALL: [Tab; 8] = [
        Self::Home,
        Self::Data,
        Self::Projections,
        Self::Analysis,
        Self::Raster,
        Self::View,
        Self::Assistant,
        Self::Publish,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Home => "Home",
            Self::Data => "Data",
            Self::Projections => "Projections",
            Self::Analysis => "Analyze",
            Self::Raster => "Raster",
            Self::View => "View",
            Self::Assistant => "Assistant",
            Self::Publish => "Publish",
        }
    }
}

#[derive(Clone, Copy)]
pub enum Icon {
    New,
    Folder,
    Save,
    ZoomIn,
    ZoomOut,
    Extent,
    Layers,
    Tool,
    Console,
    Assistant,
    Info,
    Export,
}

/// Native vector icons remain legible without an emoji font.
fn paint_icon(painter: &egui::Painter, rect: Rect, icon: Icon, enabled: bool) {
    let c = rect.center();
    let color = if enabled {
        Color32::from_rgb(135, 186, 231)
    } else {
        Color32::from_gray(90)
    };
    let stroke = Stroke::new(1.5_f32, color);
    let point = |x: f32, y: f32| Pos2::new(c.x + x, c.y + y);
    let line = |a, b| painter.line_segment([a, b], stroke);
    match icon {
        Icon::New => {
            painter.rect_stroke(
                Rect::from_center_size(c, Vec2::new(14.0, 18.0)),
                1.0,
                stroke,
                egui::StrokeKind::Inside,
            );
            line(point(-4.0, 0.0), point(4.0, 0.0));
            line(point(0.0, -4.0), point(0.0, 4.0));
        }
        Icon::Folder => {
            painter.rect_filled(
                Rect::from_center_size(point(-4.0, -6.0), Vec2::new(9.0, 5.0)),
                1.0,
                Color32::from_rgb(217, 167, 75),
            );
            painter.rect_filled(
                Rect::from_center_size(point(0.0, 1.0), Vec2::new(21.0, 13.0)),
                2.0,
                if enabled {
                    Color32::from_rgb(211, 159, 67)
                } else {
                    Color32::from_gray(90)
                },
            );
        }
        Icon::Save => {
            painter.rect_filled(Rect::from_center_size(c, Vec2::splat(19.0)), 2.0, color);
            painter.rect_filled(
                Rect::from_center_size(point(0.0, -5.0), Vec2::new(10.0, 6.0)),
                0.0,
                Color32::from_rgb(32, 40, 50),
            );
            painter.rect_filled(
                Rect::from_center_size(point(0.0, 5.0), Vec2::new(11.0, 7.0)),
                0.0,
                Color32::from_gray(220),
            );
        }
        Icon::ZoomIn | Icon::ZoomOut => {
            painter.circle_stroke(point(-2.0, -2.0), 7.0, stroke);
            line(point(3.0, 3.0), point(10.0, 10.0));
            line(point(-6.0, -2.0), point(2.0, -2.0));
            if matches!(icon, Icon::ZoomIn) {
                line(point(-2.0, -6.0), point(-2.0, 2.0));
            }
        }
        Icon::Extent => {
            for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                line(point(x * 4.0, y * 9.0), point(x * 9.0, y * 9.0));
                line(point(x * 9.0, y * 9.0), point(x * 9.0, y * 4.0));
            }
        }
        Icon::Layers => {
            for y in [5.0, 0.0, -5.0] {
                painter.add(egui::Shape::convex_polygon(
                    vec![
                        point(-10.0, y),
                        point(0.0, y - 5.0),
                        point(10.0, y),
                        point(0.0, y + 5.0),
                    ],
                    Color32::from_rgb(45, 65, 84),
                    stroke,
                ));
            }
        }
        Icon::Console => {
            painter.rect_stroke(
                Rect::from_center_size(c, Vec2::new(23.0, 17.0)),
                2.0,
                stroke,
                egui::StrokeKind::Inside,
            );
            line(point(-7.0, -4.0), point(-3.0, 0.0));
            line(point(-3.0, 0.0), point(-7.0, 4.0));
            line(point(0.0, 4.0), point(6.0, 4.0));
        }
        Icon::Assistant => {
            painter.add(egui::Shape::convex_polygon(
                vec![
                    point(0.0, -11.0),
                    point(3.0, -3.0),
                    point(11.0, 0.0),
                    point(3.0, 3.0),
                    point(0.0, 11.0),
                    point(-3.0, 3.0),
                    point(-11.0, 0.0),
                    point(-3.0, -3.0),
                ],
                color,
                stroke,
            ));
        }
        Icon::Info => {
            painter.circle_stroke(c, 10.0, stroke);
            line(point(0.0, -1.0), point(0.0, 6.0));
            painter.circle_filled(point(0.0, -5.0), 1.3, color);
        }
        Icon::Export => {
            line(point(0.0, -10.0), point(0.0, 4.0));
            line(point(-5.0, -1.0), point(0.0, 4.0));
            line(point(0.0, 4.0), point(5.0, -1.0));
            line(point(-9.0, 3.0), point(-9.0, 9.0));
            line(point(-9.0, 9.0), point(9.0, 9.0));
            line(point(9.0, 9.0), point(9.0, 3.0));
        }
        Icon::Tool => {
            line(point(-8.0, 8.0), point(7.0, -7.0));
            painter.circle_stroke(point(-7.0, 7.0), 3.0, stroke);
            line(point(2.0, -9.0), point(8.0, -3.0));
            line(point(8.0, -3.0), point(11.0, -7.0));
        }
    }
}

pub fn quick_button(ui: &mut egui::Ui, icon: Icon, tip: &str, enabled: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(
        Vec2::splat(25.0),
        if enabled {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        },
    );
    if response.hovered() && enabled {
        ui.painter()
            .rect_filled(rect, 3.0, Color32::from_rgb(47, 60, 76));
    }
    paint_icon(ui.painter(), rect.shrink(3.0), icon, enabled);
    response.on_hover_text(tip)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Command {
    In,
    Out,
    All,
    Selected,
    Add,
    Reload,
    Remove,
    Table,
    Metadata,
    Log,
    Layers,
    Bottom,
    Toolbox,
    ProjectCrs,
    Ask,
    Settings,
    Clear,
    Rust,
    Python,
    R,
    Export,
    About,
    Tool(&'static str),
}
struct Group {
    label: &'static str,
    commands: &'static [Command],
}
fn groups(tab: Tab) -> &'static [Group] {
    use Command::*;
    match tab {
        Tab::Home => &[Group {
            label: "Navigate",
            commands: &[In, Out, All, Selected],
        }],
        Tab::Data => &[
            Group {
                label: "Layers",
                commands: &[Add, Reload, Remove],
            },
            Group {
                label: "Import",
                commands: &[Tool("csv_to_layer")],
            },
            Group {
                label: "Convert",
                commands: &[Tool("polygonize"), Tool("rasterize")],
            },
        ],
        Tab::Projections => &[
            Group {
                label: "Map display",
                commands: &[ProjectCrs],
            },
            Group {
                label: "Transform coordinates",
                commands: &[Tool("raster_reproject"), Tool("vector_reproject")],
            },
            Group {
                label: "Assign CRS metadata",
                commands: &[Tool("raster_assign_crs"), Tool("vector_assign_crs")],
            },
        ],
        Tab::Analysis => &[
            Group {
                label: "Geometry",
                commands: &[
                    Tool("buffer"),
                    Tool("centroid"),
                    Tool("convex_hull"),
                    Tool("dissolve"),
                    Tool("simplify"),
                    Tool("geometry_calculator"),
                ],
            },
            Group {
                label: "Vector",
                commands: &[Tool("vector_clip"), Tool("vector_filter")],
            },
        ],
        Tab::Raster => &[
            Group {
                label: "Indices",
                commands: &[Tool("spectral_index")],
            },
            Group {
                label: "Terrain",
                commands: &[
                    Tool("hillshade"),
                    Tool("slope"),
                    Tool("aspect"),
                    Tool("roughness"),
                ],
            },
            Group {
                label: "Raster",
                commands: &[Tool("raster_calculator"), Tool("raster_clip")],
            },
        ],
        Tab::View => &[
            Group {
                label: "Panels",
                commands: &[Layers, Bottom, Toolbox],
            },
            Group {
                label: "Inspect",
                commands: &[Table, Metadata, Log],
            },
            Group {
                label: "Help",
                commands: &[About],
            },
        ],
        Tab::Assistant => &[
            Group {
                label: "AI assistant",
                commands: &[Ask, Settings, Clear],
            },
            Group {
                label: "Consoles",
                commands: &[Rust, Python, R],
            },
        ],
        Tab::Publish => &[Group {
            label: "Export selected layer",
            commands: &[Export],
        }],
    }
}

fn details(command: Command) -> (&'static str, Icon, &'static str) {
    use Command::*;
    match command {
        In => ("Zoom in", Icon::ZoomIn, "Zoom in on the map"),
        Out => ("Zoom out", Icon::ZoomOut, "Zoom out on the map"),
        All => ("Full extent", Icon::Extent, "Zoom to all visible layers"),
        Selected => ("Layer extent", Icon::Extent, "Zoom to the selected layer"),
        Add => ("Add data", Icon::Folder, "Add raster or vector layers"),
        Reload => ("Reload", Icon::Layers, "Reload the selected layer"),
        Remove => (
            "Delete",
            Icon::Layers,
            "Remove selected layers from the project; source files are kept",
        ),
        Table => ("Attributes", Icon::Info, "Open the vector attribute table"),
        Metadata => ("Metadata", Icon::Info, "Inspect layer and sensor metadata"),
        Log => ("Log", Icon::Console, "Show processing messages"),
        Layers => ("Layers", Icon::Layers, "Show or hide the Layers panel"),
        Bottom => (
            "Bottom panel",
            Icon::Console,
            "Show or hide the bottom panel",
        ),
        ProjectCrs => (
            "Project CRS",
            Icon::Extent,
            "Choose the project coordinate system",
        ),
        Toolbox => ("Toolbox", Icon::Tool, "Open the processing toolbox"),
        Ask => ("Ask AI", Icon::Assistant, "Open the AI assistant"),
        Settings => (
            "AI settings",
            Icon::Tool,
            "Configure provider, model and API key",
        ),
        Clear => (
            "New chat",
            Icon::Assistant,
            "Clear the current conversation",
        ),
        Rust => ("Rust", Icon::Console, "Open the Rust console"),
        Python => ("Python", Icon::Console, "Open the Python console"),
        R => ("R", Icon::Console, "Open the R console"),
        Export => ("Save As…", Icon::Export, "Export the selected layer"),
        About => ("About", Icon::Info, "About GeoverseGIS"),
        Tool(id) => {
            let t = tools::find(id).expect("registered ribbon tool");
            (t.name, Icon::Tool, t.description)
        }
    }
}
fn enabled(command: Command, app: &App) -> bool {
    use Command::*;
    match command {
        All => !app.layers.is_empty(),
        Selected | Reload | Remove | Metadata | Export => app.layers.selected().is_some(),
        Table => app.layers.selected().and_then(|l| l.as_vector()).is_some(),
        Clear => {
            if app.chatgpt_enabled || app.assistant_mode == crate::ai::chatgpt::Mode::Code {
                !app.chatgpt.is_busy()
                    && !app.chatgpt.conversations[app.assistant_mode.index()]
                        .messages
                        .is_empty()
            } else {
                !app.assistant.is_empty()
            }
        }
        Add => !app.jobs.is_busy(),
        Tool(id) => tools::find(id).is_some_and(|t| app.tool_available(t)),
        _ => true,
    }
}
fn activate(command: Command, app: &mut App) -> Option<Action> {
    use Command::*;
    Some(match command {
        In => Action::ZoomBy(1.4),
        Out => Action::ZoomBy(1.0 / 1.4),
        All => Action::ZoomToAll,
        Selected => Action::ZoomToLayer,
        Add => Action::OpenFile,
        Reload => Action::ReloadSelected,
        Remove => Action::RemoveLayer,
        Table => Action::ShowAttributes,
        Metadata => Action::ShowMetadata,
        Log => Action::ShowLog,
        Layers => {
            app.show_layer_panel = !app.show_layer_panel;
            return None;
        }
        Bottom => {
            app.show_bottom = !app.show_bottom;
            return None;
        }
        ProjectCrs => Action::ShowProjectCrs,
        Toolbox => Action::ShowToolbox,
        Ask => Action::ShowAssistant,
        Settings => {
            app.assistant.show_settings = true;
            Action::ShowAssistant
        }
        Clear => {
            if app.chatgpt_enabled || app.assistant_mode == crate::ai::chatgpt::Mode::Code {
                app.chatgpt.reset(app.assistant_mode);
            } else {
                app.assistant.clear();
            }
            return None;
        }
        Rust => Action::ShowConsole(Some(Language::Rust)),
        Python => Action::ShowConsole(Some(Language::Python)),
        R => Action::ShowConsole(Some(Language::R)),
        Tool(id) => Action::SelectTool(id),
        About => {
            app.show_about = true;
            return None;
        }
        Export => return None,
    })
}

pub fn show(ui: &mut egui::Ui, app: &mut App) -> Option<Action> {
    let mut action = None;
    egui::ScrollArea::horizontal()
        .id_salt("ribbon_tabs")
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                action = app.file_menu(ui);
                ui.separator();
                for tab in Tab::ALL {
                    if ui
                        .selectable_label(app.ribbon_tab == tab, tab.label())
                        .clicked()
                    {
                        if app.ribbon_tab == tab {
                            app.ribbon_collapsed = !app.ribbon_collapsed;
                        } else {
                            app.ribbon_tab = tab;
                            app.ribbon_collapsed = false;
                        }
                    }
                }
                if ui
                    .small_button(if app.ribbon_collapsed {
                        "Expand"
                    } else {
                        "Collapse"
                    })
                    .clicked()
                {
                    app.ribbon_collapsed = !app.ribbon_collapsed;
                }
            });
        });
    if app.ribbon_collapsed {
        return action;
    }
    ui.separator();
    egui::ScrollArea::horizontal()
        .id_salt("ribbon_commands")
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                for group in groups(app.ribbon_tab) {
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            for &command in group.commands {
                                let (label, icon, tip) = details(command);
                                let available = enabled(command, app);
                                if command == Command::Export {
                                    ui.allocate_ui(Vec2::new(110.0, 57.0), |ui| {
                                        let (rect, _) = ui.allocate_exact_size(
                                            Vec2::new(106.0, 25.0),
                                            egui::Sense::hover(),
                                        );
                                        paint_icon(ui.painter(), rect, Icon::Export, available);
                                        if let Some(layer) = app.layers.selected() {
                                            if let Some(a) = super::panels::save_as_menu(ui, layer)
                                            {
                                                action = Some(a);
                                            }
                                        } else {
                                            ui.add_enabled(false, egui::Button::new("Save As…"));
                                        }
                                    });
                                } else {
                                    let (rect, response) = ui.allocate_exact_size(
                                        Vec2::new(85.0, 57.0),
                                        egui::Sense::click(),
                                    );
                                    if response.hovered() && available {
                                        ui.painter().rect_filled(
                                            rect,
                                            4.0,
                                            Color32::from_rgb(46, 61, 78),
                                        );
                                    }
                                    paint_icon(
                                        ui.painter(),
                                        Rect::from_center_size(
                                            egui::pos2(rect.center().x, rect.top() + 17.0),
                                            Vec2::splat(24.0),
                                        ),
                                        icon,
                                        available,
                                    );
                                    let galley = ui.painter().layout(
                                        label.into(),
                                        egui::FontId::proportional(11.0),
                                        if available {
                                            Color32::from_gray(220)
                                        } else {
                                            Color32::from_gray(105)
                                        },
                                        81.0,
                                    );
                                    ui.painter().galley(
                                        egui::pos2(
                                            rect.center().x - galley.size().x / 2.0,
                                            rect.top() + 34.0,
                                        ),
                                        galley,
                                        Color32::WHITE,
                                    );
                                    let response = response.on_hover_text(tip);
                                    if response.clicked() && available {
                                        action = activate(command, app);
                                    }
                                }
                            }
                        });
                        ui.label(
                            egui::RichText::new(group.label)
                                .size(9.0)
                                .color(Color32::from_rgb(132, 147, 163)),
                        );
                    });
                    ui.separator();
                }
            });
        });
    action
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn toolbar_commands_are_unique_and_tools_exist() {
        let mut seen = std::collections::HashSet::new();
        for tab in Tab::ALL {
            for group in groups(tab) {
                for &command in group.commands {
                    assert!(
                        seen.insert(command),
                        "duplicate toolbar command: {command:?}"
                    );
                    if let Command::Tool(id) = command {
                        assert!(tools::find(id).is_some(), "unknown tool {id}");
                    }
                }
            }
        }
    }
}
