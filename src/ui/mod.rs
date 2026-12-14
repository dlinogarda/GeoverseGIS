//! User interface: panels, the map canvas, and modal windows.

pub mod assistant;
pub mod console;
pub mod map;
pub mod palette;
pub mod panels;
pub mod ribbon;

use eframe::egui;

/// A dark theme tuned so that map data, not chrome, carries the contrast.
pub fn apply_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = egui::Color32::from_rgb(29, 37, 46);
    visuals.window_fill = egui::Color32::from_rgb(33, 42, 53);
    visuals.extreme_bg_color = egui::Color32::from_rgb(12, 18, 25);
    visuals.widgets.noninteractive.bg_stroke.color = egui::Color32::from_rgb(50, 62, 75);
    visuals.widgets.inactive.bg_fill = egui::Color32::from_rgb(38, 49, 62);
    visuals.widgets.hovered.bg_fill = egui::Color32::from_rgb(51, 70, 91);
    visuals.widgets.active.bg_fill = egui::Color32::from_rgb(56, 83, 111);
    visuals.selection.bg_fill = egui::Color32::from_rgb(45, 77, 109);
    visuals.override_text_color = Some(egui::Color32::from_rgb(214, 222, 232));
    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = egui::vec2(6.0, 4.0);
    style.spacing.button_padding = egui::vec2(8.0, 4.0);
    ctx.set_style(style);
}
