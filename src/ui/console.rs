//! The bottom panel: processing log, terminal and attribute table.

use eframe::egui;

use crate::app::{Action, App, BottomTab};
use crate::log::Level;

/// This strip remains visible even while its panel is collapsed.
pub fn tab_bar(ui: &mut egui::Ui, app: &mut App) {
    ui.horizontal(|ui| {
        for (tab, label) in [
            (BottomTab::Log, "Log"),
            (BottomTab::Console, "Consoles"),
            (BottomTab::Terminal, "Terminal"),
            (BottomTab::Attributes, "Attributes"),
            (BottomTab::Metadata, "Metadata"),
        ] {
            let mut text = egui::RichText::new(label);
            if tab == BottomTab::Log
                && app.log.unseen_error
                && (!app.show_bottom || app.bottom_tab != tab)
            {
                text = text.color(egui::Color32::from_rgb(235, 120, 110));
            }
            if ui
                .selectable_label(app.show_bottom && app.bottom_tab == tab, text)
                .on_hover_text(format!("Open {label}"))
                .clicked()
            {
                app.bottom_tab = tab;
                app.show_bottom = true;
                if tab == BottomTab::Log {
                    app.log.unseen_error = false;
                }
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if app.show_bottom {
                if ui.small_button("Hide").clicked() {
                    app.show_bottom = false;
                }
                match app.bottom_tab {
                    BottomTab::Log => {
                        if ui.small_button("Copy").clicked() {
                            ui.ctx().copy_text(app.log.to_text());
                        }
                        if ui.small_button("Clear").clicked() {
                            app.log.clear();
                        }
                    }
                    BottomTab::Terminal if app.terminal.is_some() => {
                        if ui.small_button("Close terminal").clicked() {
                            app.terminal = None;
                        }
                    }
                    _ => {}
                }
            } else if ui.small_button("Show panel").clicked() {
                app.show_bottom = true;
            }
        });
    });
}

pub fn show(ui: &mut egui::Ui, app: &mut App) -> Option<Action> {
    match app.bottom_tab {
        BottomTab::Log => {
            log_view(ui, app);
            None
        }
        BottomTab::Attributes => attribute_table(ui, app),
        BottomTab::Terminal => {
            terminal_view(ui, app);
            None
        }
        BottomTab::Metadata => {
            metadata_view(ui, app);
            None
        }
        BottomTab::Console => language_console(ui, app),
    }
}

/// The Rust, Python and R consoles.
fn language_console(ui: &mut egui::Ui, app: &mut App) -> Option<Action> {
    use crate::console::{Language, Stream};
    let mut action = None;

    let active = app.consoles.active.unwrap_or(Language::Python);
    ui.horizontal(|ui| {
        for language in Language::ALL {
            let running = app.consoles.is_running(language);
            let label = if running {
                format!("● {}", language.label())
            } else {
                format!("○ {}", language.label())
            };
            if ui.selectable_label(active == language, label).clicked() {
                app.consoles.active = Some(language);
            }
        }
        ui.separator();
        let running = app.consoles.is_running(active);
        if !running {
            if ui.small_button("Start").clicked() {
                action = Some(Action::StartConsole(active));
            }
        } else {
            if ui.small_button("Stop").clicked() {
                app.consoles.stop(active);
            }
            if ui.small_button("Clear").clicked() {
                if let Some(repl) = app.consoles.get_mut(active) {
                    repl.clear();
                }
            }
            if ui.small_button("Copy").clicked() {
                if let Some(repl) = app.consoles.get(active) {
                    ui.ctx().copy_text(repl.transcript());
                }
            }
        }
    });
    ui.separator();

    ui.horizontal(|ui| {
        ui.weak("Project files: layer_paths · selected_layer");
        egui::ComboBox::from_id_salt("console_insert_layer")
            .selected_text("Insert layer…")
            .show_ui(ui, |ui| {
                for layer in app.layers.iter() {
                    let key = crate::console::layer_key(layer, &app.layers);
                    if ui.selectable_label(false, &key).clicked() {
                        let quoted = serde_json::to_string(&key).unwrap();
                        *app.consoles.draft(active) = match active {
                            Language::Python => format!("layer = geoverse_load({quoted})"),
                            Language::R => format!("layer <- geoverse_load({quoted})"),
                            Language::Rust => format!(
                                "let layer = std::path::PathBuf::from(layer_paths[{:?}]);",
                                key
                            ),
                        };
                    }
                }
            });
    });
    egui::ScrollArea::vertical()
        .id_salt(("console_out", active.label()))
        .min_scrolled_height(0.0)
        .stick_to_bottom(true)
        .max_height((ui.available_height() - 68.0).max(0.0))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if let Some(repl) = app.consoles.get(active) {
                for line in repl.lines.iter() {
                    let (color, prefix) = match line.stream {
                        Stream::Input => (egui::Color32::from_rgb(130, 180, 230), "> "),
                        Stream::Stdout => (egui::Color32::from_gray(205), ""),
                        Stream::Stderr => (egui::Color32::from_rgb(235, 150, 120), ""),
                        Stream::Notice => (egui::Color32::from_rgb(150, 190, 150), "· "),
                    };
                    ui.label(
                        egui::RichText::new(format!("{prefix}{}", line.text))
                            .monospace()
                            .size(11.5)
                            .color(color),
                    );
                }
                if repl.exited {
                    ui.weak("Interpreter exited. Run a command to restart it.");
                }
            } else {
                if let Some(error) = app.consoles.start_errors.get(active.label()) {
                    ui.colored_label(egui::Color32::from_rgb(235, 150, 120), error);
                }
                ui.label("Type a command below. Run starts the console automatically.");
                ui.weak("Use Insert layer to open a loaded raster or vector file.");
                if active == Language::Rust && !crate::gdal::toolchain().evcxr {
                    ui.weak("Rust console requires: cargo install evcxr_repl");
                }
            }
        });

    ui.separator();
    ui.horizontal(|ui| {
        let draft = app.consoles.draft(active);
        let field = ui.add(
            egui::TextEdit::multiline(draft)
                .id(egui::Id::new(("console_input", active.label())))
                .desired_rows(2)
                .desired_width(ui.available_width() - 60.0)
                .font(egui::TextStyle::Monospace)
                .hint_text(match active {
                    Language::R => "geoverse_show(df, x = \"lon\", y = \"lat\")",
                    Language::Python => "geoverse_show(rows)",
                    Language::Rust => "1 + 1",
                }),
        );
        let submit = (field.has_focus() || field.lost_focus())
            && ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift);
        if ui.button("Run").clicked() || submit {
            let code = std::mem::take(app.consoles.draft(active));
            let code = code.trim_end().to_string();
            if !code.trim().is_empty() {
                action = Some(Action::RunConsole(active, code));
            }
            field.request_focus();
        }
        // History recall, which a pipe-driven REPL cannot provide itself
        // because readline is disabled when stdin is not a terminal.
        if field.has_focus() && !app.consoles.draft(active).contains('\n') {
            let (up, down) = ui.input(|i| {
                (
                    i.key_pressed(egui::Key::ArrowUp),
                    i.key_pressed(egui::Key::ArrowDown),
                )
            });
            if up || down {
                if let Some(text) = app.consoles.get_mut(active).and_then(|r| r.recall(up)) {
                    *app.consoles.draft(active) = text;
                }
            }
        }
    });
    action
}

fn log_view(ui: &mut egui::Ui, app: &mut App) {
    egui::ScrollArea::vertical()
        .id_salt("log")
        .stick_to_bottom(true)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if app.log.is_empty() {
                ui.weak("Nothing logged yet.");
                return;
            }
            for entry in app.log.iter() {
                let color = match entry.level {
                    Level::Error => egui::Color32::from_rgb(235, 120, 110),
                    Level::Warning => egui::Color32::from_rgb(230, 190, 110),
                    Level::Success => egui::Color32::from_rgb(130, 205, 150),
                    Level::Info => egui::Color32::from_gray(200),
                    Level::Debug => egui::Color32::from_gray(140),
                };
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(format!("{:7.2}s", entry.elapsed))
                                .monospace()
                                .color(egui::Color32::from_gray(110)),
                        )
                        .selectable(false),
                    );
                    ui.colored_label(color, entry.level.marker());
                    ui.colored_label(color, &entry.text);
                });
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collapsed_bottom_tabs_stay_visible_and_reopen_each_view() {
        fn render(
            ctx: &egui::Context,
            app: &mut App,
            events: Vec<egui::Event>,
        ) -> egui::FullOutput {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(800.0, 400.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    let tabs = egui::TopBottomPanel::bottom("persistent_tabs_test")
                        .show(ctx, |ui| tab_bar(ui, app));
                    assert!(tabs.response.rect.height() < 40.0);
                    egui::CentralPanel::default().show(ctx, |_| {});
                },
            )
        }
        let ctx = egui::Context::default();
        let mut app = App::default();
        for (label, tab) in [
            ("Log", BottomTab::Log),
            ("Consoles", BottomTab::Console),
            ("Terminal", BottomTab::Terminal),
            ("Attributes", BottomTab::Attributes),
            ("Metadata", BottomTab::Metadata),
        ] {
            app.show_bottom = false;
            let output = render(&ctx, &mut app, vec![]);
            let pos = output
                .shapes
                .iter()
                .find_map(|shape| {
                    if let egui::Shape::Text(text) = &shape.shape {
                        if text.galley.text() == label {
                            return Some(text.pos + text.galley.size() * 0.5);
                        }
                    }
                    None
                })
                .unwrap_or_else(|| panic!("{label} is not visible while collapsed"));
            render(
                &ctx,
                &mut app,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
            assert!(app.show_bottom, "{label} did not reopen its panel");
            assert_eq!(app.bottom_tab, tab);
        }
    }

    #[test]
    fn console_accepts_typing_before_interpreter_start() {
        let ctx = egui::Context::default();
        let mut app = App::default();
        let id = egui::Id::new(("console_input", "Python"));
        let input = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1000.0, 180.0),
            )),
            ..Default::default()
        };
        let _ = ctx.run(input(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                language_console(ui, &mut app);
            });
        });
        ctx.memory_mut(|memory| memory.request_focus(id));
        let mut typing = input();
        typing.events.push(egui::Event::Text("1 + 1".into()));
        let _ = ctx.run(typing, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                language_console(ui, &mut app);
            });
        });
        assert_eq!(
            app.consoles.draft(crate::console::Language::Python),
            "1 + 1"
        );
        let response = ctx.read_response(id).unwrap();
        assert!(
            response.rect.bottom() <= 180.0,
            "input is below the visible console: {:?}",
            response.rect
        );
        assert!(!app.consoles.any_running());
    }
}

fn terminal_view(ui: &mut egui::Ui, app: &mut App) {
    if app.terminal.is_none() {
        ui.add_space(8.0);
        ui.label(
            "A shell runs here with your own user permissions, in the folder GeoverseGIS was \
             started from.",
        );
        ui.add_space(6.0);
        if ui.button("Start shell").clicked() {
            match crate::terminal::Terminal::new() {
                Ok(t) => app.terminal = Some(t),
                Err(e) => app.log.error(e),
            }
        }
        return;
    }
    if let Some(t) = &mut app.terminal {
        t.ui(ui);
    }
}

fn attribute_table(ui: &mut egui::Ui, app: &mut App) -> Option<Action> {
    let mut action = None;
    let Some(layer) = app.layers.selected() else {
        ui.weak("Select a layer to see its attributes.");
        return None;
    };
    let Some(vector) = layer.as_vector() else {
        ui.weak("The selected layer is a raster; it has no attribute table.");
        return None;
    };
    let fields = vector.field_names();
    if fields.is_empty() {
        ui.weak("This layer has no attribute fields.");
        return None;
    }

    let total = vector.data.features.len();
    ui.horizontal(|ui| {
        ui.weak(format!(
            "{total} feature{}{}",
            if total == 1 { "" } else { "s" },
            if vector.data.truncated {
                " (load capped — some features are not shown)"
            } else {
                ""
            }
        ));
    });

    // Only a window of rows is built, because a shapefile with 200 000
    // features would otherwise lay out 200 000 rows every frame.
    const PAGE: usize = 250;
    let shown = total.min(PAGE);
    let selected = vector.selected_feature;

    egui::ScrollArea::both()
        .id_salt("attributes")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Grid::new("attr_grid")
                .striped(true)
                .num_columns(fields.len() + 1)
                .show(ui, |ui| {
                    ui.strong("#");
                    for f in &fields {
                        ui.strong(*f);
                    }
                    ui.end_row();

                    for (i, feature) in vector.data.features.iter().take(shown).enumerate() {
                        let is_selected = selected == Some(i);
                        if ui
                            .selectable_label(is_selected, format!("{}", i + 1))
                            .clicked()
                        {
                            action = Some(Action::SelectFeature(i));
                        }
                        for f in &fields {
                            let value =
                                feature.attributes.get(*f).map(String::as_str).unwrap_or("");
                            ui.label(truncate(value, 60));
                        }
                        ui.end_row();
                    }
                });
            if total > shown {
                ui.weak(format!("Showing the first {shown} of {total} features."));
            }
        });
    action
}

fn metadata_view(ui: &mut egui::Ui, app: &mut App) {
    let Some(layer) = app.layers.selected() else {
        ui.weak("Select a layer to see its metadata.");
        return;
    };

    egui::ScrollArea::vertical()
        .id_salt("metadata")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.strong(&layer.name);
            ui.weak(layer.path.display().to_string());
            ui.add_space(4.0);

            egui::Grid::new("meta_basic")
                .num_columns(2)
                .striped(true)
                .show(ui, |ui| {
                    ui.label("Type");
                    ui.label(layer.kind_label());
                    ui.end_row();
                    ui.label("CRS");
                    ui.label(
                        layer
                            .crs()
                            .map(|c| format!("{} — {}", c.code, c.name))
                            .unwrap_or_else(|| "none declared".into()),
                    );
                    ui.end_row();
                    ui.label("Extent");
                    let e = layer.extent;
                    ui.label(if e.is_valid() {
                        format!(
                            "{:.4}, {:.4} → {:.4}, {:.4}",
                            e.min_x, e.min_y, e.max_x, e.max_y
                        )
                    } else {
                        "unknown".into()
                    });
                    ui.end_row();

                    if let Some(r) = layer.as_raster() {
                        ui.label("Size");
                        ui.label(format!("{} × {} px", r.info.width, r.info.height));
                        ui.end_row();
                        ui.label("Driver");
                        ui.label(&r.info.driver);
                        ui.end_row();
                        if let Some(m) = r.info.resolution_meters() {
                            ui.label("Resolution");
                            ui.label(format!("{m:.4} m/pixel"));
                            ui.end_row();
                        }
                    }
                });

            if let Some(r) = layer.as_raster() {
                ui.add_space(6.0);
                ui.strong("Bands");
                egui::Grid::new("meta_bands")
                    .num_columns(4)
                    .striped(true)
                    .show(ui, |ui| {
                        ui.strong("#");
                        ui.strong("Type");
                        ui.strong("Colour");
                        ui.strong("No-data");
                        ui.end_row();
                        for b in &r.info.bands {
                            ui.label(b.index.to_string());
                            ui.label(&b.data_type);
                            ui.label(
                                b.description
                                    .clone()
                                    .or_else(|| b.color_interpretation.clone())
                                    .unwrap_or_else(|| "—".into()),
                            );
                            ui.label(
                                b.no_data
                                    .map(|v| format!("{v}"))
                                    .unwrap_or_else(|| "—".into()),
                            );
                            ui.end_row();
                        }
                    });
            }

            for note in &layer.notes {
                ui.add_space(4.0);
                ui.colored_label(egui::Color32::from_rgb(230, 190, 110), note);
            }

            if let Some(sensor) = &layer.sensor {
                ui.add_space(8.0);
                ui.separator();
                ui.strong(format!("{} product metadata", sensor.platform()));
                ui.weak(sensor.source().display().to_string());
                ui.label(sensor.summary());
                if let Some(note) = sensor.note() {
                    ui.colored_label(egui::Color32::from_rgb(130, 190, 230), note);
                }
                ui.add_space(4.0);
                egui::CollapsingHeader::new("All fields")
                    .default_open(false)
                    .show(ui, |ui| {
                        egui::Grid::new("sensor_fields")
                            .num_columns(2)
                            .striped(true)
                            .show(ui, |ui| {
                                for (k, v) in sensor.fields() {
                                    ui.label(egui::RichText::new(k).monospace().size(11.0));
                                    ui.label(egui::RichText::new(truncate(&v, 120)).size(11.0));
                                    ui.end_row();
                                }
                            });
                    });
            }
        });
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let head: String = s.chars().take(max.saturating_sub(1)).collect();
        format!("{head}…")
    }
}
