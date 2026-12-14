//! The assistant panel: transcript, approval cards and settings.

use eframe::egui;

use crate::ai::{Approval, KeySource, Message, Provider};
use crate::app::{Action, App};

pub fn show(ui: &mut egui::Ui, app: &mut App) -> Option<Action> {
    use crate::ai::chatgpt::Mode;
    ui.horizontal(|ui| {
        ui.selectable_value(&mut app.assistant_mode, Mode::Gis, "GIS Tools");
        ui.selectable_value(&mut app.assistant_mode, Mode::Code, "Code Changes");
    });
    if app.assistant_mode == Mode::Gis {
        let label = if app.chatgpt_enabled {
            "ChatGPT account"
        } else {
            app.assistant.provider.company()
        };
        ui.add_enabled_ui(
            !app.chatgpt.is_busy() && !app.assistant.busy && !app.jobs.is_busy(),
            |ui| {
                egui::ComboBox::from_id_salt("assistant_connection")
                    .selected_text(label)
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_label(app.chatgpt_enabled, "ChatGPT account (Codex)")
                            .clicked()
                        {
                            app.chatgpt_enabled = true;
                        }
                        for provider in Provider::ALL {
                            if ui
                                .selectable_label(
                                    !app.chatgpt_enabled && app.assistant.provider == provider,
                                    format!("{} API key", provider.company()),
                                )
                                .clicked()
                            {
                                app.chatgpt_enabled = false;
                                app.assistant.provider = provider;
                            }
                        }
                    });
            },
        );
    }
    if app.chatgpt_enabled || app.assistant_mode == Mode::Code {
        return chatgpt_panel(ui, app);
    }
    api_panel(ui, app)
}

fn api_panel(ui: &mut egui::Ui, app: &mut App) -> Option<Action> {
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

fn chatgpt_panel(ui: &mut egui::Ui, app: &mut App) -> Option<Action> {
    use crate::ai::chatgpt::Mode;
    let mode = app.assistant_mode;
    let mut action = None;
    ui.separator();
    if app.chatgpt.connected {
        ui.small(format!("Connected: {}", app.chatgpt.account));
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    !app.chatgpt.is_busy(),
                    egui::Button::new("New conversation").small(),
                )
                .clicked()
            {
                app.chatgpt.reset(mode);
            }
            if ui
                .add_enabled(
                    !app.chatgpt.is_busy() && !app.jobs.is_busy(),
                    egui::Button::new("Disconnect").small(),
                )
                .clicked()
            {
                app.chatgpt.disconnect();
            }
        });
    } else {
        if ui
            .add_enabled(
                !app.chatgpt.login_pending,
                egui::Button::new("Continue with ChatGPT"),
            )
            .clicked()
        {
            action = Some(Action::ChatGptConnect);
        }
        ui.small("Uses the local Codex CLI. Sign in in your browser; no API key is needed for this connection. Account access and plan limits apply.");
        if app.chatgpt.login_pending {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Finish sign-in in your browser.");
                if ui.small_button("Cancel").clicked() {
                    app.chatgpt.cancel_login();
                }
            });
        }
        if let Some(url) = &app.chatgpt.login_url {
            ui.hyperlink_to("Open sign-in page", url);
        }
    }
    if mode == Mode::Code {
        ui.small("Source changes have a separate conversation. Review commands and file changes below. Rebuild/restart to use changed Rust code.");
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    !app.chatgpt.is_busy(),
                    egui::Button::new("Source folder...").small(),
                )
                .clicked()
            {
                if let Some(folder) = rfd::FileDialog::new()
                    .set_directory(&app.chatgpt.workspace)
                    .pick_folder()
                {
                    app.chatgpt.workspace = folder;
                    app.chatgpt.reset(mode);
                }
            }
            ui.small(app.chatgpt.workspace.display().to_string());
        });
    } else {
        ui.small("Use GIS tools and parameters here. Results appear as temporary layers; use Save As to keep them.");
    }
    let settings_header=egui::CollapsingHeader::new("Connection settings").open(Some(app.assistant.show_settings)).show(ui,|ui|{
        ui.label("Model (blank uses your Codex default)");
        ui.add_enabled(!app.chatgpt.is_busy(),egui::TextEdit::singleline(&mut app.chatgpt.model).desired_width(ui.available_width()));
        ui.small("Install the official Codex CLI and ensure `codex` is on PATH. Codex manages authentication. Disconnect stops this connection and keeps the Codex login.");
    });
    if settings_header.header_response.clicked() {
        app.assistant.show_settings = !app.assistant.show_settings;
    }
    if let Some(error) = &app.chatgpt.error {
        ui.colored_label(egui::Color32::from_rgb(235, 140, 120), error);
    }
    let available = ui.available_height();
    egui::ScrollArea::vertical()
        .id_salt(("chatgpt_transcript", mode.index()))
        .stick_to_bottom(true)
        .max_height((available - 94.0).max(60.0))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if app.chatgpt.conversations[mode.index()].messages.is_empty() {
                ui.weak(if mode == Mode::Code {
                    "Ask to add or fix a tool in the selected source folder."
                } else {
                    "Ask about your layers, choose processing parameters, or request a calculation."
                });
            }
            for (speaker, text) in &app.chatgpt.conversations[mode.index()].messages {
                ui.add_space(5.0);
                ui.strong(speaker);
                ui.label(text);
            }
            for (index, approval) in app
                .chatgpt
                .approvals
                .iter()
                .enumerate()
                .filter(|(_, a)| a.mode == mode)
            {
                ui.separator();
                ui.strong(&approval.title);
                egui::CollapsingHeader::new("Details")
                    .id_salt(("codex_approval", index))
                    .show(ui, |ui| {
                        let mut detail = approval.detail.clone();
                        ui.add(
                            egui::TextEdit::multiline(&mut detail)
                                .code_editor()
                                .interactive(false)
                                .desired_width(ui.available_width())
                                .desired_rows(8),
                        );
                    });
                ui.horizontal(|ui| {
                    if ui.button("Approve").clicked() {
                        action = Some(Action::ChatGptDecision(index, true));
                    }
                    if ui.button("Decline").clicked() {
                        action = Some(Action::ChatGptDecision(index, false));
                    }
                });
            }
        });
    if let Some(active) = app.chatgpt.active {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.small(format!("Working in {}", active.label()));
            if ui.small_button("Stop").clicked() {
                action = Some(Action::ChatGptStop);
            }
        });
    }
    let draft = &mut app.chatgpt.conversations[mode.index()].draft;
    let response = ui.add(
        egui::TextEdit::multiline(draft)
            .id(egui::Id::new(("chatgpt_draft", mode.index())))
            .desired_rows(2)
            .desired_width(ui.available_width())
            .hint_text(if mode == Mode::Code {
                "Describe a source-code change..."
            } else {
                "Ask about your layers..."
            }),
    );
    let enter =
        response.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift);
    let ready = app.chatgpt.connected && !app.chatgpt.is_busy();
    let clicked = ui.add_enabled(ready, egui::Button::new("Send")).clicked();
    if ready && (enter || clicked) {
        let text = std::mem::take(&mut app.chatgpt.conversations[mode.index()].draft);
        if !text.trim().is_empty() {
            action = Some(Action::ChatGptAsk(mode, text.trim_end().to_string()));
        }
    }
    action
}

#[cfg(test)]
mod mode_tests {
    use super::*;
    #[test]
    fn gis_and_code_drafts_accept_input_without_mixing_before_login() {
        use crate::ai::chatgpt::Mode;
        let ctx = egui::Context::default();
        let mut app = App::default();
        let input = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(360.0, 850.0),
            )),
            ..Default::default()
        };
        for (mode, text) in [
            (Mode::Gis, "buffer 500 metres"),
            (Mode::Code, "add a tool to the Rust source"),
        ] {
            app.assistant_mode = mode;
            let mut id = None;
            let _ = ctx.run(input(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    id = Some(egui::Id::new(("chatgpt_draft", mode.index())));
                    show(ui, &mut app);
                });
            });
            ctx.memory_mut(|m| m.request_focus(id.unwrap()));
            let mut typing = input();
            typing.events.push(egui::Event::Text(text.into()));
            let _ = ctx.run(typing, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    show(ui, &mut app);
                });
            });
            assert_eq!(app.chatgpt.conversations[mode.index()].draft, text);
        }
        assert_eq!(app.chatgpt.conversations[0].draft, "buffer 500 metres");
        assert_eq!(
            app.chatgpt.conversations[1].draft,
            "add a tool to the Rust source"
        );
        assert!(!app.chatgpt.connected);
    }
}
