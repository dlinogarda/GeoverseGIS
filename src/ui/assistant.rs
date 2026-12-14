//! The assistant panel: transcript, approval cards and settings.

use eframe::egui;

use crate::ai::{Approval, KeySource, Message, Provider};
use crate::app::{Action, App};

pub fn show(ui: &mut egui::Ui, app: &mut App) -> Option<Action> {
    let mut action = None;

    ui.horizontal(|ui| {
        egui::ComboBox::from_id_salt("ai_provider")
            .selected_text(app.assistant.provider.label())
            .width(84.0)
            .show_ui(ui, |ui| {
                for p in Provider::ALL {
                    ui.selectable_value(&mut app.assistant.provider, p, p.label());
                }
            });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.small_button("⚙").on_hover_text("Settings").clicked() {
                app.assistant.show_settings = !app.assistant.show_settings;
            }
            if ui
                .add_enabled(!app.assistant.is_empty(), egui::Button::new("⟲").small())
                .on_hover_text("New conversation")
                .clicked()
            {
                app.assistant.clear();
            }
        });
    });

    if app.assistant.show_settings {
        settings(ui, app);
        ui.separator();
    }

    if !app.assistant.ready() {
        ui.add_space(6.0);
        let provider = app.assistant.provider;
        ui.label(format!(
            "No API key for {}. Add one in settings, or set {} before launching \
             GeoverseGIS.",
            provider.company(),
            provider.env_var()
        ));
        ui.hyperlink_to(
            format!("Get a {} key", provider.company()),
            provider.console_url(),
        );
        ui.add_space(6.0);
    }

    // Transcript.
    let available = ui.available_height();
    egui::ScrollArea::vertical()
        .id_salt("assistant_log")
        .stick_to_bottom(true)
        .max_height((available - 86.0).max(60.0))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if app.assistant.messages.is_empty() {
                ui.add_space(8.0);
                ui.weak(
                    "Ask about the open layers, or describe what you want done.\n\n\
                     Anything that writes a file or changes the project is shown \
                     here for approval before it runs.",
                );
                ui.add_space(8.0);
                for example in [
                    "What is in the layers I have open?",
                    "Buffer the roads layer by 500 m",
                    "Why does my NDVI look wrong?",
                ] {
                    if ui.small_button(example).clicked() {
                        app.assistant.draft = example.to_string();
                    }
                }
                return;
            }

            // Indices are captured first; the decision below needs &mut.
            let mut decisions: Vec<(String, bool)> = Vec::new();
            let mut expand: Option<String> = None;

            for message in &app.assistant.messages {
                match message {
                    Message::User(text) => {
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                egui::RichText::new("You")
                                    .strong()
                                    .color(egui::Color32::from_rgb(130, 180, 230)),
                            );
                        });
                        ui.label(text);
                    }
                    Message::Assistant(text) => {
                        ui.add_space(6.0);
                        ui.label(
                            egui::RichText::new(app.assistant.provider.label())
                                .strong()
                                .color(egui::Color32::from_rgb(150, 205, 170)),
                        );
                        ui.label(text);
                    }
                    Message::ToolRan { summary, ok } => {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(egui::RichText::new(if *ok { "✓" } else { "✕" }).color(
                                if *ok {
                                    egui::Color32::from_rgb(130, 205, 150)
                                } else {
                                    egui::Color32::from_rgb(235, 120, 110)
                                },
                            ));
                            ui.weak(egui::RichText::new(summary).size(11.5));
                        });
                    }
                    Message::Awaiting(pending) => {
                        approval_card(ui, pending, &mut decisions, &mut expand);
                    }
                    Message::Error(text) => {
                        ui.add_space(4.0);
                        ui.colored_label(egui::Color32::from_rgb(235, 120, 110), text);
                    }
                    Message::Note(text) => {
                        ui.add_space(4.0);
                        ui.weak(text);
                    }
                }
            }

            if let Some(id) = expand {
                for p in app.assistant.pending.iter_mut() {
                    if p.call.id == id {
                        p.expanded = !p.expanded;
                    }
                }
                for m in app.assistant.messages.iter_mut() {
                    if let Message::Awaiting(p) = m {
                        if p.call.id == id {
                            p.expanded = !p.expanded;
                        }
                    }
                }
            }
            for (id, approved) in decisions {
                if let Some(index) = app.assistant.pending.iter().position(|p| p.call.id == id) {
                    action = Some(Action::AssistantDecision { index, approved });
                }
            }
        });

    ui.separator();

    // Composer.
    let busy = app.assistant.busy;
    ui.horizontal(|ui| {
        let field = ui.add_enabled(
            !busy,
            egui::TextEdit::multiline(&mut app.assistant.draft)
                .desired_rows(2)
                .desired_width(ui.available_width() - 64.0)
                .hint_text(if busy {
                    "Thinking…"
                } else {
                    "Ask anything…"
                }),
        );
        // Enter sends, Shift+Enter inserts a newline — the convention
        // everywhere else a message box appears.
        let send_key = field.has_focus()
            && ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift);
        let clicked = ui.add_enabled(!busy, egui::Button::new("Send")).clicked();
        if (clicked || send_key) && !app.assistant.draft.trim().is_empty() {
            let text = std::mem::take(&mut app.assistant.draft)
                .trim_end()
                .to_string();
            action = Some(Action::AssistantAsk(text));
        }
    });

    ui.horizontal(|ui| {
        if busy && ui.small_button("Stop").clicked() {
            app.assistant.cancel();
        }
        if let Some((input, output)) = app.assistant.last_usage {
            ui.weak(egui::RichText::new(format!("{input} in · {output} out")).size(10.0));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.weak(egui::RichText::new(app.assistant.config().model.clone()).size(10.0));
        });
    });

    action
}

/// The card that asks before a write happens.
fn approval_card(
    ui: &mut egui::Ui,
    pending: &crate::ai::PendingCall,
    decisions: &mut Vec<(String, bool)>,
    expand: &mut Option<String>,
) {
    let (border, tag) = match pending.state {
        Approval::Pending => (egui::Color32::from_rgb(230, 190, 110), "Needs approval"),
        Approval::Approved => (egui::Color32::from_rgb(130, 205, 150), "Approved"),
        Approval::Declined => (egui::Color32::from_gray(110), "Declined"),
    };

    ui.add_space(6.0);
    egui::Frame::group(ui.style())
        .stroke(egui::Stroke::new(1.0_f32, border))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(tag).size(10.0).color(border));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .small_button(if pending.expanded { "Hide" } else { "Details" })
                        .clicked()
                    {
                        *expand = Some(pending.call.id.clone());
                    }
                });
            });
            ui.label(pending.call.summary());

            // Overwriting is the one consequence that cannot be undone, so
            // it is called out rather than left in the argument list.
            if let Some(path) = pending.call.overwrites() {
                ui.colored_label(
                    egui::Color32::from_rgb(235, 150, 120),
                    format!("This replaces the existing {}", path.display()),
                );
            }

            if pending.expanded {
                ui.add_space(4.0);
                ui.add(
                    egui::TextEdit::multiline(&mut pending.call.detail().as_str())
                        .code_editor()
                        .desired_width(f32::INFINITY)
                        .desired_rows(5),
                );
            }

            if pending.state == Approval::Pending {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui.button("Approve").clicked() {
                        decisions.push((pending.call.id.clone(), true));
                    }
                    if ui.button("Decline").clicked() {
                        decisions.push((pending.call.id.clone(), false));
                    }
                });
            }
        });
}

fn settings(ui: &mut egui::Ui, app: &mut App) {
    let provider = app.assistant.provider;
    ui.add_space(4.0);
    egui::Grid::new("ai_settings")
        .num_columns(2)
        .spacing([8.0, 6.0])
        .show(ui, |ui| {
            ui.label("Model");
            let config = app.assistant.config_mut();
            egui::ComboBox::from_id_salt("ai_model")
                .selected_text(config.model.clone())
                .width(190.0)
                .show_ui(ui, |ui| {
                    for model in provider.suggested_models() {
                        ui.selectable_value(&mut config.model, model.to_string(), *model);
                    }
                });
            ui.end_row();

            ui.label("");
            ui.add(
                egui::TextEdit::singleline(&mut app.assistant.config_mut().model)
                    .hint_text("or type a model name")
                    .desired_width(190.0),
            );
            ui.end_row();

            ui.label("API key");
            let config = app.assistant.config_mut();
            ui.add(
                egui::TextEdit::singleline(&mut config.api_key)
                    .password(true)
                    .hint_text(provider.env_var())
                    .desired_width(190.0),
            );
            ui.end_row();
        });

    let source = app.assistant.config().source;
    ui.weak(
        egui::RichText::new(match source {
            KeySource::Environment => format!(
                "Read from {}. Keys are never written to disk.",
                provider.env_var()
            ),
            _ => "Kept for this session only — never written to disk, and not saved \
                  into project files."
                .to_string(),
        })
        .size(10.0),
    );
    ui.add_space(4.0);
}
