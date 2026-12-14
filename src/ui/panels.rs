//! The side panels: layers, properties and the processing toolbox.

use eframe::egui;

use crate::ai::Approval;
use crate::app::{Action, App, DockState, RightTab};
use crate::crs;
use crate::layer::{LayerData, LayerSource};
use crate::tools::{self, DistanceUnit, IndexKind, EXPORT_FORMATS};

struct LayerDrag {
    ids: Vec<u64>,
}

/// Draw layer types without relying on optional Unicode font glyphs.
fn layer_type_icon(ui: &mut egui::Ui, source: LayerSource) -> egui::Response {
    let response = ui.allocate_response(
        egui::vec2(16.0, ui.spacing().interact_size.y),
        egui::Sense::click_and_drag(),
    );
    let rect = egui::Rect::from_center_size(response.rect.center(), egui::vec2(14.0, 14.0));
    let painter = ui.painter();
    match source {
        LayerSource::Raster => {
            let colors = [
                egui::Color32::from_rgb(89, 146, 191),
                egui::Color32::from_rgb(142, 190, 222),
                egui::Color32::from_rgb(202, 223, 236),
            ];
            let cell = rect.width() / 3.0;
            for row in 0..3 {
                for col in 0..3 {
                    let tile = egui::Rect::from_min_size(
                        rect.min + egui::vec2(col as f32 * cell, row as f32 * cell),
                        egui::Vec2::splat(cell),
                    )
                    .shrink(0.5);
                    painter.rect_filled(tile, 0.0, colors[(row + col) % colors.len()]);
                }
            }
        }
        LayerSource::Vector => {
            let points = vec![
                rect.left_bottom() + egui::vec2(1.0, -1.0),
                rect.left_top() + egui::vec2(3.0, 1.0),
                rect.right_top() + egui::vec2(-1.0, 4.0),
                rect.right_bottom() + egui::vec2(-3.0, -2.0),
            ];
            let color = egui::Color32::from_rgb(135, 204, 158);
            painter.add(egui::Shape::convex_polygon(
                points.clone(),
                egui::Color32::from_rgba_unmultiplied(87, 157, 113, 90),
                egui::Stroke::new(1.0_f32, color),
            ));
            for point in points {
                painter.circle_filled(point, 1.5, color);
            }
        }
    }
    response
}

/// The layer list, with visibility, ordering and selection.
pub fn layers_panel(ui: &mut egui::Ui, app: &mut App) -> Option<Action> {
    let mut action = None;

    ui.horizontal(|ui| {
        ui.heading("Layers");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.small_button("+").on_hover_text("Add a layer").clicked() {
                action = Some(Action::OpenFile);
            }
        });
    });
    ui.separator();

    if app.layers.is_empty() {
        ui.add_space(8.0);
        ui.weak("No layers yet.");
        ui.add_space(4.0);
        if ui.button("Add raster or vector…").clicked() {
            action = Some(Action::OpenFile);
        }
        return action;
    }

    let selected = app.layers.selected;
    let selected_ids = app.layers.selected_ids();
    let selection_focus = ui.interact(
        ui.max_rect(),
        ui.id().with("layer_selection_keys"),
        egui::Sense::focusable_noninteractive(),
    );
    let ids: Vec<u64> = app.layers.iter().map(|l| l.id).collect();

    let mut list = egui::ScrollArea::vertical()
        .id_salt("layer_list")
        .max_height(ui.available_height() * 0.55)
        .show(ui, |ui| {
            let mut rows = Vec::new();
            for id in &ids {
                let loading = app.layer_is_loading(*id);
                let mut details_state =
                    egui::collapsing_header::CollapsingState::load_with_default_open(
                        ui.ctx(),
                        egui::Id::new(("geoversegis_layer_details", *id)),
                        true,
                    );
                let Some(layer) = app.layers.get_mut(*id) else {
                    continue;
                };
                let is_selected = selected_ids.contains(id);
                let details = layer.details();
                let row = ui.horizontal(|ui| {
                    let (_, rect) =
                        ui.allocate_space(egui::vec2(16.0, ui.spacing().interact_size.y));
                    let toggle = ui.interact(
                        rect,
                        details_state.id().with("toggle"),
                        egui::Sense::click(),
                    );
                    if toggle.clicked() {
                        if selected == Some(*id) {
                            details_state.toggle(ui);
                        } else {
                            details_state.set_open(true);
                            action = Some(Action::SelectLayer(*id));
                        }
                        selection_focus.request_focus();
                    }
                    egui::collapsing_header::paint_default_icon(
                        ui,
                        if selected == Some(*id) && details_state.is_open() {
                            1.0
                        } else {
                            0.0
                        },
                        &toggle,
                    );
                    toggle.on_hover_text(if selected == Some(*id) && details_state.is_open() {
                        "Collapse layer details to one line"
                    } else {
                        "Expand layer details"
                    });
                    ui.checkbox(&mut layer.visible, "")
                        .on_hover_text("Show or hide this layer");
                    let icon_response = layer_type_icon(ui, layer.source());
                    let label = format!(
                        "{}{}",
                        layer.name,
                        if layer.is_temporary() {
                            " [temporary]"
                        } else {
                            ""
                        }
                    );
                    let response = ui.push_id(("layer_name", *id), |ui| ui
                        .add(
                            egui::Button::new(label.replace(['\r', '\n'], " "))
                                .selected(is_selected)
                                .frame(false)
                                .sense(egui::Sense::click_and_drag())
                                .truncate(),
                        )).inner.union(icon_response)
                        .on_hover_cursor(egui::CursorIcon::Grab)
                        .on_hover_text(format!(
                            "{}\n{details}\nDrag up or down to reorder. Right-click for layer actions.\nCtrl/Cmd-click to select multiple layers.",
                            layer.name
                        ));
                    response.dnd_set_drag_payload(LayerDrag {
                        ids: if is_selected { selected_ids.clone() } else { vec![*id] },
                    });
                    if response.dragged() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                    }
                    response.context_menu(|ui| {
                        if ui.button("Zoom to layer").clicked() {
                            action = Some(Action::ZoomToLayerId(*id));
                            ui.close_menu();
                        }
                        if let Some(a) = save_as_menu(ui, layer) {
                            action = Some(a);
                        }
                        ui.separator();
                        let targets = if is_selected {
                            selected_ids.clone()
                        } else {
                            vec![*id]
                        };
                        let label = if targets.len() > 1 {
                            format!("Delete selected layers ({})", targets.len())
                        } else {
                            "Delete layer".into()
                        };
                        if ui
                            .button(label)
                            .on_hover_text("Remove from the project; source files are kept.")
                            .clicked()
                        {
                            action = Some(Action::RemoveLayers(targets));
                            ui.close_menu();
                        }
                        if ui.button("Select all layers").clicked() {
                            action = Some(Action::SelectAllLayers);
                            selection_focus.request_focus();
                            ui.close_menu();
                        }
                    });
                    if response.clicked() {
                        action = Some(if ui.input(|i| i.modifiers.command || i.modifiers.ctrl) {
                            Action::ToggleLayerSelection(*id)
                        } else {
                            Action::SelectLayer(*id)
                        });
                        selection_focus.request_focus();
                    }
                });
                let mut row_rect = row.response.rect;
                if selected == Some(*id) {
                    let body = details_state.show_body_indented(&row.response, ui, |ui| {
                        ui.weak(layer.kind_label());
                        if layer.is_temporary() {
                            ui.small("Temporary result — Save As to keep it.");
                        }
                        if let LayerData::Raster(raster) = &layer.data {
                            let draft = app.raster_display_drafts.entry(*id).or_insert_with(|| {
                                (raster.display_bands.clone(), raster.stretch_percent)
                            });
                            if let Some(a) =
                                raster_display_controls(ui, *id, raster, draft, loading)
                            {
                                action = Some(a);
                            }
                        }
                        ui.add(
                            egui::Slider::new(&mut layer.opacity, 0.0..=1.0)
                                .text("opacity")
                                .show_value(false),
                        );
                    });
                    if let Some(body) = body {
                        row_rect = row_rect.union(body.response.rect);
                    }
                }
                details_state.store(ui.ctx());
                rows.push((*id, row_rect));
            }
            ui.add_space(8.0);
            rows
        });

    if let Some(payload) = egui::DragAndDrop::payload::<LayerDrag>(ui.ctx()) {
        if let Some(pointer) = ui
            .input(|i| i.pointer.hover_pos())
            .filter(|pos| list.inner_rect.contains(*pos))
        {
            let insertion = list
                .inner
                .iter()
                .position(|(_, rect)| pointer.y < rect.center().y)
                .unwrap_or(list.inner.len());
            let before = list.inner.get(insertion).map(|(id, _)| *id);
            let y = list
                .inner
                .get(insertion)
                .map(|(_, rect)| rect.top())
                .or_else(|| list.inner.last().map(|(_, rect)| rect.bottom()))
                .unwrap_or(pointer.y);
            let painter = ui.painter().with_clip_rect(list.inner_rect);
            painter.line_segment(
                [
                    egui::pos2(list.inner_rect.left(), y),
                    egui::pos2(list.inner_rect.right(), y),
                ],
                egui::Stroke::new(2.0_f32, ui.visuals().selection.bg_fill),
            );
            if ui.input(|i| i.pointer.any_released()) {
                action = Some(Action::ReorderLayers(payload.ids.clone(), before));
                egui::DragAndDrop::clear_payload(ui.ctx());
                selection_focus.request_focus();
            } else {
                // Keep long lists usable while holding a layer at either edge.
                let direction = if pointer.y < list.inner_rect.top() + 20.0 {
                    -1.0
                } else if pointer.y > list.inner_rect.bottom() - 20.0 {
                    1.0
                } else {
                    0.0
                };
                let offset = (list.state.offset.y
                    + direction * ui.input(|i| i.stable_dt).min(0.05) * 300.0)
                    .clamp(
                        0.0,
                        (list.content_size.y - list.inner_rect.height()).max(0.0),
                    );
                if offset != list.state.offset.y {
                    list.state.offset.y = offset;
                    list.state.store(ui.ctx(), list.id);
                    ui.ctx().request_repaint();
                }
            }
        }
    }
    if selected_ids.len() > 1 {
        ui.small(format!(
            "{} of {} layers selected",
            selected_ids.len(),
            ids.len()
        ));
    }

    // Only the layer list owns these shortcuts. Text editors, consoles and
    // the assistant keep their normal Select All and Delete behavior.
    if action.is_none() && selection_focus.has_focus() {
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::A)) {
            action = Some(Action::SelectAllLayers);
        } else if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Delete)) {
            action = Some(Action::RemoveLayer);
        }
    }

    action
}

/// Raster display edits are staged until Apply, so three channels can be
/// chosen together and a failed preview leaves the working image untouched.
fn raster_display_controls(
    ui: &mut egui::Ui,
    id: u64,
    raster: &crate::layer::RasterLayer,
    draft: &mut (Vec<usize>, f64),
    loading: bool,
) -> Option<Action> {
    use crate::gdal::raster::default_bands;
    let mut action = None;
    ui.push_id(("raster_display", id), |ui| {
        ui.add_enabled_ui(!loading, |ui| {
            let mut mode = if draft.0.is_empty() {
                0
            } else if draft.0.len() == 3 {
                1
            } else {
                2
            };
            let old = mode;
            egui::ComboBox::from_id_salt("mode")
                .width(140.0)
                .selected_text(["Auto display", "RGB colour", "Grayscale"][mode])
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut mode, 0, "Auto display");
                    if raster.info.band_count() >= 3 {
                        ui.selectable_value(&mut mode, 1, "RGB colour");
                    }
                    ui.selectable_value(&mut mode, 2, "Grayscale");
                });
            if mode != old {
                draft.0 = match mode {
                    0 => vec![],
                    1 => default_bands(&raster.info),
                    _ => vec![default_bands(&raster.info).first().copied().unwrap_or(1)],
                };
            }
            if mode == 0 {
                ui.small(format!("Auto bands: {:?}", default_bands(&raster.info)));
            } else {
                for (channel, band) in draft.0.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(if mode == 2 {
                            "Gray"
                        } else {
                            ["Red", "Green", "Blue"][channel]
                        });
                        let selected = raster
                            .info
                            .bands
                            .iter()
                            .find(|b| b.index == *band)
                            .map(|b| b.label())
                            .unwrap_or_else(|| format!("Band {band}"));
                        egui::ComboBox::from_id_salt(("channel", channel))
                            .width((ui.available_width() - 4.0).max(80.0))
                            .selected_text(selected)
                            .show_ui(ui, |ui| {
                                for b in &raster.info.bands {
                                    ui.selectable_value(band, b.index, b.label()).on_hover_text(
                                        format!(
                                            "{}; range {:?} to {:?}; scale {:?}; offset {:?}",
                                            b.data_type, b.min, b.max, b.scale, b.offset
                                        ),
                                    );
                                }
                            });
                    });
                }
            }
            ui.add(
                egui::DragValue::new(&mut draft.1)
                    .range(0.0..=49.0)
                    .speed(0.1)
                    .prefix("Stretch: ")
                    .suffix(" %"),
            )
            .on_hover_text(
                "Percent clipped at each end. 2% gives a 2–98% stretch; 0 uses the full range.",
            );
            let changed = draft.0 != raster.display_bands || draft.1 != raster.stretch_percent;
            if ui
                .add_enabled(changed, egui::Button::new("Apply display"))
                .clicked()
            {
                action = Some(Action::SetRasterDisplay(id, draft.0.clone(), draft.1));
            }
        });
        if loading {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.small("Updating preview...");
            });
        }
    });
    action
}

pub fn project_crs_window(ctx: &egui::Context, app: &mut App) -> Option<Action> {
    let mut action = None;
    let mut open = app.show_project_crs;
    egui::Window::new("Project coordinate system")
        .open(&mut open)
        .default_width(430.0)
        .resizable(false)
        .show(ctx, |ui| {
            ui.label(format!(
                "Current: {} — {}",
                app.project_crs.code, app.project_crs.name
            ));
            crs_field(ui, &mut app.crs_input);
            ui.separator();
            ui.small(
                "Changes the map display CRS. Source coordinates and source files stay unchanged.",
            );
            if ui
                .add_enabled(!app.jobs.is_busy(), egui::Button::new("Apply project CRS"))
                .clicked()
            {
                action = Some(Action::SetProjectCrs(app.crs_input.clone()));
            }
        });
    app.show_project_crs = open && action.is_none();
    action
}

pub fn save_as_menu(ui: &mut egui::Ui, layer: &crate::layer::Layer) -> Option<Action> {
    let mut action = None;
    ui.menu_button("Save As…", |ui| {
        if layer.as_raster().is_some() {
            for &(label, driver, extension) in crate::export::RASTER_FORMATS {
                if ui.button(label).clicked() {
                    action = Some(Action::SaveLayerAs(layer.id, driver, extension));
                    ui.close_menu();
                }
            }
            ui.separator();
            ui.weak("Images: first three bands, scaled to 8-bit.");
            ui.weak("GeoTIFF: all bands and original values.");
        } else {
            for &(driver, extension) in EXPORT_FORMATS {
                if ui.button(driver).clicked() {
                    action = Some(Action::SaveLayerAs(layer.id, driver, extension));
                    ui.close_menu();
                }
            }
        }
    });
    action
}

/// The right-hand dock: a tab strip over the toolbox or the assistant.
///
/// One dock rather than two competing side panels. Two panels could both be
/// open at once and leave the map a strip down the middle; a tabbed dock
/// cannot.
pub fn bounded_right_dock(ui: &mut egui::Ui, app: &mut App) -> Option<Action> {
    let width = ui.available_width();
    // A SidePanel's range limits dragging, but oversized children can still
    // enlarge its minimum rectangle. Keep that overflow inside the dock.
    egui::ScrollArea::horizontal()
        .id_salt("dock_overflow")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.set_width(width);
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
            right_dock(ui, app)
        })
        .inner
}

pub fn right_dock(ui: &mut egui::Ui, app: &mut App) -> Option<Action> {
    ui.horizontal(|ui| {
        for tab in RightTab::ALL {
            let selected = app.right_tab == tab;
            let mut text = egui::RichText::new(tab.label());
            // A pending approval is easy to miss while working in the
            // toolbox, so the tab itself carries the signal.
            if tab == RightTab::Assistant
                && !selected
                && app
                    .assistant
                    .pending
                    .iter()
                    .any(|p| p.state == Approval::Pending)
            {
                text = text.color(egui::Color32::from_rgb(230, 190, 110));
            }
            if ui.selectable_label(selected, text).clicked() {
                app.right_tab = tab;
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .small_button("x")
                .on_hover_text("Close the panel")
                .clicked()
            {
                app.right_dock = DockState::Hidden;
            }
            if ui
                .small_button("›")
                .on_hover_text("Minimise to the edge")
                .clicked()
            {
                app.right_dock = DockState::Minimised;
            }
        });
    });
    ui.separator();

    match app.right_tab {
        RightTab::Toolbox => toolbox_panel(ui, app),
        RightTab::Assistant => super::assistant::show(ui, app),
    }
}

/// The rail the dock minimises to.
///
/// Wide enough for one glyph. Clicking a glyph reopens the dock on that tab,
/// which is how a collapsed QGIS dock behaves.
pub fn right_rail(ui: &mut egui::Ui, app: &mut App) {
    ui.vertical_centered(|ui| {
        ui.add_space(6.0);
        if ui
            .small_button("‹")
            .on_hover_text("Reopen the panel")
            .clicked()
        {
            app.right_dock = DockState::Open;
        }
        ui.add_space(8.0);
        for tab in RightTab::ALL {
            let pending = tab == RightTab::Assistant
                && app
                    .assistant
                    .pending
                    .iter()
                    .any(|p| p.state == Approval::Pending);
            let mut text = egui::RichText::new(tab.glyph()).size(16.0);
            if pending {
                text = text.color(egui::Color32::from_rgb(230, 190, 110));
            }
            if ui
                .add(egui::Button::new(text).frame(false))
                .on_hover_text(tab.label())
                .clicked()
            {
                app.right_tab = tab;
                app.right_dock = DockState::Open;
            }
            ui.add_space(6.0);
        }
    });
}

/// The processing toolbox: a filterable tree over the parameters of whatever
/// is selected.
///
/// Laid out the way QGIS lays out its Processing Toolbox — search at the top,
/// algorithms grouped by category, parameters for the chosen one below —
/// because that is the arrangement GIS users already have in their fingers.
pub fn toolbox_panel(ui: &mut egui::Ui, app: &mut App) -> Option<Action> {
    let mut action = None;

    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut app.tool_search)
                .hint_text("Search tools…")
                .desired_width(ui.available_width() - 36.0),
        );
        if ui
            .small_button("x")
            .on_hover_text("Clear the search")
            .clicked()
        {
            app.tool_search.clear();
        }
    });

    let searching = !app.tool_search.trim().is_empty();
    let total = tools::TOOLS
        .iter()
        .filter(|t| t.matches(&app.tool_search))
        .count();
    if searching {
        ui.small(format!("{total} of {} tools match", tools::TOOLS.len()));
    }

    // The tree gets the upper part; parameters, when a tool is chosen, get
    // the rest. Without a cap the tree would push the Run button off-screen
    // on a short window.
    let available = ui.available_height();
    let tree_height = if app.active_tool.is_some() {
        (available * 0.45).clamp(90.0, 320.0)
    } else {
        available - 10.0
    };

    egui::ScrollArea::vertical()
        .id_salt("toolbox_tree")
        .max_height(tree_height)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if total == 0 {
                ui.add_space(8.0);
                ui.weak("Nothing matches that search.");
                return;
            }

            // Recently used, the way QGIS surfaces it: only when it would
            // actually save a click, and never while searching.
            if !searching && !app.recent_tools.is_empty() {
                let recent = app.recent_tools.clone();
                egui::CollapsingHeader::new(format!("Recently used  ({})", recent.len()))
                    .id_salt("recent")
                    .default_open(true)
                    .show(ui, |ui| {
                        for id in recent {
                            if let Some(tool) = tools::find(id) {
                                tool_row(ui, app, tool);
                            }
                        }
                    });
            }

            for category in tools::categories() {
                let matching: Vec<&'static tools::Tool> = tools::TOOLS
                    .iter()
                    .filter(|t| t.category == category && t.matches(&app.tool_search))
                    .collect();
                if matching.is_empty() {
                    continue;
                }
                // A search expands everything, because the point of
                // searching is to see the hits without further clicking.
                let open = searching || app.open_categories.contains(category);
                let header =
                    egui::CollapsingHeader::new(format!("{category}  ({})", matching.len()))
                        .id_salt(category)
                        .open(Some(open));

                let response = header.show(ui, |ui| {
                    for tool in matching {
                        tool_row(ui, app, tool);
                    }
                });
                if response.header_response.clicked() && !searching {
                    if app.open_categories.contains(category) {
                        app.open_categories.remove(category);
                    } else {
                        app.open_categories.insert(category.to_string());
                    }
                }
            }
        });

    let Some(id) = app.active_tool else {
        return action;
    };
    let Some(tool) = tools::find(id) else {
        return action;
    };

    ui.separator();
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(tool.glyph()).size(15.0));
        ui.strong(tool.name);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .small_button("x")
                .on_hover_text("Clear the selection")
                .clicked()
            {
                app.active_tool = None;
            }
        });
    });
    ui.weak(tool.description);

    let available = app.tool_available(tool);
    if !available {
        ui.add_space(4.0);
        ui.colored_label(
            egui::Color32::from_rgb(230, 190, 110),
            app.tool_unavailable_reason(tool),
        );
    }

    egui::ScrollArea::vertical()
        .id_salt("tool_params")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add_space(4.0);
            ui.small("Results load into Layers from /tmp. Use Save As to keep a result.");
            parameters(ui, app, tool);
            ui.add_space(8.0);
            let ready = available && (!tool.needs_selection() || app.layers.selected().is_some());
            if ui
                .add_enabled(
                    ready,
                    egui::Button::new(format!("Run {}", tool.name))
                        .min_size(egui::vec2(ui.available_width(), 26.0)),
                )
                .clicked()
            {
                action = Some(Action::RunTool(id));
            }
            ui.add_space(4.0);
        });

    action
}

/// One algorithm in the tree.
fn tool_row(ui: &mut egui::Ui, app: &mut App, tool: &'static tools::Tool) {
    let available = app.tool_available(tool);
    let selected = app.active_tool == Some(tool.id);
    let mut text = egui::RichText::new(format!("{}  {}", tool.glyph(), tool.name));
    // Unavailable tools stay listed rather than hidden: knowing a tool
    // exists and needs R is more useful than it silently not being there.
    if !available {
        text = text.color(egui::Color32::from_gray(110));
    }
    let mut hover = tool.description.to_string();
    if !available {
        hover.push_str("\n\n");
        hover.push_str(&app.tool_unavailable_reason(tool));
    }
    if ui
        .selectable_label(selected, text)
        .on_hover_text(hover)
        .clicked()
    {
        app.active_tool = Some(tool.id);
    }
}

/// Bind each algorithm's inputs to the parameters consumed by its worker.
fn parameters(ui: &mut egui::Ui, app: &mut App, tool: &tools::Tool) {
    match tool.id {
        "raster_reproject" | "vector_reproject" | "raster_assign_crs" | "vector_assign_crs" => {
            ui.label("Target CRS");
            crs_field(ui, &mut app.params.target_crs);
            if tool.id.ends_with("assign_crs") {
                ui.small(
                    "Assign changes CRS metadata only. Use Reproject to transform coordinates.",
                );
            } else if app.layers.selected().and_then(|l| l.crs()).is_none() {
                ui.label("Source CRS (missing from layer)");
                crs_field(ui, &mut app.params.assign_crs);
            }
        }
        "raster_calculator" => {
            ui.label("Expression (bands: B1, B2, ...)");
            if let Some(layer) = app.layers.selected() {
                if let LayerData::Raster(raster) = &layer.data {
                    ui.small(format!(
                        "Selected raster: {} bands (B1–B{})",
                        raster.info.bands.len(),
                        raster.info.bands.len()
                    ));
                }
            }
            ui.add(
                egui::TextEdit::multiline(&mut app.params.raster_expression)
                    .desired_rows(3)
                    .desired_width(ui.available_width()),
            );
            ui.small("Example: (B2 - B1) / (B2 + B1)");
            ui.small("Functions: abs, sqrt, log, log10, exp, sin, cos, tan, minimum, maximum, where, clip, round, isfinite, isnan");
            ui.small("Comparisons and & / | produce masks. Invalid values and input NoData remain NoData. Output: Float32 GeoTIFF.");
        }
        "geometry_calculator" => {
            egui::ComboBox::from_id_salt("geometry_measure")
                .selected_text(&app.params.geometry_measure)
                .show_ui(ui, |ui| {
                    for (value, label) in [
                        ("area", "Area"),
                        ("length", "Length"),
                        ("perimeter", "Perimeter"),
                        ("x", "Centroid X"),
                        ("y", "Centroid Y"),
                    ] {
                        ui.selectable_value(
                            &mut app.params.geometry_measure,
                            value.to_string(),
                            label,
                        );
                    }
                });
            ui.label("New attribute field");
            ui.text_edit_singleline(&mut app.params.geometry_field);
            if !matches!(app.params.geometry_measure.as_str(), "x" | "y") {
                ui.checkbox(
                    &mut app.params.geometry_metric,
                    "Use metres / square metres",
                );
                ui.small("Geographic layers use a local UTM projection for measurements. Best for local datasets.");
                if !app.params.geometry_metric {
                    ui.small("Measurements use the layer's coordinate units (squared for area).");
                }
            } else {
                ui.small("Centroid coordinates use the layer's CRS.");
            }
            ui.small("Writes a new layer, preserving source geometry and attributes.");
        }
        "raster_clip" | "vector_clip" => {
            ui.label("Clips to the current map view.");
        }
        "spectral_index" => {
            egui::ComboBox::from_id_salt("spectral_index")
                .selected_text(app.params.index.label())
                .show_ui(ui, |ui| {
                    for index in IndexKind::ALL {
                        ui.selectable_value(&mut app.params.index, index, index.label());
                    }
                });
            let (a, b) = app.params.index.band_labels();
            ui.add(
                egui::DragValue::new(&mut app.params.band_a)
                    .range(1..=usize::MAX)
                    .prefix(format!("{a} band: ")),
            );
            ui.add(
                egui::DragValue::new(&mut app.params.band_b)
                    .range(1..=usize::MAX)
                    .prefix(format!("{b} band: ")),
            );
            if app.params.index.needs_blue() {
                ui.add(
                    egui::DragValue::new(&mut app.params.band_blue)
                        .range(1..=usize::MAX)
                        .prefix("Blue band: "),
                );
            }
            if app.params.index == IndexKind::Savi {
                ui.add(
                    egui::DragValue::new(&mut app.params.savi_l)
                        .range(0.0..=1.0)
                        .speed(0.01)
                        .prefix("Soil adjustment L: "),
                );
            }
            ui.checkbox(
                &mut app.params.apply_sensor_scaling,
                "Apply sensor rescaling",
            );
        }
        "hillshade" | "slope" | "aspect" | "roughness" => {
            geographic_terrain_hint(ui, app);
            if matches!(tool.id, "hillshade" | "slope") {
                ui.add(
                    egui::DragValue::new(&mut app.params.z_factor)
                        .range(1e-12..=1e12)
                        .speed(0.00001)
                        .prefix("Z-factor: "),
                );
            }
            if tool.id == "hillshade" {
                ui.add(
                    egui::DragValue::new(&mut app.params.azimuth)
                        .range(0.0..=360.0)
                        .prefix("Azimuth: "),
                );
                ui.add(
                    egui::DragValue::new(&mut app.params.altitude)
                        .range(0.0..=90.0)
                        .prefix("Altitude: "),
                );
            }
            if tool.id == "slope" {
                ui.checkbox(&mut app.params.slope_percent, "Slope in percent");
            }
        }
        "buffer" => {
            ui.add(egui::DragValue::new(&mut app.params.buffer_distance).prefix("Distance: "));
            let layer_crs = app.layers.selected().and_then(|l| l.crs());
            distance_unit(ui, &mut app.params.buffer_unit, layer_crs);
            ui.add(
                egui::DragValue::new(&mut app.params.buffer_segments)
                    .range(2..=64)
                    .prefix("Segments: "),
            );
        }
        "dissolve" => field_picker(ui, app, "Dissolve field"),
        "simplify" => {
            ui.add(
                egui::DragValue::new(&mut app.params.simplify_tolerance)
                    .range(f64::EPSILON..=f64::MAX)
                    .prefix("Tolerance (CRS units): "),
            );
        }
        "vector_filter" => {
            ui.label("SQL WHERE expression");
            ui.text_edit_singleline(&mut app.params.where_clause);
        }
        "vector_export" => {
            egui::ComboBox::from_id_salt("export_format")
                .selected_text(app.params.export_format)
                .show_ui(ui, |ui| {
                    for &(driver, _) in EXPORT_FORMATS {
                        ui.selectable_value(&mut app.params.export_format, driver, driver);
                    }
                });
        }
        "rasterize" => {
            ui.add(
                egui::DragValue::new(&mut app.params.rasterize_resolution)
                    .range(f64::EPSILON..=f64::MAX)
                    .prefix("Pixel size (CRS units): "),
            );
            field_picker(ui, app, "Burn field");
            ui.small("Leave the field empty to burn a constant value of 1.");
        }
        "csv_to_layer" => {
            if let Some(path) = &app.params.csv_input {
                ui.label(path.display().to_string());
            }
            if ui.button("Choose CSV…").clicked() {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("Tables", &["csv", "tsv", "txt"])
                    .pick_file()
                {
                    match crate::console::read_csv_header(&path) {
                        Ok((headers, delimiter)) => {
                            let (x, y) = crate::console::guess_coordinate_columns(&headers)
                                .unwrap_or_default();
                            app.params.csv_x = x;
                            app.params.csv_y = y;
                            app.params.csv_headers = headers;
                            app.params.csv_delimiter = Some(delimiter);
                            app.params.csv_input = Some(path);
                        }
                        Err(e) => app.log.error(e),
                    }
                }
            }
            ui.label("X / longitude column (empty to guess)");
            ui.text_edit_singleline(&mut app.params.csv_x);
            ui.label("Y / latitude column (empty to guess)");
            ui.text_edit_singleline(&mut app.params.csv_y);
            ui.label("Coordinate CRS");
            crs_field(ui, &mut app.params.csv_crs);
        }
        _ => {
            ui.weak("No additional parameters.");
        }
    }
    if tool.produces() == LayerSource::Raster {
        ui.checkbox(&mut app.params.compress, "Compress output");
        ui.checkbox(&mut app.params.build_overviews, "Build overviews");
    }
}

fn geographic_terrain_hint(ui: &mut egui::Ui, app: &App) {
    let geographic = app
        .layers
        .selected()
        .and_then(|l| l.crs())
        .map(|c| c.is_geographic())
        .unwrap_or(false);
    if geographic {
        ui.colored_label(
            egui::Color32::from_rgb(230, 190, 110),
            "This layer is in degrees. Reproject to a metric CRS for reliable terrain analysis.",
        );
    }
}

fn distance_unit(ui: &mut egui::Ui, unit: &mut DistanceUnit, layer_crs: Option<&crs::Crs>) {
    ui.horizontal(|ui| {
        ui.selectable_value(unit, DistanceUnit::Meters, "metres");
        let label = layer_crs.map(|c| c.unit).unwrap_or("CRS units");
        ui.selectable_value(unit, DistanceUnit::CrsUnits, label);
    });
    if *unit == DistanceUnit::Meters {
        if let Some(c) = layer_crs {
            if c.is_geographic() {
                ui.small(
                    "The layer is in degrees, so GeoverseGIS will project to the local UTM zone \
                     to measure.",
                );
            }
        }
    }
}

fn field_picker(ui: &mut egui::Ui, app: &mut App, label: &str) {
    ui.label(label);
    let names: Vec<String> = app
        .layers
        .selected()
        .and_then(|l| l.as_vector())
        .map(|v| v.field_names().iter().map(|s| s.to_string()).collect())
        .unwrap_or_default();
    let width = (ui.available_width() - 8.0).clamp(80.0, 400.0);
    let target = if label.starts_with("Burn") {
        &mut app.params.rasterize_field
    } else {
        &mut app.params.dissolve_field
    };
    if names.is_empty() {
        ui.add(egui::TextEdit::singleline(target).desired_width(f32::INFINITY));
        return;
    }
    // A finite width: an infinite one makes the popup span the whole screen.
    egui::ComboBox::from_id_salt(label)
        .selected_text(if target.is_empty() {
            "(none)".to_string()
        } else {
            target.clone()
        })
        .width(width)
        .show_ui(ui, |ui| {
            if ui.selectable_label(target.is_empty(), "(none)").clicked() {
                target.clear();
            }
            for n in &names {
                if ui.selectable_label(target == n, n).clicked() {
                    *target = n.clone();
                }
            }
        });
}

fn crs_field(ui: &mut egui::Ui, value: &mut String) {
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(value)
                .hint_text("EPSG:4326")
                .desired_width(110.0),
        );
        egui::ComboBox::from_id_salt(("crs_pick", ui.id()))
            .selected_text("Presets")
            .width(70.0)
            .show_ui(ui, |ui| {
                for (code, label) in crs::COMMON_CRS {
                    if ui
                        .selectable_label(false, format!("{code} — {label}"))
                        .clicked()
                    {
                        *value = (*code).to_string();
                    }
                }
            });
    });
    let epsg = value
        .trim()
        .strip_prefix("EPSG:")
        .and_then(|v| v.parse::<u32>().ok());
    let mut zone = epsg
        .filter(|n| (32601..=32660).contains(n) || (32701..=32760).contains(n))
        .map(|n| (n % 100) as u8)
        .unwrap_or(48);
    let mut north = !epsg.is_some_and(|n| (32701..=32760).contains(&n));
    ui.horizontal_wrapped(|ui| {
        if ui.small_button("WGS 84 (lon/lat)").clicked() {
            *value = "EPSG:4326".into();
        }
        ui.label("UTM zone");
        let zone_changed = ui
            .add(egui::DragValue::new(&mut zone).range(1..=60))
            .changed();
        let hemisphere_changed = egui::ComboBox::from_id_salt(("utm_hemisphere", ui.id()))
            .selected_text(if north { "North" } else { "South" })
            .show_ui(ui, |ui| {
                let a = ui.selectable_value(&mut north, true, "North").changed();
                let b = ui.selectable_value(&mut north, false, "South").changed();
                a || b
            })
            .inner
            .unwrap_or(false);
        if zone_changed || hemisphere_changed || ui.small_button("Use UTM").clicked() {
            *value = crs::Crs::utm(zone, north).code;
        }
    });
    if epsg.is_some_and(|n| {
        n == 4326 || n == 3857 || (32601..=32660).contains(&n) || (32701..=32760).contains(&n)
    }) {
        ui.small("Ellipsoid: WGS 84 · a = 6,378,137 m · 1/f = 298.257223563");
    }
    match epsg {
        Some(4258 | 4269 | 3035 | 5070) => {
            ui.small("Ellipsoid: GRS 80 · a = 6,378,137 m · 1/f = 298.257222101");
        }
        Some(4267) => {
            ui.small("Ellipsoid: Clarke 1866 · a = 6,378,206.4 m · 1/f = 294.978698214");
        }
        Some(27700) => {
            ui.small("Ellipsoid: Airy 1830 · a = 6,377,563.396 m · 1/f = 299.3249646");
        }
        _ => {}
    }
    match crs::parse(value) {
        Ok(c) if !value.trim().is_empty() => {
            ui.small(format!("{} ({})", c.name, c.unit));
        }
        Err(e) if !value.trim().is_empty() => {
            ui.colored_label(egui::Color32::from_rgb(230, 140, 120), e.to_string());
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dock_content_does_not_expand_over_the_map() {
        let ctx = egui::Context::default();
        let mut app = App::default();
        app.assistant.messages.push(crate::ai::Message::Assistant(
            "long_content_without_spaces".repeat(100),
        ));
        app.params.where_clause = "long_expression".repeat(100);
        for tab in RightTab::ALL {
            app.right_tab = tab;
            app.active_tool = Some("vector_filter");
            for settings in [false, true] {
                app.assistant.show_settings = settings;
                for _ in 0..3 {
                    let input = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(1360.0, 900.0),
                        )),
                        ..Default::default()
                    };
                    let _ = ctx.run(input, |ctx| {
                        egui::SidePanel::left("test_layers")
                            .exact_width(230.0)
                            .show(ctx, |_| {});
                        let dock = egui::SidePanel::right("test_dock")
                            .default_width(300.0)
                            .width_range(220.0..=380.0)
                            .show(ctx, |ui| bounded_right_dock(ui, &mut app));
                        assert!(
                            dock.response.rect.width() <= 381.0,
                            "dock grew to {:?}",
                            dock.response.rect
                        );
                        assert!(ctx.available_rect().width() >= 740.0, "map lost its space");
                        egui::CentralPanel::default().show(ctx, |_| {});
                    });
                }
            }
        }
    }
}
