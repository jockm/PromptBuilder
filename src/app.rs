use crate::config::{
    default_rule_presets, BackendKind, ModelOptions, RulePreset, ThinkMode, CODING_XML_RULES,
};
use crate::core::{split_thinking, AppCore, FileSelection, OutlineItem};
use crate::directives::{
    apply_changes_with_undo, build_preview, execute_directives, parse_changes, parse_directives,
    undo_snapshot, ChangePreview, CodeChange, Directive,
};
use crate::markdown;
use crate::ollama::ChatMessage;
use crate::runner::{self, WakeFn};
use crate::secrets;
use crate::theme;
use crate::tree::TreeNode;
use eframe::egui;
use std::collections::BTreeMap;
use std::ops::{Deref, DerefMut};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

const MIN_ZOOM: f32 = 0.75;
const MAX_ZOOM: f32 = 2.0;
const ZOOM_STEP: f32 = 0.1;

fn egui_wake(ctx: &egui::Context) -> WakeFn {
    let c = ctx.clone();
    Arc::new(move || c.request_repaint())
}

struct ApplyModalState {
    changes: Vec<CodeChange>,
    previews: Vec<ChangePreview>,
}

struct PasteModalState {
    text: String,
    include_current_prompt: bool,
}

pub struct PromptBuilderApp {
    core: AppCore,
    ui_initialized: bool,
    show_api_key: bool,
    api_key_draft: String,
    new_preset_name: String,
    focus_outline_idx: Option<usize>,
    apply_modal: Option<ApplyModalState>,
    paste_modal: Option<PasteModalState>,
}

impl Deref for PromptBuilderApp {
    type Target = AppCore;
    fn deref(&self) -> &Self::Target {
        &self.core
    }
}

impl DerefMut for PromptBuilderApp {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.core
    }
}

impl PromptBuilderApp {
    pub fn new() -> Self {
        Self {
            core: AppCore::new(),
            ui_initialized: false,
            show_api_key: false,
            api_key_draft: String::new(),
            new_preset_name: String::new(),
            focus_outline_idx: None,
            apply_modal: None,
            paste_modal: None,
        }
    }

    fn apply_theme(&self, ctx: &egui::Context) {
        theme::apply_theme(ctx, self.config.dark_mode);
    }

    fn set_zoom(&mut self, ctx: &egui::Context, new_zoom: f32) {
        let clamped = ((new_zoom * 100.0).round() / 100.0).clamp(MIN_ZOOM, MAX_ZOOM);
        self.config.zoom_factor = clamped;
        ctx.set_zoom_factor(clamped);
        self.config.save();
    }

    fn refresh_models(&mut self, ctx: Option<&egui::Context>) {
        self.core.refresh_models(ctx.map(egui_wake));
    }

    fn refresh_ps(&mut self, ctx: Option<&egui::Context>) {
        self.core.refresh_ps(ctx.map(egui_wake));
    }

    fn trigger_unload(&mut self, ctx: &egui::Context) {
        self.core.trigger_unload(Some(egui_wake(ctx)));
    }

    fn trigger_send(&mut self, ctx: &egui::Context) {
        self.core.trigger_send(Some(egui_wake(ctx)));
    }

    fn send_to_backend(&mut self, ctx: &egui::Context) {
        self.core.send_to_backend(Some(egui_wake(ctx)));
    }

    fn poll_events(&mut self, ctx: &egui::Context) {
        self.core.poll_events(Some(egui_wake(ctx)));
    }

    fn render_tree_nodes(
        ui: &mut egui::Ui,
        nodes: &[TreeNode],
        selections: &mut BTreeMap<PathBuf, FileSelection>,
    ) {
        for node in nodes {
            if node.is_dir {
                egui::CollapsingHeader::new(format!("📁 {}", node.name))
                    .id_salt(&node.path)
                    .default_open(false)
                    .show(ui, |ui| {
                        Self::render_tree_nodes(ui, &node.children, selections);
                    });
            } else {
                let entry = selections
                    .entry(node.path.clone())
                    .or_insert_with(|| FileSelection {
                        selected: false,
                        line_range: String::new(),
                        approx_tokens: node.approx_tokens,
                    });

                ui.horizontal(|ui| {
                    ui.set_min_width(ui.available_width());
                    ui.checkbox(&mut entry.selected, &node.name);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if entry.selected {
                            ui.add(
                                egui::TextEdit::singleline(&mut entry.line_range)
                                    .desired_width(64.0)
                                    .hint_text("start-end"),
                            );
                        }
                        ui.label(
                            egui::RichText::new(format!("~{}t", entry.approx_tokens))
                                .small()
                                .weak(),
                        );
                    });
                });
            }
        }
    }
}

impl eframe::App for PromptBuilderApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let was_streaming_before_poll = self.is_streaming;
        if !self.ui_initialized {
            theme::setup_fonts(ctx);
            self.apply_theme(ctx);
            ctx.set_zoom_factor(self.core.config.zoom_factor);
            self.ui_initialized = true;
        } else {
            let current_zoom = ctx.zoom_factor();
            if (current_zoom - self.core.config.zoom_factor).abs() > 0.005 {
                self.set_zoom(ctx, current_zoom);
            }
        }

        self.poll_events(ctx);
        if self.last_ps_poll.elapsed() >= Duration::from_secs(10) && !self.is_streaming {
            self.refresh_ps(Some(ctx));
        }
        if self.is_loading_models || self.is_streaming {
            ctx.request_repaint_after(Duration::from_millis(200));
        }

        // Global Cmd+Enter / Ctrl+Enter to send (when no modal is open)
        if self.apply_modal.is_none() && self.paste_modal.is_none() {
            let send_shortcut =
                ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter));
            if send_shortcut {
                self.trigger_send(ctx);
            }
        }

        let is_ollama = self.core.config.backend == BackendKind::Ollama;
        let pal = theme::palette(self.core.config.dark_mode);

        // Top Header Bar
        let header_frame = egui::Frame::side_top_panel(&ctx.style())
            .inner_margin(egui::Margin::symmetric(12.0, 8.0));
        egui::TopBottomPanel::top("header")
            .frame(header_frame)
            .show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    // Backend switcher
                    let prev_backend = self.core.config.backend;
                    egui::ComboBox::from_id_salt("backend_selector")
                        .width(128.0)
                        .selected_text(self.core.config.backend.label())
                        .show_ui(ui, |ui| {
                            for kind in BackendKind::ALL {
                                ui.selectable_value(&mut self.core.config.backend, kind, kind.label());
                            }
                        });
                    if self.core.config.backend != prev_backend {
                        self.core.config.save();
                        self.api_key_draft.clear();
                        self.reload_active_key();
                        self.core.models.clear();
                        self.running_models.clear();
                        self.refresh_models(Some(ctx));
                        self.refresh_ps(Some(ctx));
                    }

                    let url_resp = ui.add(
                        egui::TextEdit::singleline(self.core.config.active_url_mut())
                            .desired_width(175.0),
                    );
                    if url_resp.lost_focus() {
                        self.core.config.save();
                        self.api_key_draft.clear();
                        self.reload_active_key();
                    }

                    if ui.button("Refresh").clicked() {
                        self.core.config.save();
                        self.reload_active_key();
                        self.refresh_models(Some(ctx));
                        self.refresh_ps(Some(ctx));
                    }

                    ui.separator();
                    ui.label("Model:");
                    let prev_model = self.core.config.selected_model.clone();
                    egui::ComboBox::from_id_salt("model_selector")
                        .selected_text(if self.core.config.selected_model.is_empty() {
                            "(none)"
                        } else {
                            &self.core.config.selected_model
                        })
                        .show_ui(ui, |ui| {
                            for m in &self.core.models {
                                ui.selectable_value(&mut self.core.config.selected_model, m.clone(), m);
                            }
                        });
                    if self.core.config.selected_model != prev_model {
                        self.core.config.save();
                    }

                    let unload_tip = if is_ollama {
                        "Immediately unload selected model from RAM/VRAM"
                    } else {
                        "Unload is only supported on Ollama (llamafile manages its own model process)"
                    };
                    if ui
                        .add_enabled(
                            is_ollama
                                && !self.is_streaming
                                && !self.core.config.selected_model.is_empty(),
                            egui::Button::new("Unload"),
                        )
                        .on_hover_text(unload_tip)
                        .clicked()
                    {
                        self.trigger_unload(ctx);
                    }

                });

                ui.add_space(4.0);

                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), ui.spacing().interact_size.y),
                    egui::Layout::right_to_left(egui::Align::Center).with_main_wrap(true),
                    |ui| {
                        if ui
                            .add_enabled(!self.is_streaming, egui::Button::new("Delete"))
                            .on_hover_text("Delete current conversation from disk")
                            .clicked()
                        {
                            self.delete_active_conversation();
                        }

                        if ui
                            .add_enabled(!self.is_streaming, egui::Button::new("Clear"))
                            .clicked()
                        {
                            self.active_conv_mut().messages.clear();
                            self.active_conv_mut().title = "New conversation".to_string();
                            self.save_active_conv();
                            self.auto_fetch_count = 0;
                            self.last_metrics = None;
                            self.status = "Cleared conversation".to_string();
                        }

                        if ui
                            .add_enabled(!self.is_streaming, egui::Button::new("New"))
                            .clicked()
                        {
                            self.new_conversation();
                        }

                        let current_title = self.active_conv().title.clone();
                        let mut switch_idx: Option<usize> = None;
                        egui::ComboBox::from_id_salt("conv_selector")
                            .width(150.0)
                            .selected_text(current_title)
                            .show_ui(ui, |ui| {
                                for (i, conv) in self.conversations.iter().enumerate() {
                                    let label = format!("{} ({})", conv.title, conv.messages.len());
                                    if ui
                                        .selectable_label(i == self.active_conv_idx, label)
                                        .clicked()
                                        && !self.is_streaming
                                    {
                                        switch_idx = Some(i);
                                    }
                                }
                            });
                        if let Some(i) = switch_idx {
                            self.active_conv_idx = i;
                            self.auto_fetch_count = 0;
                            self.last_metrics = None;
                        }
                    },
                );

                ui.add_space(4.0);

                // Live /api/ps (Ollama) or /props / /health (llamafile) status strip + optional API Key
                ui.horizontal(|ui| {
                    let status_label = if is_ollama { "Loaded:" } else { "Server:" };
                    ui.label(egui::RichText::new(status_label).small().strong());
                    if self.running_models.is_empty() {
                        let empty_msg = if is_ollama {
                            "(none in memory)"
                        } else {
                            "(not reachable)"
                        };
                        ui.label(egui::RichText::new(empty_msg).small().weak());
                    } else {
                        let badges: Vec<String> = self
                            .running_models
                            .iter()
                            .map(|m| m.format_badge())
                            .collect();
                        ui.label(egui::RichText::new(badges.join("  |  ")).small().weak());
                    }
                    if ui
                        .small_button("↻")
                        .on_hover_text("Refresh server status")
                        .clicked()
                    {
                        self.refresh_ps(Some(ctx));
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let cur_norm = secrets::normalize_url(self.core.config.active_url());
                        let linked_target = self.core.config.linked_target(&cur_norm).map(str::to_string);
                        let has_own_key = linked_target.is_none() && self.core.config.has_saved_key(&cur_norm);
                        let other_key_urls: Vec<String> = self.core
                            .config
                            .saved_key_urls
                            .iter()
                            .filter(|u| **u != cur_norm)
                            .cloned()
                            .collect();

                        if let Some(target) = &linked_target {
                            if ui
                                .small_button("Unlink")
                                .on_hover_text("Stop reusing this URL's key")
                                .clicked()
                            {
                                self.core.config.key_links.remove(&cur_norm);
                                self.core.config.save();
                                self.force_reload_active_key();
                                self.refresh_models(Some(ctx));
                                self.refresh_ps(Some(ctx));
                            }
                            ui.label(
                                egui::RichText::new(format!("🔒 Using key from {target}"))
                                    .small()
                                    .weak(),
                            )
                            .on_hover_text("Key is read directly from OS Keychain in memory and never exposed");
                        } else {
                            if has_own_key
                                && ui
                                    .small_button("Clear")
                                    .on_hover_text("Remove saved key for this URL from OS Keychain")
                                    .clicked()
                            {
                                match secrets::delete_key(&cur_norm) {
                                    Ok(()) => {
                                        self.core.config.remove_saved_key(&cur_norm);
                                        self.core.config.save();
                                        self.api_key_draft.clear();
                                        self.force_reload_active_key();
                                        self.status = "Removed API key from OS Keychain".to_string();
                                        self.refresh_models(Some(ctx));
                                        self.refresh_ps(Some(ctx));
                                    }
                                    Err(e) => {
                                        self.status = format!("Error: {e}");
                                    }
                                }
                            }

                            let save_clicked = ui
                                .add_enabled(
                                    !self.api_key_draft.trim().is_empty(),
                                    egui::Button::new("Save").small(),
                                )
                                .on_hover_text("Save API key for this URL to OS Keychain")
                                .clicked();

                            let toggle_lbl = if self.show_api_key { "Hide" } else { "Show" };
                            if ui
                                .small_button(toggle_lbl)
                                .on_hover_text("Show or mask typed key")
                                .clicked()
                            {
                                self.show_api_key = !self.show_api_key;
                            }

                            let hint = if has_own_key {
                                "🔒 Saved in Keychain (type to replace)"
                            } else {
                                "optional Bearer key"
                            };
                            let key_resp = ui
                                .add(
                                    egui::TextEdit::singleline(&mut self.api_key_draft)
                                        .id(egui::Id::new("api_key_input"))
                                        .password(!self.show_api_key)
                                        .desired_width(165.0)
                                        .hint_text(hint),
                                )
                                .on_hover_text(
                                    "Stored per-URL in your OS Keychain (press Enter or Save)",
                                );

                            let enter_pressed =
                                key_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                            if (save_clicked || enter_pressed) && !self.api_key_draft.trim().is_empty() {
                                match secrets::set_key(&cur_norm, &self.api_key_draft) {
                                    Ok(()) => {
                                        self.core.config.record_saved_key(&cur_norm);
                                        self.core.config.save();
                                        self.api_key_draft.clear();
                                        self.force_reload_active_key();
                                        self.status = "Saved API key to OS Keychain".to_string();
                                        self.refresh_models(Some(ctx));
                                        self.refresh_ps(Some(ctx));
                                    }
                                    Err(e) => {
                                        self.status = format!("Error: {e}");
                                    }
                                }
                            }
                        }

                        if !other_key_urls.is_empty() {
                            let mut chosen = linked_target.clone();
                            let combo_label = match &chosen {
                                None => "Own key".to_string(),
                                Some(_) => "Linked".to_string(),
                            };
                            egui::ComboBox::from_id_salt("key_source_selector")
                                .width(78.0)
                                .selected_text(combo_label)
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(&mut chosen, None, "Own key");
                                    for other in &other_key_urls {
                                        ui.selectable_value(
                                            &mut chosen,
                                            Some(other.clone()),
                                            format!("Use: {other}"),
                                        );
                                    }
                                });
                            if chosen != linked_target {
                                match chosen {
                                    Some(target) => {
                                        self.core.config.key_links.insert(cur_norm.clone(), target);
                                    }
                                    None => {
                                        self.core.config.key_links.remove(&cur_norm);
                                    }
                                }
                                self.core.config.save();
                                self.api_key_draft.clear();
                                self.force_reload_active_key();
                                self.refresh_models(Some(ctx));
                                self.refresh_ps(Some(ctx));
                            }
                        }

                        ui.label(egui::RichText::new("API Key:").small().weak());
                    });
                });
            });

        // Bottom Status Bar + Metrics + Paste Reply + Undo + Theme & Zoom
        let footer_frame = egui::Frame::side_top_panel(&ctx.style())
            .inner_margin(egui::Margin::symmetric(12.0, 6.0));
        egui::TopBottomPanel::bottom("status_bar")
            .frame(footer_frame)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let is_err = self.status.starts_with("Error")
                        || self.status.starts_with("Backend error")
                        || self.status.starts_with("Ollama error")
                        || self.status.starts_with("Apply failed")
                        || self.status.starts_with("Save failed")
                        || self.status.starts_with("Undo failed");
                    let text = if is_err {
                        egui::RichText::new(&self.status).small().color(pal.danger)
                    } else {
                        egui::RichText::new(&self.status).small().weak()
                    };
                    ui.label(text);

                    if let Some(m) = &self.last_metrics {
                        let summary = m.format_summary();
                        if !summary.is_empty() {
                            ui.separator();
                            ui.label(egui::RichText::new(summary).small().weak());
                        }
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let theme_label = if self.core.config.dark_mode {
                            "☀ Light"
                        } else {
                            "🌙 Dark"
                        };
                        if ui
                            .small_button(theme_label)
                            .on_hover_text("Toggle light/dark theme")
                            .clicked()
                        {
                            self.core.config.dark_mode = !self.core.config.dark_mode;
                            self.apply_theme(ctx);
                            self.core.config.save();
                        }

                        ui.separator();

                        let zoom_hint = if cfg!(target_os = "macos") {
                            "Zoom (⌘+ / ⌘- / ⌘0)"
                        } else {
                            "Zoom (Ctrl+ / Ctrl- / Ctrl+0)"
                        };
                        if ui.small_button("A+").on_hover_text(zoom_hint).clicked() {
                            let next = self.core.config.zoom_factor + ZOOM_STEP;
                            self.set_zoom(ctx, next);
                        }
                        let pct = (self.core.config.zoom_factor * 100.0).round() as i32;
                        if ui
                            .small_button(format!("{pct}%"))
                            .on_hover_text("Reset zoom to 100%")
                            .clicked()
                        {
                            self.set_zoom(ctx, 1.0);
                        }
                        if ui.small_button("A-").on_hover_text(zoom_hint).clicked() {
                            let next = self.core.config.zoom_factor - ZOOM_STEP;
                            self.set_zoom(ctx, next);
                        }

                        ui.separator();

                        if ui
                            .add_enabled(
                                !self.is_streaming,
                                egui::Button::new("Paste Reply...").small(),
                            )
                            .on_hover_text(
                                "Paste a response from an external LLM (e.g. Gemini) into the transcript",
                            )
                            .clicked()
                        {
                            let has_outgoing = !self.build_user_prompt().trim().is_empty();
                            self.paste_modal = Some(PasteModalState {
                                text: String::new(),
                                include_current_prompt: has_outgoing,
                            });
                        }

                        if !self.undo_stack.is_empty()
                            && ui
                                .small_button("Undo Apply")
                                .on_hover_text("Revert the most recent Apply operation")
                                .clicked()
                        {
                            if let Some(snap) = self.undo_stack.pop() {
                                match undo_snapshot(&snap) {
                                    Ok(n) => {
                                        self.reload_file_tree();
                                        self.status = format!("Reverted {n} file(s)");
                                    }
                                    Err(e) => {
                                        self.status = format!("Undo failed: {e}");
                                    }
                                }
                            }
                        }
                    });
                });
            });

        // Left Column: Standing Rules + Model Options + Project Tree + Outline Editor + Copy/Send/Stop
        if was_streaming_before_poll && !self.is_streaming && self.core.config.notify_on_complete {
            let is_focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
            if !is_focused {
                ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(
                    egui::UserAttentionType::Critical,
                ));
            }
        }
        if let Some(act) = ctx.data_mut(|d| {
            let id = egui::Id::new("pending_run_card_action");
            let v = d.get_temp::<RunCardAction>(id);
            if v.is_some() {
                d.remove::<RunCardAction>(id);
            }
            v
        }) {
            match act {
                RunCardAction::Insert(xml) => {
                    if self.outline.len() == 1 && self.outline[0].text.trim().is_empty() {
                        self.outline[0].text = xml;
                        self.focus_outline_idx = Some(0);
                    } else {
                        self.outline.push(OutlineItem { indent: 0, text: xml });
                        self.focus_outline_idx = Some(self.outline.len() - 1);
                    }
                    self.status = "Inserted <output> into prompt outline.".to_string();
                }
                RunCardAction::Send(xml) => {
                    if !self.is_streaming {
                        self.auto_fetch_count = 0;
                        self.active_conv_mut().messages.push(ChatMessage { role: "user".to_string(), content: xml, metrics: None });
                        self.save_active_conv();
                        self.send_to_backend(ctx);
                    }
                }
            }
        }
        let max_left_width = (ctx.screen_rect().width() - 280.0).max(360.0);
        let left_frame = egui::Frame::side_top_panel(&ctx.style())
            .inner_margin(egui::Margin::symmetric(12.0, 10.0));
        egui::SidePanel::left("left_pane")
            .frame(left_frame)
            .default_width(460.0)
            .min_width(360.0)
            .max_width(max_left_width)
            .resizable(true)
            .show(ctx, |ui| {
                // Collapsible Standing Rules with Presets
                egui::CollapsingHeader::new(egui::RichText::new("Standing Rules").strong())
                    .default_open(false)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label("Preset:");
                            let mut selected_preset = self.core.config.active_preset.clone();
                            egui::ComboBox::from_id_salt("preset_selector")
                                .selected_text(&selected_preset)
                                .show_ui(ui, |ui| {
                                    for p in &self.core.config.rule_presets {
                                        ui.selectable_value(
                                            &mut selected_preset,
                                            p.name.clone(),
                                            &p.name,
                                        );
                                    }
                                });
                            if selected_preset != self.core.config.active_preset {
                                if let Some(found) = self.core
                                    .config
                                    .rule_presets
                                    .iter()
                                    .find(|p| p.name == selected_preset)
                                {
                                    self.core.config.standing_rules = found.content.clone();
                                    self.core.config.active_preset = selected_preset;
                                    self.core.config.save();
                                }
                            }

                            if ui
                                .small_button("Reset")
                                .on_hover_text("Reset built-in presets to defaults")
                                .clicked()
                            {
                                self.core.config.rule_presets = default_rule_presets();
                                self.core.config.active_preset = "Coding (XML)".to_string();
                                self.core.config.standing_rules = CODING_XML_RULES.to_string();
                                self.core.config.save();
                            }

                            let is_builtin = matches!(
                                self.core.config.active_preset.as_str(),
                                "Coding (XML)" | "Code Review" | "Plain Chat"
                            );
                            if !is_builtin && ui.small_button("Delete").clicked() {
                                let name = self.core.config.active_preset.clone();
                                self.core.config.rule_presets.retain(|p| p.name != name);
                                if let Some(first) = self.core.config.rule_presets.first() {
                                    self.core.config.active_preset = first.name.clone();
                                    self.core.config.standing_rules = first.content.clone();
                                }
                                self.core.config.save();
                            }
                        });

                        let resp = ui.add(
                            egui::TextEdit::multiline(&mut self.core.config.standing_rules)
                                .desired_rows(7)
                                .desired_width(f32::INFINITY)
                                .font(egui::TextStyle::Monospace),
                        );
                        if resp.changed() {
                            if let Some(p) = self.core
                                .config
                                .rule_presets
                                .iter_mut()
                                .find(|p| p.name == self.core.config.active_preset)
                            {
                                p.content = self.core.config.standing_rules.clone();
                            }
                            self.core.config.save();
                        }

                        ui.horizontal(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.new_preset_name)
                                    .desired_width(140.0)
                                    .hint_text("New preset name..."),
                            );
                            if ui.small_button("+ Save As").clicked() {
                                let name = self.new_preset_name.trim().to_string();
                                if !name.is_empty() {
                                    if let Some(existing) = self.core
                                        .config
                                        .rule_presets
                                        .iter_mut()
                                        .find(|p| p.name == name)
                                    {
                                        existing.content = self.core.config.standing_rules.clone();
                                    } else {
                                        self.core.config.rule_presets.push(RulePreset {
                                            name: name.clone(),
                                            content: self.core.config.standing_rules.clone(),
                                        });
                                    }
                                    self.core.config.active_preset = name;
                                    self.new_preset_name.clear();
                                    self.core.config.save();
                                }
                            }
                        });
                    });

                // Collapsible Model Options (num_ctx, think, sampling)
                egui::CollapsingHeader::new(egui::RichText::new("Model Options").strong())
                    .default_open(false)
                    .show(ui, |ui| {
                        let mut changed = false;

                        ui.add_enabled_ui(is_ollama, |ui| {
                            ui.horizontal(|ui| {
                                ui.label("Context (num_ctx):").on_disabled_hover_text(
                                    "Set context size via llamafile launch flags (-c)",
                                );
                                let ctx_label = match self.core.config.model_options.num_ctx {
                                    None => "Default".to_string(),
                                    Some(n) => format!("{n}"),
                                };
                                let prev = self.core.config.model_options.num_ctx;
                                egui::ComboBox::from_id_salt("num_ctx_selector")
                                    .width(90.0)
                                    .selected_text(ctx_label)
                                    .show_ui(ui, |ui| {
                                        for opt in [
                                            None,
                                            Some(4096),
                                            Some(8192),
                                            Some(16384),
                                            Some(32768),
                                            Some(65536),
                                        ] {
                                            let lbl = match opt {
                                                None => "Default".to_string(),
                                                Some(n) => format!("{n}"),
                                            };
                                            ui.selectable_value(
                                                &mut self.core.config.model_options.num_ctx,
                                                opt,
                                                lbl,
                                            );
                                        }
                                    });
                                if self.core.config.model_options.num_ctx != prev {
                                    changed = true;
                                }

                                ui.separator();
                                ui.label("Think:")
                                    .on_disabled_hover_text("Ollama-only think toggle");
                                let prev_think = self.core.config.model_options.think;
                                egui::ComboBox::from_id_salt("think_selector")
                                    .width(75.0)
                                    .selected_text(self.core.config.model_options.think.label())
                                    .show_ui(ui, |ui| {
                                        for mode in ThinkMode::ALL {
                                            ui.selectable_value(
                                                &mut self.core.config.model_options.think,
                                                mode,
                                                mode.label(),
                                            );
                                        }
                                    });
                                if self.core.config.model_options.think != prev_think {
                                    changed = true;
                                }
                            });
                        });

                        ui.horizontal(|ui| {
                            if ui
                                .checkbox(
                                    &mut self.core.config.model_options.use_temperature,
                                    "Temp:",
                                )
                                .changed()
                            {
                                changed = true;
                            }
                            if ui
                                .add_enabled(
                                    self.core.config.model_options.use_temperature,
                                    egui::DragValue::new(
                                        &mut self.core.config.model_options.temperature,
                                    )
                                    .speed(0.05)
                                    .range(0.0..=2.0),
                                )
                                .changed()
                            {
                                changed = true;
                            }

                            ui.separator();
                            if ui
                                .checkbox(
                                    &mut self.core.config.model_options.use_repeat_penalty,
                                    "Repeat Penalty:",
                                )
                                .changed()
                            {
                                changed = true;
                            }
                            if ui
                                .add_enabled(
                                    self.core.config.model_options.use_repeat_penalty,
                                    egui::DragValue::new(
                                        &mut self.core.config.model_options.repeat_penalty,
                                    )
                                    .speed(0.02)
                                    .range(1.0..=2.0),
                                )
                                .changed()
                            {
                                changed = true;
                            }
                        });

                        ui.horizontal(|ui| {
                            ui.label("Max Tokens:");
                            let pred_label = match self.core.config.model_options.num_predict {
                                None => "Default".to_string(),
                                Some(n) => format!("{n}"),
                            };
                            let prev_pred = self.core.config.model_options.num_predict;
                            egui::ComboBox::from_id_salt("num_predict_selector")
                                .width(85.0)
                                .selected_text(pred_label)
                                .show_ui(ui, |ui| {
                                    for opt in [
                                        None,
                                        Some(512),
                                        Some(1024),
                                        Some(2048),
                                        Some(4096),
                                        Some(8192),
                                    ] {
                                        let lbl = match opt {
                                            None => "Default".to_string(),
                                            Some(n) => format!("{n}"),
                                        };
                                        ui.selectable_value(
                                            &mut self.core.config.model_options.num_predict,
                                            opt,
                                            lbl,
                                        );
                                    }
                                });
                            if self.core.config.model_options.num_predict != prev_pred {
                                changed = true;
                            }

                            if ui.small_button("Coding Preset").clicked() {
                                self.core.config.model_options.apply_coding_preset();
                                changed = true;
                            }
                            if ui.small_button("Reset").clicked() {
                                self.core.config.model_options = ModelOptions::default();
                                changed = true;
                            }
                        });

                        if changed {
                            self.core.config.save();
                        }
                    });

                ui.add_space(4.0);
                ui.separator();
                ui.add_space(4.0);

                // Collapsible Project Files Header + Full-Width .gitignore-aware Tree
                let mut tree_collapse =
                    egui::collapsing_header::CollapsingState::load_with_default_open(
                        ui.ctx(),
                        ui.make_persistent_id("project_files_collapse"),
                        true,
                    );
                let selected_file_count =
                    self.core.selections.values().filter(|s| s.selected).count();

                ui.horizontal(|ui| {
                    tree_collapse.show_toggle_button(
                        ui,
                        egui::collapsing_header::paint_default_icon,
                    );
                    if ui
                        .add(
                            egui::Label::new(egui::RichText::new("Project Files").strong())
                                .sense(egui::Sense::click()),
                        )
                        .clicked()
                    {
                        tree_collapse.toggle(ui);
                    }
                    if selected_file_count > 0 {
                        ui.label(
                            egui::RichText::new(format!("({selected_file_count} selected)"))
                                .small()
                                .color(pal.accent),
                        );
                    }
                    if ui
                        .small_button("Open Folder...")
                        .on_hover_text("Choose a project folder")
                        .clicked()
                    {
                        if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                            self.project_root = Some(folder.clone());
                            self.core.config.last_project_dir = Some(folder);
                            self.core.selections.clear();
                            self.reload_file_tree();
                            self.core.config.save();
                        }
                    }
                    if ui
                        .small_button("↻")
                        .on_hover_text("Rescan project folder (.gitignore respected)")
                        .clicked()
                    {
                        self.reload_file_tree();
                    }
                    if let Some(root) = &self.project_root {
                        let path_str = root.to_string_lossy();
                        ui.add(
                            egui::Label::new(egui::RichText::new(path_str.as_ref()).small().weak())
                                .truncate(),
                        )
                        .on_hover_text(path_str.as_ref());
                    }
                });

                let file_tree_open = tree_collapse.is_open();
                tree_collapse.show_body_unindented(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("file_tree_scroll")
                        .auto_shrink([false, false])
                        .max_height(250.0)
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            if self.project_root.is_some() {
                                if self.core.file_tree.is_empty() {
                                    ui.label(egui::RichText::new("(empty folder)").weak());
                                } else {
                                    Self::render_tree_nodes(
                                        ui,
                                        &self.core.file_tree,
                                        &mut self.core.selections,
                                    );
                                }
                            } else {
                                ui.label(
                                    egui::RichText::new(
                                        "Click 'Open Folder...' to browse a project.",
                                    )
                                    .weak(),
                                );
                            }
                        });
                });

                ui.add_space(4.0);
                ui.separator();
                ui.add_space(4.0);

                // Outline Editor
                ui.horizontal(|ui| {
                    ui.strong("Prompt Outline");
                    if ui.small_button("+ Item").clicked() {
                        let new_idx = self.outline.len();
                        self.outline.push(OutlineItem {
                            indent: 0,
                            text: String::new(),
                        });
                        self.focus_outline_idx = Some(new_idx);
                    }
                    let send_hint = if cfg!(target_os = "macos") {
                        "↑↓ nav • Tab/⇧Tab indent • ⌘↵ send"
                    } else {
                        "↑↓ nav • Tab/Shift+Tab indent • Ctrl+Enter send"
                    };
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add(
                            egui::Label::new(egui::RichText::new(send_hint).small().weak())
                                .truncate(),
                        );
                    });
                });

                let mut add_after: Option<(usize, usize)> = None;
                let mut remove_idx: Option<usize> = None;
                let mut indent_delta: Option<(usize, isize)> = None;
                let mut move_focus: Option<usize> = None;

                let outline_max_h = if file_tree_open { 210.0 } else { 440.0 };
                let outline_area_w = ui.available_width();
                egui::ScrollArea::vertical()
                    .id_salt("outline_scroll")
                    .auto_shrink([false, true])
                    .max_height(outline_max_h)
                    .show(ui, |ui| {
                        for idx in 0..self.outline.len() {
                            let indent = self.outline[idx].indent;
                            let item_id = ui.make_persistent_id(("outline_item", idx));

                            if ctx.memory(|m| m.has_focus(item_id)) {
                                if ui.input_mut(|i| {
                                    i.consume_key(egui::Modifiers::SHIFT, egui::Key::Tab)
                                }) {
                                    indent_delta = Some((idx, -1));
                                } else if ui.input_mut(|i| {
                                    i.consume_key(egui::Modifiers::NONE, egui::Key::Tab)
                                }) {
                                    indent_delta = Some((idx, 1));
                                } else if idx > 0
                                    && ui.input_mut(|i| {
                                        i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)
                                    })
                                {
                                    move_focus = Some(idx - 1);
                                } else if idx + 1 < self.outline.len()
                                    && ui.input_mut(|i| {
                                        i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)
                                    })
                                {
                                    move_focus = Some(idx + 1);
                                } else if idx > 0
                                    && self.outline[idx].text.is_empty()
                                    && ui.input_mut(|i| {
                                        i.consume_key(egui::Modifiers::NONE, egui::Key::Backspace)
                                    })
                                {
                                    remove_idx = Some(idx);
                                    move_focus = Some(idx - 1);
                                }
                            }

                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 4.0;
                                ui.spacing_mut().button_padding = egui::vec2(4.0, 2.0);
                                ui.add_space((indent as f32) * 16.0);
                                ui.label("•");
                                let reserved = if self.outline.len() > 1 { 154.0 } else { 126.0 };
                                let text_w = (outline_area_w - (indent as f32) * 16.0 - reserved).max(40.0);
                                let resp = ui.add(
                                    egui::TextEdit::singleline(&mut self.outline[idx].text)
                                        .id(item_id)
                                        .desired_width(text_w)
                                        .hint_text("Direct instruction..."),
                                );
                                if self.focus_outline_idx == Some(idx) {
                                    resp.request_focus();
                                    self.focus_outline_idx = None;
                                }
                                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                {
                                    add_after = Some((idx, indent));
                                }
                                let btn_size = egui::vec2(24.0, 22.0);
                                if ui
                                    .add_sized(btn_size, egui::Button::new("<"))
                                    .on_hover_text("Outdent (Shift+Tab)")
                                    .clicked()
                                {
                                    indent_delta = Some((idx, -1));
                                }
                                if ui
                                    .add_sized(btn_size, egui::Button::new(">"))
                                    .on_hover_text("Indent (Tab)")
                                    .clicked()
                                {
                                    indent_delta = Some((idx, 1));
                                }
                                if ui
                                    .add_sized(btn_size, egui::Button::new("+"))
                                    .on_hover_text("Add below")
                                    .clicked()
                                {
                                    add_after = Some((idx, indent));
                                }
                                if self.outline.len() > 1
                                    && ui
                                        .add_sized(btn_size, egui::Button::new("×"))
                                        .on_hover_text("Remove")
                                        .clicked()
                                {
                                    remove_idx = Some(idx);
                                }
                            });
                        }
                    });

                if let Some((idx, delta)) = indent_delta {
                    let cur = self.outline[idx].indent as isize;
                    self.outline[idx].indent = (cur + delta).clamp(0, 5) as usize;
                }
                if let Some((idx, indent)) = add_after {
                    self.outline.insert(
                        idx + 1,
                        OutlineItem {
                            indent,
                            text: String::new(),
                        },
                    );
                    self.focus_outline_idx = Some(idx + 1);
                }
                if let Some(idx) = remove_idx {
                    self.outline.remove(idx);
                }
                if let Some(target) = move_focus {
                    self.focus_outline_idx = Some(target);
                    ctx.request_repaint();
                }

                ui.add_space(4.0);
                ui.separator();
                ui.add_space(4.0);

                // Include Rules (wired to Copy AND Send) + Copy (left) | Send / Stop (right)
                ui.horizontal(|ui| {
                    if ui
                        .checkbox(&mut self.core.config.include_rules, "Include Rules")
                        .on_hover_text("Include Standing Rules on both Copy and Send")
                        .changed()
                    {
                        self.core.config.save();
                    }

                    if ui
                        .button(" Copy ")
                        .on_hover_text("Copy outgoing prompt to clipboard")
                        .clicked()
                    {
                        let clip = self.build_clipboard_prompt();
                        if !clip.trim().is_empty() {
                            let approx = clip.len() / 4;
                            ctx.copy_text(clip);
                            self.status = format!("Copied prompt to clipboard (~{approx}t)");
                        }
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if self.is_streaming {
                            let stop_btn = egui::Button::new(
                                egui::RichText::new("  Stop  ")
                                    .strong()
                                    .color(egui::Color32::WHITE),
                            )
                            .fill(pal.danger)
                            .stroke(egui::Stroke::NONE);
                            if ui
                                .add(stop_btn)
                                .on_hover_text("Immediately cancel request and close socket")
                                .clicked()
                            {
                                self.stop_streaming();
                            }
                        } else {
                            let can_send = !self.core.config.selected_model.is_empty();
                            let send_tooltip = if cfg!(target_os = "macos") {
                                "Send prompt (⌘+Enter)"
                            } else {
                                "Send prompt (Ctrl+Enter)"
                            };
                            let send_btn = egui::Button::new(
                                egui::RichText::new("  Send  ")
                                    .strong()
                                    .color(egui::Color32::WHITE),
                            )
                            .fill(pal.accent)
                            .stroke(egui::Stroke::NONE);
                            if ui
                                .add_enabled(can_send, send_btn)
                                .on_hover_text(send_tooltip)
                                .clicked()
                            {
                                self.trigger_send(ctx);
                            }
                        }
                    });
                });

                // Token counts + Auto-fetch toggle
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(format!(
                            "Outgoing: ~{}t  |  Chat: ~{}t",
                            self.estimate_outgoing_tokens(),
                            self.estimate_chat_tokens()
                        ))
                        .small()
                        .weak(),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .checkbox(&mut self.core.config.auto_fetch, "Auto-fetch")
                            .on_hover_text(
                                "Automatically fulfill <file> / <list> requests and send back to the LLM; uncheck to approve manually",
                            )
                            .changed()
                        {
                            self.core.config.save();
                        }
                    });
                });
            });

        // Right Column: Conversation Transcript (Card Layout)
        let mut open_apply_preview: Option<Vec<CodeChange>> = None;
        let mut pending_save_as: Option<(String, String)> = None;
        let mut pending_fulfill_send: Option<Vec<Directive>> = None;
        let mut pending_fulfill_copy: Option<Vec<Directive>> = None;
        let mut delete_msg_idx: Option<usize> = None;
        let mut rewind_msg_idx: Option<usize> = None;
        let msg_count = self.active_conv().messages.len();
        let is_streaming = self.is_streaming;
        let has_model = !self.core.config.selected_model.is_empty();

        let center_frame = egui::Frame::central_panel(&ctx.style())
            .inner_margin(egui::Margin::symmetric(14.0, 10.0));
        egui::CentralPanel::default()
            .frame(center_frame)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.strong("Transcript");
                    ui.label(
                        egui::RichText::new(format!("({msg_count})"))
                            .small()
                            .weak(),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .checkbox(&mut self.core.config.hide_thinking, "Hide Thinking")
                            .on_hover_text(
                                "Collapse <think>...</think> reasoning blocks in assistant replies",
                            )
                            .changed()
                        {
                            self.core.config.save();
                        }
                        if ui
                            .checkbox(&mut self.core.config.render_markdown, "Markdown")
                            .on_hover_text(
                                "Render assistant replies as formatted Markdown (uncheck for Raw view)",
                            )
                            .changed()
                        {
                            self.core.config.save();
                        }
                        if ui
                            .checkbox(&mut self.core.config.syntax_highlight, "Syntax")
                            .on_hover_text(
                                "Highlight recognized languages in Markdown and <write>/<edit> blocks",
                            )
                            .changed()
                        {
                            self.core.config.save();
                        }
                        if ui
                            .checkbox(&mut self.core.config.notify_on_complete, "Notify")
                            .on_hover_text(
                                "Bounce Dock / flash taskbar when a response finishes while unfocused",
                            )
                            .changed()
                        {
                            self.core.config.save();
                        }
                    });
                });
                let hide_thinking = self.core.config.hide_thinking;
                let global_markdown = self.core.config.render_markdown;
                let syntax_highlight = self.core.config.syntax_highlight;
                let active_root = self.project_root.clone();
                let can_send_output = !self.is_streaming;
                ui.add_space(4.0);
                ui.separator();
                ui.add_space(6.0);

                egui::ScrollArea::vertical()
                    .id_salt("transcript_scroll")
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        let conv_id = self.active_conv().id.clone();
                        let messages = &self.active_conv().messages;
                        if messages.is_empty() {
                            ui.add_space(24.0);
                            ui.vertical_centered(|ui| {
                                ui.label(
                                    egui::RichText::new(
                                        "Select files or write an outline on the left, then press Send.",
                                    )
                                    .weak(),
                                );
                            });
                        }

                        for (i, msg) in messages.iter().enumerate() {
                            let is_user = msg.role == "user";
                            let (thinking_blocks, visible_body, thinking_unclosed) =
                                if !is_user && hide_thinking && msg.content.contains("<think>") {
                                    split_thinking(&msg.content)
                                } else {
                                    (Vec::new(), String::new(), false)
                                };
                            let has_hidden_thinking = !is_user
                                && hide_thinking
                                && (!thinking_blocks.is_empty() || thinking_unclosed);
                            let card_fill = if is_user {
                                pal.user_card_bg
                            } else {
                                pal.llm_card_bg
                            };

                            egui::Frame::none()
                                .fill(card_fill)
                                .stroke(egui::Stroke::new(1.0_f32, pal.card_stroke))
                                .rounding(egui::Rounding::same(8.0))
                                .inner_margin(egui::Margin::symmetric(12.0, 10.0))
                                .show(ui, |ui| {
                                    ui.set_min_width(ui.available_width());

                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().button_padding = egui::vec2(8.0, 3.5);
                                        match msg.role.as_str() {
                                            "user" => theme::draw_role_pill(
                                                ui,
                                                "YOU",
                                                pal.user_badge_bg,
                                                pal.user_badge_fg,
                                            ),
                                            "assistant" => theme::draw_role_pill(
                                                ui,
                                                "LLM",
                                                pal.llm_badge_bg,
                                                pal.llm_badge_fg,
                                            ),
                                            other => theme::draw_role_pill(
                                                ui,
                                                &other.to_uppercase(),
                                                pal.card_stroke,
                                                ui.visuals().text_color(),
                                            ),
                                        }

                                        let raw_id = egui::Id::new(("msg_raw_override", conv_id.as_str(), i));
                                        let is_overridden = ui.ctx().data(|d| d.get_temp::<bool>(raw_id).unwrap_or(false));
                                        let use_markdown = !is_user && (global_markdown ^ is_overridden);
                                        if !is_user {
                                            let mode_lbl = if use_markdown { "Raw" } else { "MD" };
                                            if ui
                                                .button(egui::RichText::new(mode_lbl).size(12.0))
                                                .on_hover_text("Toggle Raw vs Markdown preview for this message")
                                                .clicked()
                                            {
                                                ui.ctx().data_mut(|d| d.insert_temp(raw_id, !is_overridden));
                                            }
                                        }
                                        if ui.button(egui::RichText::new("Copy").size(12.0)).clicked() {
                                            let to_copy = if has_hidden_thinking && !visible_body.is_empty() {
                                                visible_body.clone()
                                            } else {
                                                msg.content.clone()
                                            };
                                            ctx.copy_text(to_copy);
                                        }

                                        if msg.role == "assistant" {
                                            let directives = parse_directives(&msg.content);
                                            if !directives.is_empty() {
                                                if ui
                                                    .add_enabled(
                                                        !is_streaming && has_model,
                                                        egui::Button::new(egui::RichText::new(format!(
                                                            "Fulfill & Send ({})",
                                                            directives.len()
                                                        )).size(12.0)),
                                                    )
                                                    .on_hover_text(
                                                        "Read requested files/dirs and send back to the LLM",
                                                    )
                                                    .clicked()
                                                {
                                                    pending_fulfill_send =
                                                        Some(directives.clone());
                                                }
                                                if ui
                                                    .button(egui::RichText::new(format!(
                                                        "Fulfill & Copy ({})",
                                                        directives.len()
                                                    )).size(12.0))
                                                    .on_hover_text(
                                                        "Read requested files/dirs and copy to clipboard",
                                                    )
                                                    .clicked()
                                                {
                                                    pending_fulfill_copy = Some(directives);
                                                }
                                            }

                                            let changes = parse_changes(&msg.content);
                                            if !changes.is_empty() {
                                                if ui
                                                    .button(egui::RichText::new(format!(
                                                        "Apply ({})",
                                                        changes.len()
                                                    )).size(12.0))
                                                    .on_hover_text(
                                                        "Preview and apply changes to project",
                                                    )
                                                    .clicked()
                                                {
                                                    open_apply_preview = Some(changes.clone());
                                                }

                                                let writes: Vec<(&String, &String)> = changes
                                                    .iter()
                                                    .filter_map(|c| match c {
                                                        CodeChange::Write { path, content, .. } => {
                                                            Some((path, content))
                                                        }
                                                        _ => None,
                                                    })
                                                    .collect();

                                                for (path, content) in &writes {
                                                    let fname = Path::new(path.as_str())
                                                        .file_name()
                                                        .and_then(|n| n.to_str())
                                                        .unwrap_or("output.txt");
                                                    let btn_label = if writes.len() == 1 {
                                                        "Save As...".to_string()
                                                    } else {
                                                        format!("Save {fname}...")
                                                    };
                                                    if ui
                                                        .button(egui::RichText::new(btn_label).size(12.0))
                                                        .on_hover_text(format!(
                                                            "Save {fname} to disk"
                                                        ))
                                                        .clicked()
                                                    {
                                                        pending_save_as = Some((
                                                            fname.to_string(),
                                                            (*content).clone(),
                                                        ));
                                                    }
                                                }
                                            }

                                            if let Some(m) = &msg.metrics {
                                                let s = m.format_summary();
                                                if !s.is_empty() {
                                                    ui.label(
                                                        egui::RichText::new(s).small().weak(),
                                                    );
                                                }
                                            }
                                        }

                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                if ui
                                                    .add_enabled(
                                                        !is_streaming,
                                                        egui::Button::new(egui::RichText::new("×").size(12.0)),
                                                    )
                                                    .on_hover_text("Delete this message")
                                                    .clicked()
                                                {
                                                    delete_msg_idx = Some(i);
                                                }
                                                if ui
                                                    .add_enabled(
                                                        !is_streaming,
                                                        egui::Button::new(egui::RichText::new("Rewind").size(12.0)),
                                                    )
                                                    .on_hover_text(
                                                        "Remove this message and all messages after it",
                                                    )
                                                    .clicked()
                                                {
                                                    rewind_msg_idx = Some(i);
                                                }
                                            },
                                        );
                                    });

                                    ui.add_space(6.0);

                                    if has_hidden_thinking {
                                        let thinking_text = thinking_blocks.join("\n\n---\n\n");
                                        let header_label = if thinking_unclosed
                                            && is_streaming
                                            && i + 1 == msg_count
                                        {
                                            "Thinking...".to_string()
                                        } else {
                                            let approx_t = (thinking_text.len() / 4).max(1);
                                            format!("Thinking (~{approx_t}t)")
                                        };
                                        egui::CollapsingHeader::new(
                                            egui::RichText::new(header_label).small().weak(),
                                        )
                                        .id_salt(("thinking_disclosure", conv_id.as_str(), i))
                                        .default_open(false)
                                        .show(ui, |ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(&thinking_text)
                                                        .monospace()
                                                        .small()
                                                        .weak(),
                                                )
                                                .wrap()
                                                .selectable(true),
                                            );
                                        });
                                        if !visible_body.is_empty() {
                                            ui.add_space(4.0);
                                        }
                                    }

                                    let display_text = if self.is_streaming
                                        && i + 1 == msg_count
                                        && msg.role == "assistant"
                                        && msg.content.is_empty()
                                    {
                                        "(waiting for model...)"
                                    } else if has_hidden_thinking {
                                        if visible_body.is_empty() {
                                            if thinking_unclosed
                                                && is_streaming
                                                && i + 1 == msg_count
                                            {
                                                "(thinking...)"
                                            } else {
                                                "(thinking hidden)"
                                            }
                                        } else {
                                            visible_body.as_str()
                                        }
                                    } else {
                                        msg.content.as_str()
                                    };
                                    let raw_id = egui::Id::new(("msg_raw_override", conv_id.as_str(), i));
                                    let is_overridden = ui.ctx().data(|d| d.get_temp::<bool>(raw_id).unwrap_or(false));
                                    let use_markdown = !is_user && (global_markdown ^ is_overridden);
                                    let is_placeholder = matches!(
                                        display_text,
                                        "(waiting for model...)" | "(thinking...)" | "(thinking hidden)"
                                    );
                                    if use_markdown && !is_placeholder {
                                        markdown::render_markdown(ui, display_text, ("md_msg", conv_id.as_str(), i), syntax_highlight);
                                    } else {
                                        ui.add(
                                            egui::Label::new(egui::RichText::new(display_text).monospace())
                                                .wrap()
                                                .selectable(true),
                                        );
                                    }
                                    if !is_user && !is_placeholder {
                                        if let Some(act) = render_run_cards(
                                            ui,
                                            conv_id.as_str(),
                                            i,
                                            display_text,
                                            active_root.as_deref(),
                                            can_send_output,
                                        ) {
                                            ui.ctx().data_mut(|d| d.insert_temp(egui::Id::new("pending_run_card_action"), act));
                                        }
                                    }
                                });

                            ui.add_space(8.0);
                        }
                    });
            });

        // Handle manual directive fulfillment
        if let Some(directives) = pending_fulfill_send {
            if let Some(root) = self.project_root.clone() {
                let payload = execute_directives(&root, &directives);
                self.auto_fetch_count = 0;
                self.active_conv_mut().messages.push(ChatMessage {
                    role: "user".to_string(),
                    content: payload,
                    metrics: None,
                });
                self.save_active_conv();
                self.send_to_backend(ctx);
            } else {
                self.status =
                    "Error: Open a project folder before fulfilling requests.".to_string();
            }
        }

        if let Some(directives) = pending_fulfill_copy {
            if let Some(root) = self.project_root.clone() {
                let payload = execute_directives(&root, &directives);
                let approx = payload.len() / 4;
                ctx.copy_text(payload);
                self.status = format!("Copied fulfilled directives to clipboard (~{approx}t)");
            } else {
                self.status =
                    "Error: Open a project folder before fulfilling requests.".to_string();
            }
        }

        // Handle per-message Delete / Rewind
        if let Some(idx) = rewind_msg_idx {
            self.active_conv_mut().messages.truncate(idx);
            self.save_active_conv();
            self.status = format!("Rewound conversation to message {}", idx);
        } else if let Some(idx) = delete_msg_idx {
            if idx < self.active_conv().messages.len() {
                self.active_conv_mut().messages.remove(idx);
                self.save_active_conv();
                self.status = "Deleted message".to_string();
            }
        }

        // Open Apply Diff Preview Modal
        if let Some(changes) = open_apply_preview {
            if let Some(root) = &self.project_root {
                let previews = build_preview(root, &changes);
                self.apply_modal = Some(ApplyModalState { changes, previews });
            } else {
                self.status = "Error: Open a project folder before applying changes.".to_string();
            }
        }

        // Render Apply Diff Preview Modal
        let mut confirm_apply = false;
        let mut close_apply = false;
        if let Some(modal) = &self.apply_modal {
            egui::Window::new("Apply Changes Preview")
                .collapsible(false)
                .resizable(true)
                .default_width(680.0)
                .default_height(460.0)
                .show(ctx, |ui| {
                    let del_color = pal.danger;
                    let add_color = pal.success;

                    egui::ScrollArea::vertical()
                        .max_height(360.0)
                        .show(ui, |ui| {
                            for (i, prev) in modal.previews.iter().enumerate() {
                                if i > 0 {
                                    ui.separator();
                                }
                                match prev {
                                    ChangePreview::Edit {
                                        path,
                                        found,
                                        error,
                                        search,
                                        replace,
                                    } => {
                                        ui.horizontal(|ui| {
                                            ui.strong(format!("EDIT  {path}"));
                                            if let Some(err) = error {
                                                ui.label(
                                                    egui::RichText::new(format!("[{err}]"))
                                                        .color(del_color),
                                                );
                                            } else if *found {
                                                ui.label(
                                                    egui::RichText::new("[OK]").color(add_color),
                                                );
                                            } else {
                                                ui.label(
                                                    egui::RichText::new("[SEARCH NOT FOUND]")
                                                        .color(del_color),
                                                );
                                            }
                                        });
                                        for line in search.lines() {
                                            ui.label(
                                                egui::RichText::new(format!("- {line}"))
                                                    .monospace()
                                                    .color(del_color),
                                            );
                                        }
                                        for line in replace.lines() {
                                            ui.label(
                                                egui::RichText::new(format!("+ {line}"))
                                                    .monospace()
                                                    .color(add_color),
                                            );
                                        }
                                    }
                                    ChangePreview::Write {
                                        path,
                                        exists,
                                        error,
                                        old_lines,
                                        new_lines,
                                        content,
                                    } => {
                                        ui.horizontal(|ui| {
                                            let tag = if *exists {
                                                format!(
                                                    "OVERWRITE  {path} ({old_lines} -> {new_lines} lines)"
                                                )
                                            } else {
                                                format!("NEW FILE  {path} ({new_lines} lines)")
                                            };
                                            ui.strong(tag);
                                            if let Some(err) = error {
                                                ui.label(
                                                    egui::RichText::new(format!("[{err}]"))
                                                        .color(del_color),
                                                );
                                            }
                                        });
                                        let preview_text: String = content
                                            .lines()
                                            .take(20)
                                            .collect::<Vec<_>>()
                                            .join("\n");
                                        ui.label(
                                            egui::RichText::new(preview_text)
                                                .monospace()
                                                .color(add_color),
                                        );
                                        if *new_lines > 20 {
                                            ui.label(
                                                egui::RichText::new(format!(
                                                    "... ({} more lines)",
                                                    new_lines - 20
                                                ))
                                                .small()
                                                .weak(),
                                            );
                                        }
                                    }
                                }
                            }
                        });

                    ui.separator();
                    let has_errors = modal.previews.iter().any(|p| match p {
                        ChangePreview::Edit { found, error, .. } => !found || error.is_some(),
                        ChangePreview::Write { error, .. } => error.is_some(),
                    });

                    ui.horizontal(|ui| {
                        if ui.button("Cancel").clicked() {
                            close_apply = true;
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let apply_btn = egui::Button::new(
                                egui::RichText::new("Confirm Apply")
                                    .strong()
                                    .color(egui::Color32::WHITE),
                            )
                            .fill(pal.accent)
                            .stroke(egui::Stroke::NONE);
                            if ui.add_enabled(!has_errors, apply_btn).clicked() {
                                confirm_apply = true;
                            }
                            if has_errors {
                                ui.label(
                                    egui::RichText::new("Fix unmatched blocks before applying")
                                        .small()
                                        .color(del_color),
                                );
                            }
                        });
                    });
                });
        }

        if confirm_apply {
            if let (Some(modal), Some(root)) = (self.apply_modal.take(), self.project_root.clone())
            {
                match apply_changes_with_undo(&root, &modal.changes) {
                    Ok((n, snap)) => {
                        self.undo_stack.push(snap);
                        self.reload_file_tree();
                        self.status = format!("Applied {n} change(s) — Undo available in footer");
                    }
                    Err(e) => {
                        self.status = format!("Apply failed: {e}");
                    }
                }
            }
        } else if close_apply {
            self.apply_modal = None;
        }

        // Render Paste External Reply Modal
        let mut commit_paste = false;
        let mut close_paste = false;
        if let Some(modal) = &mut self.paste_modal {
            egui::Window::new("Paste External LLM Reply")
                .collapsible(false)
                .resizable(true)
                .default_width(600.0)
                .default_height(380.0)
                .show(ctx, |ui| {
                    ui.label("Paste a response copied from another LLM (e.g., Gemini web app):");
                    ui.checkbox(
                        &mut modal.include_current_prompt,
                        "Record current outline/files as a YOU message first",
                    );
                    egui::ScrollArea::vertical()
                        .max_height(260.0)
                        .show(ui, |ui| {
                            ui.add(
                                egui::TextEdit::multiline(&mut modal.text)
                                    .desired_rows(12)
                                    .desired_width(f32::INFINITY)
                                    .font(egui::TextStyle::Monospace)
                                    .hint_text("Cmd+V / Ctrl+V response here..."),
                            );
                        });
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button("Cancel").clicked() {
                            close_paste = true;
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let add_btn = egui::Button::new(
                                egui::RichText::new("Add to Transcript")
                                    .strong()
                                    .color(egui::Color32::WHITE),
                            )
                            .fill(pal.accent)
                            .stroke(egui::Stroke::NONE);
                            if ui
                                .add_enabled(!modal.text.trim().is_empty(), add_btn)
                                .clicked()
                            {
                                commit_paste = true;
                            }
                        });
                    });
                });
        }

        if commit_paste {
            if let Some(modal) = self.paste_modal.take() {
                if modal.include_current_prompt {
                    let prompt = self.build_user_prompt();
                    if !prompt.trim().is_empty() {
                        self.active_conv_mut().messages.push(ChatMessage {
                            role: "user".to_string(),
                            content: prompt,
                            metrics: None,
                        });
                        self.clear_composer();
                    }
                }
                self.active_conv_mut().messages.push(ChatMessage {
                    role: "assistant".to_string(),
                    content: modal.text,
                    metrics: None,
                });
                self.save_active_conv();
                self.status = "Added pasted reply to transcript".to_string();
            }
        } else if close_paste {
            self.paste_modal = None;
        }

        // Handle Save As... dialog
        if let Some((suggested_name, content)) = pending_save_as {
            let mut dialog = rfd::FileDialog::new().set_file_name(&suggested_name);
            if let Some(root) = &self.project_root {
                dialog = dialog.set_directory(root);
            }
            if let Some(dest) = dialog.save_file() {
                match fs::write(&dest, content) {
                    Ok(()) => {
                        self.reload_file_tree();
                        self.status = format!("Saved {}", dest.display());
                    }
                    Err(e) => {
                        self.status = format!("Save failed: {e}");
                    }
                }
            }
        }
    }
}

#[derive(Clone)]
enum RunCardAction {
    Insert(String),
    Send(String),
}

#[derive(Clone)]
struct RunCardState {
    command: String,
    prune: runner::PruneConfig,
    running: Option<runner::RunningCommand>,
    outcome: Option<runner::RunOutcome>,
}

fn render_run_cards(
    ui: &mut egui::Ui,
    conv_id: &str,
    msg_idx: usize,
    text: &str,
    project_root: Option<&std::path::Path>,
    can_send: bool,
) -> Option<RunCardAction> {
    let requests = crate::directives::parse_run_requests(text);
    if requests.is_empty() {
        return None;
    }

    let mut action: Option<RunCardAction> = None;

    for (req_idx, req) in requests.into_iter().enumerate() {
        let state_id = egui::Id::new(("run_card_state", conv_id, msg_idx, req_idx));
        let mut state = ui.ctx().data_mut(|d| {
            d.get_temp_mut_or_insert_with(state_id, || RunCardState {
                command: req.command.clone(),
                prune: runner::PruneConfig::from_hint(req.after.as_deref(), req.lines),
                running: None,
                outcome: None,
            })
            .clone()
        });

        // Poll active command if running
        if let Some(ref handle) = state.running {
            if let Some(done) = handle.outcome() {
                state.outcome = Some(done);
                state.running = None;
            }
        }

        let is_running = state.running.is_some();
        let visuals = ui.visuals().clone();

        ui.add_space(4.0);
        egui::Frame::none()
            .fill(visuals.faint_bg_color)
            .stroke(visuals.widgets.noninteractive.bg_stroke)
            .rounding(egui::Rounding::same(6.0))
            .inner_margin(egui::Margin::symmetric(10.0, 8.0))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());

                // Header row: label + Run/Kill button
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Run Command").strong().size(12.5));
                    if let Some(root) = project_root {
                        ui.label(
                            egui::RichText::new(format!("({})", root.display()))
                                .small()
                                .weak(),
                        );
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if is_running {
                            if ui.button("Kill").clicked() {
                                if let Some(ref handle) = state.running {
                                    handle.kill();
                                }
                            }
                            ui.spinner();
                        } else {
                            let can_run = project_root.is_some() && !state.command.trim().is_empty();
                            let btn = ui
                                .add_enabled(can_run, egui::Button::new("Run"))
                                .on_disabled_hover_text("Open a project folder first to run commands");
                            if btn.clicked() {
                                if let Some(root) = project_root {
                                    state.outcome = None;
                                    state.running = Some(runner::spawn_command(
                                        state.command.clone(),
                                        root.to_path_buf(),
                                        Some(std::sync::Arc::new({
                                            let ctx = ui.ctx().clone();
                                            move || ctx.request_repaint()
                                        })),
                                    ));
                                }
                            }
                        }
                    });
                });

                ui.add_space(4.0);

                // Editable command/script box
                let line_count = state.command.lines().count().clamp(1, 6);
                ui.add_enabled(
                    !is_running,
                    egui::TextEdit::multiline(&mut state.command)
                        .font(egui::TextStyle::Monospace)
                        .desired_rows(line_count)
                        .desired_width(f32::INFINITY),
                );

                // Live output while running
                if let Some(ref handle) = state.running {
                    let live = handle.live_output();
                    if !live.is_empty() {
                        ui.add_space(4.0);
                        let tail = runner::prune_output(&live, &runner::PruneConfig::default());
                        egui::ScrollArea::vertical()
                            .id_salt(("run_live_out", conv_id, msg_idx, req_idx))
                            .max_height(140.0)
                            .stick_to_bottom(true)
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(egui::RichText::new(&tail.text).monospace().size(12.0))
                                        .wrap()
                                        .selectable(true),
                                );
                            });
                    }
                }

                // Completed output + pruning controls + Send/Insert/Copy
                if let Some(ref outcome) = state.outcome {
                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(4.0);

                    if let Some(ref err) = outcome.error {
                        ui.colored_label(egui::Color32::LIGHT_RED, err);
                    }

                    let pruned = runner::prune_output(&outcome.output, &state.prune);

                    // Status + line count row
                    ui.horizontal_wrapped(|ui| {
                        let (badge, color) = if outcome.killed {
                            ("killed".to_string(), egui::Color32::LIGHT_RED)
                        } else if outcome.exit_code == Some(0) {
                            ("exit 0".to_string(), egui::Color32::from_rgb(80, 200, 120))
                        } else {
                            (
                                format!(
                                    "exit {}",
                                    outcome
                                        .exit_code
                                        .map(|c| c.to_string())
                                        .unwrap_or_else(|| "?".to_string())
                                ),
                                egui::Color32::LIGHT_RED,
                            )
                        };
                        ui.colored_label(color, egui::RichText::new(badge).strong().monospace().size(12.0));
                        ui.label(
                            egui::RichText::new(format!("{} ms", outcome.duration_ms))
                                .small()
                                .weak(),
                        );
                        ui.label(
                            egui::RichText::new(format!(
                                "· showing {}/{} lines",
                                pruned.shown_lines, pruned.total_lines
                            ))
                            .small()
                            .weak(),
                        );
                        if state.prune.mode == runner::PruneMode::AfterMatch
                            && !state.prune.search.trim().is_empty()
                        {
                            ui.label(
                                egui::RichText::new(format!("({} matches)", pruned.match_count))
                                    .small()
                                    .weak(),
                            );
                        }
                        if outcome.truncated_capture {
                            ui.colored_label(
                                egui::Color32::YELLOW,
                                egui::RichText::new("(capture capped at 2 MB)").small(),
                            );
                        }
                    });

                    // Pruning controls row
                    ui.horizontal_wrapped(|ui| {
                        egui::ComboBox::from_id_salt(("run_prune_mode", conv_id, msg_idx, req_idx))
                            .selected_text(state.prune.mode.label())
                            .width(96.0)
                            .show_ui(ui, |ui| {
                                for m in [
                                    runner::PruneMode::Tail,
                                    runner::PruneMode::Head,
                                    runner::PruneMode::AfterMatch,
                                    runner::PruneMode::Full,
                                ] {
                                    ui.selectable_value(&mut state.prune.mode, m, m.label());
                                }
                            });

                        if state.prune.mode != runner::PruneMode::Full {
                            ui.label(egui::RichText::new("Lines:").small());
                            ui.add(
                                egui::DragValue::new(&mut state.prune.lines)
                                    .range(1..=5000)
                                    .speed(1),
                            );
                        }

                        if state.prune.mode == runner::PruneMode::AfterMatch {
                            ui.label(egui::RichText::new("Match:").small());
                            ui.add(
                                egui::TextEdit::singleline(&mut state.prune.search)
                                    .desired_width(140.0)
                                    .hint_text("search string..."),
                            );
                            ui.checkbox(&mut state.prune.case_insensitive, "Ignore case");
                        }
                    });

                    ui.add_space(4.0);

                    // Pruned output preview
                    egui::Frame::none()
                        .fill(visuals.code_bg_color)
                        .stroke(visuals.widgets.noninteractive.bg_stroke)
                        .rounding(egui::Rounding::same(4.0))
                        .inner_margin(egui::Margin::symmetric(8.0, 6.0))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            let preview_text = if pruned.text.is_empty() {
                                "(no matching output)"
                            } else {
                                pruned.text.as_str()
                            };
                            egui::ScrollArea::vertical()
                                .id_salt(("run_final_out", conv_id, msg_idx, req_idx))
                                .max_height(180.0)
                                .show(ui, |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(preview_text).monospace().size(12.0),
                                        )
                                        .wrap()
                                        .selectable(true),
                                    );
                                });
                        });

                    ui.add_space(6.0);

                    // Action buttons: Send Output, Insert, Copy
                    ui.horizontal(|ui| {
                        let xml = runner::format_output_xml(
                            &state.command,
                            outcome.exit_code,
                            outcome.killed,
                            &pruned,
                            &state.prune,
                        );
                        if ui
                            .add_enabled(can_send, egui::Button::new("Send Output"))
                            .on_hover_text("Send pruned <output> block directly to the model")
                            .clicked()
                        {
                            action = Some(RunCardAction::Send(xml.clone()));
                        }
                        if ui
                            .button("Insert")
                            .on_hover_text("Insert <output> block into the prompt outline to edit before sending")
                            .clicked()
                        {
                            action = Some(RunCardAction::Insert(xml.clone()));
                        }
                        if ui.button("Copy").clicked() {
                            ui.ctx().copy_text(xml);
                        }
                    });
                }
            });

        ui.ctx().data_mut(|d| d.insert_temp(state_id, state));
    }

    action
}
