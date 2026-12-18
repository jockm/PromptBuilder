use crate::config::{AppConfig, DEFAULT_STANDING_RULES};
use crate::directives::{
    apply_changes, execute_directives, format_file_block, parse_changes, parse_directives,
    parse_line_range, CodeChange,
};
use crate::history::Conversation;
use crate::ollama::{fetch_models, stream_chat, ChatMessage};
use eframe::egui;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

const MAX_AUTO_FETCH_ROUNDS: usize = 3;
const MIN_ZOOM: f32 = 0.75;
const MAX_ZOOM: f32 = 2.0;
const ZOOM_STEP: f32 = 0.1;

enum WorkerEvent {
    ModelsLoaded(Result<Vec<String>, String>),
    ChatToken(u64, String),
    ChatDone(u64),
    ChatError(u64, String),
}

#[derive(Clone)]
struct FileSelection {
    selected: bool,
    line_range: String,
    approx_tokens: usize,
}

#[derive(Clone)]
struct OutlineItem {
    indent: usize,
    text: String,
}

fn draw_dotted_divider(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), 12.0),
        egui::Sense::hover(),
    );
    let y = rect.center().y;
    let color = ui.visuals().widgets.noninteractive.bg_stroke.color;
    let stroke = egui::Stroke::new(1.5_f32, color);
    let painter = ui.painter();

    let dot_len = 2.0;
    let step = 6.0;
    let mut x = rect.left();
    while x < rect.right() {
        let x_end = (x + dot_len).min(rect.right());
        painter.line_segment([egui::pos2(x, y), egui::pos2(x_end, y)], stroke);
        x += step;
    }
}

fn draw_heavy_double_divider(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), 18.0),
        egui::Sense::hover(),
    );
    let y1 = rect.center().y - 3.0;
    let y2 = rect.center().y + 3.0;
    let color = ui.visuals().widgets.inactive.fg_stroke.color;
    let stroke = egui::Stroke::new(2.5_f32, color);
    let painter = ui.painter();

    painter.line_segment([egui::pos2(rect.left(), y1), egui::pos2(rect.right(), y1)], stroke);
    painter.line_segment([egui::pos2(rect.left(), y2), egui::pos2(rect.right(), y2)], stroke);
}

pub struct PromptBuilderApp {
    config: AppConfig,
    ui_initialized: bool,
    models: Vec<String>,
    status: String,
    is_loading_models: bool,
    is_streaming: bool,
    active_request_id: u64,
    cancel_flag: Option<Arc<AtomicBool>>,
    auto_fetch_count: usize,
    copy_include_rules: bool,

    project_root: Option<PathBuf>,
    selections: BTreeMap<PathBuf, FileSelection>,
    outline: Vec<OutlineItem>,
    focus_outline_idx: Option<usize>,

    conversations: Vec<Conversation>,
    active_conv_idx: usize,

    tx: Sender<WorkerEvent>,
    rx: Receiver<WorkerEvent>,
}

impl PromptBuilderApp {
    pub fn new() -> Self {
        let config = AppConfig::load();
        let (tx, rx) = mpsc::channel();
        let project_root = config
            .last_project_dir
            .clone()
            .filter(|p| p.exists() && p.is_dir());

        let mut conversations = Conversation::load_all();
        if conversations.is_empty() {
            conversations.push(Conversation::new(&config.selected_model));
        }

        let mut app = Self {
            config,
            ui_initialized: false,
            models: Vec::new(),
            status: "Ready".to_string(),
            is_loading_models: false,
            is_streaming: false,
            active_request_id: 0,
            cancel_flag: None,
            auto_fetch_count: 0,
            copy_include_rules: true,
            project_root,
            selections: BTreeMap::new(),
            outline: vec![OutlineItem {
                indent: 0,
                text: String::new(),
            }],
            focus_outline_idx: None,
            conversations,
            active_conv_idx: 0,
            tx,
            rx,
        };

        app.refresh_models(None);
        app
    }

    fn apply_theme(&self, ctx: &egui::Context) {
        if self.config.dark_mode {
            ctx.set_visuals(egui::Visuals::dark());
        } else {
            ctx.set_visuals(egui::Visuals::light());
        }
    }

    fn set_zoom(&mut self, ctx: &egui::Context, new_zoom: f32) {
        let clamped = (new_zoom * 100.0).round() / 100.0;
        let clamped = clamped.clamp(MIN_ZOOM, MAX_ZOOM);
        self.config.zoom_factor = clamped;
        ctx.set_zoom_factor(clamped);
        self.config.save();
    }

    fn active_conv(&self) -> &Conversation {
        &self.conversations[self.active_conv_idx]
    }

    fn active_conv_mut(&mut self) -> &mut Conversation {
        &mut self.conversations[self.active_conv_idx]
    }

    fn save_active_conv(&mut self) {
        let model = self.config.selected_model.clone();
        let conv = self.active_conv_mut();
        conv.touch(&model);
        conv.save();
    }

    fn new_conversation(&mut self) {
        if !self.active_conv().messages.is_empty() {
            self.save_active_conv();
        }
        let fresh = Conversation::new(&self.config.selected_model);
        self.conversations.insert(0, fresh);
        self.active_conv_idx = 0;
        self.auto_fetch_count = 0;
        self.status = "Started new conversation".to_string();
    }

    fn delete_active_conversation(&mut self) {
        let id = self.active_conv().id.clone();
        Conversation::delete(&id);
        self.conversations.remove(self.active_conv_idx);
        if self.conversations.is_empty() {
            self.conversations
                .push(Conversation::new(&self.config.selected_model));
            self.active_conv_idx = 0;
        } else if self.active_conv_idx >= self.conversations.len() {
            self.active_conv_idx = self.conversations.len() - 1;
        }
        self.auto_fetch_count = 0;
        self.status = "Deleted conversation".to_string();
    }

    fn refresh_models(&mut self, ctx: Option<&egui::Context>) {
        let url = self.config.ollama_url.clone();
        let tx = self.tx.clone();
        let ctx_clone = ctx.cloned();
        self.is_loading_models = true;
        self.status = format!("Fetching models from {url}...");

        thread::spawn(move || {
            let res = fetch_models(&url);
            let _ = tx.send(WorkerEvent::ModelsLoaded(res));
            if let Some(c) = ctx_clone {
                c.request_repaint();
            }
        });
    }

    fn build_user_prompt(&self) -> String {
        let mut sections = Vec::new();

        if let Some(root) = &self.project_root {
            for (path, sel) in &self.selections {
                if !sel.selected {
                    continue;
                }
                let rel = path
                    .strip_prefix(root)
                    .unwrap_or(path)
                    .to_string_lossy()
                    .replace('\\', "/");
                let (start, end) = parse_line_range(&sel.line_range);
                sections.push(format_file_block(root, &rel, start, end));
            }
        }

        let outline_lines: Vec<String> = self
            .outline
            .iter()
            .filter(|item| !item.text.trim().is_empty())
            .map(|item| format!("{}- {}", "  ".repeat(item.indent), item.text.trim()))
            .collect();

        if !outline_lines.is_empty() {
            sections.push(outline_lines.join("\n"));
        }

        sections.join("\n\n")
    }

    fn build_clipboard_prompt(&self) -> String {
        let user_prompt = self.build_user_prompt();
        let include_rules =
            self.copy_include_rules && !self.config.standing_rules.trim().is_empty();

        match (include_rules, user_prompt.is_empty()) {
            (true, false) => format!("{}\n\n{}", self.config.standing_rules.trim(), user_prompt),
            (true, true) => self.config.standing_rules.trim().to_string(),
            (false, _) => user_prompt,
        }
    }

    fn estimate_outgoing_tokens(&self) -> usize {
        let rules_chars = if self.active_conv().messages.is_empty() || self.copy_include_rules {
            self.config.standing_rules.len()
        } else {
            0
        };
        let files_tokens: usize = self
            .selections
            .values()
            .filter(|s| s.selected)
            .map(|s| s.approx_tokens)
            .sum();
        let outline_chars: usize = self.outline.iter().map(|i| i.text.len() + 4).sum();
        (rules_chars + outline_chars) / 4 + files_tokens
    }

    fn estimate_chat_tokens(&self) -> usize {
        let msg_chars: usize = self
            .active_conv()
            .messages
            .iter()
            .map(|m| m.content.len())
            .sum();
        (msg_chars + self.config.standing_rules.len()) / 4
    }

    fn trigger_send(&mut self, ctx: &egui::Context) {
        if self.is_streaming {
            return;
        }
        if self.config.selected_model.is_empty() {
            self.status = "Error: Select a model first.".to_string();
            return;
        }
        let prompt = self.build_user_prompt();
        if prompt.trim().is_empty() {
            return;
        }
        self.auto_fetch_count = 0;
        self.active_conv_mut().messages.push(ChatMessage {
            role: "user".to_string(),
            content: prompt,
        });
        self.save_active_conv();
        self.outline = vec![OutlineItem {
            indent: 0,
            text: String::new(),
        }];
        for sel in self.selections.values_mut() {
            sel.selected = false;
        }
        self.send_to_ollama(ctx);
    }

    fn stop_streaming(&mut self) {
        if !self.is_streaming {
            return;
        }
        if let Some(flag) = self.cancel_flag.take() {
            flag.store(true, Ordering::Relaxed);
        }
        self.active_request_id = self.active_request_id.wrapping_add(1);
        self.is_streaming = false;
        if let Some(last) = self.active_conv_mut().messages.last_mut() {
            if last.role == "assistant" {
                if last.content.is_empty() {
                    last.content = "[Stopped]".to_string();
                } else {
                    last.content.push_str("\n\n[Stopped]");
                }
            }
        }
        self.save_active_conv();
        self.status = "Stopped by user".to_string();
    }

    fn send_to_ollama(&mut self, ctx: &egui::Context) {
        if self.config.selected_model.is_empty() {
            self.status = "Error: Select a model first.".to_string();
            return;
        }

        let mut messages = Vec::new();
        if !self.config.standing_rules.trim().is_empty() {
            messages.push(ChatMessage {
                role: "system".to_string(),
                content: self.config.standing_rules.clone(),
            });
        }
        messages.extend(self.active_conv().messages.clone());

        self.active_conv_mut().messages.push(ChatMessage {
            role: "assistant".to_string(),
            content: String::new(),
        });

        self.active_request_id = self.active_request_id.wrapping_add(1);
        let req_id = self.active_request_id;
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel_flag = Some(cancel.clone());

        let url = self.config.ollama_url.clone();
        let model = self.config.selected_model.clone();
        let keep_alive = self.config.keep_alive.clone();
        let tx = self.tx.clone();
        let ctx_clone = ctx.clone();

        self.is_streaming = true;
        self.status = format!("Waiting for {model} at {url}...");

        thread::spawn(move || {
            let res = stream_chat(&url, &model, &keep_alive, &messages, &cancel, |token| {
                let _ = tx.send(WorkerEvent::ChatToken(req_id, token));
                ctx_clone.request_repaint();
            });
            match res {
                Ok(()) => {
                    let _ = tx.send(WorkerEvent::ChatDone(req_id));
                }
                Err(e) => {
                    let _ = tx.send(WorkerEvent::ChatError(req_id, e));
                }
            }
            ctx_clone.request_repaint();
        });
    }

    fn poll_events(&mut self, ctx: &egui::Context) {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                WorkerEvent::ModelsLoaded(Ok(models)) => {
                    self.is_loading_models = false;
                    self.models = models;
                    if self.config.selected_model.is_empty()
                        || !self.models.contains(&self.config.selected_model)
                    {
                        if let Some(first) = self.models.first() {
                            self.config.selected_model = first.clone();
                        }
                    }
                    self.status = format!("Loaded {} model(s)", self.models.len());
                }
                WorkerEvent::ModelsLoaded(Err(e)) => {
                    self.is_loading_models = false;
                    self.status = format!("Ollama error: {e}");
                }
                WorkerEvent::ChatToken(req_id, tok) => {
                    if req_id != self.active_request_id {
                        continue;
                    }
                    self.status = format!("Streaming from {}...", self.config.selected_model);
                    if let Some(last) = self.active_conv_mut().messages.last_mut() {
                        last.content.push_str(&tok);
                    }
                }
                WorkerEvent::ChatDone(req_id) => {
                    if req_id != self.active_request_id {
                        continue;
                    }
                    self.is_streaming = false;
                    self.cancel_flag = None;
                    self.save_active_conv();
                    self.status = "Done".to_string();
                    self.maybe_handle_directives(ctx);
                }
                WorkerEvent::ChatError(req_id, e) => {
                    if req_id != self.active_request_id {
                        continue;
                    }
                    self.is_streaming = false;
                    self.cancel_flag = None;
                    self.status = format!("Error: {e}");
                    if let Some(last) = self.active_conv_mut().messages.last_mut() {
                        if last.content.is_empty() {
                            last.content = format!("[Error: {e}]");
                        }
                    }
                    self.save_active_conv();
                }
            }
        }
    }

    fn maybe_handle_directives(&mut self, ctx: &egui::Context) {
        let Some(root) = self.project_root.clone() else {
            return;
        };
        let Some(last) = self.active_conv().messages.last() else {
            return;
        };
        if last.role != "assistant" {
            return;
        }

        let directives = parse_directives(&last.content);
        if directives.is_empty() {
            return;
        }

        if self.auto_fetch_count >= MAX_AUTO_FETCH_ROUNDS {
            self.status = format!("Stopped after {MAX_AUTO_FETCH_ROUNDS} auto-fetch rounds.");
            return;
        }

        self.auto_fetch_count += 1;
        let payload = execute_directives(&root, &directives);
        self.active_conv_mut().messages.push(ChatMessage {
            role: "user".to_string(),
            content: payload,
        });
        self.save_active_conv();
        self.send_to_ollama(ctx);
    }

    fn render_tree(
        ui: &mut egui::Ui,
        dir: &Path,
        selections: &mut BTreeMap<PathBuf, FileSelection>,
    ) {
        let Ok(read_dir) = fs::read_dir(dir) else {
            return;
        };

        let mut dirs = Vec::new();
        let mut files = Vec::new();

        for entry in read_dir.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') || name == "target" || name == "node_modules" {
                continue;
            }
            let path = entry.path();
            if path.is_dir() {
                dirs.push((name, path));
            } else {
                files.push((name, path));
            }
        }

        dirs.sort_by(|a, b| a.0.cmp(&b.0));
        files.sort_by(|a, b| a.0.cmp(&b.0));

        for (name, path) in dirs {
            egui::CollapsingHeader::new(format!("📁 {name}"))
                .id_salt(&path)
                .default_open(false)
                .show(ui, |ui| {
                    Self::render_tree(ui, &path, selections);
                });
        }

        for (name, path) in files {
            let entry = selections.entry(path.clone()).or_insert_with(|| {
                let bytes = fs::metadata(&path).map(|m| m.len() as usize).unwrap_or(0);
                FileSelection {
                    selected: false,
                    line_range: String::new(),
                    approx_tokens: bytes / 4,
                }
            });

            ui.horizontal(|ui| {
                ui.checkbox(&mut entry.selected, &name);
                ui.label(
                    egui::RichText::new(format!("~{}t", entry.approx_tokens))
                        .small()
                        .weak(),
                );
                if entry.selected {
                    ui.add(
                        egui::TextEdit::singleline(&mut entry.line_range)
                            .desired_width(64.0)
                            .hint_text("start-end"),
                    );
                }
            });
        }
    }
}

impl eframe::App for PromptBuilderApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if !self.ui_initialized {
            self.apply_theme(ctx);
            ctx.set_zoom_factor(self.config.zoom_factor);
            self.ui_initialized = true;
        } else {
            // Persist native Cmd+/Cmd-/Cmd+0 zoom changes to config.json
            let current_zoom = ctx.zoom_factor();
            if (current_zoom - self.config.zoom_factor).abs() > 0.005 {
                self.set_zoom(ctx, current_zoom);
            }
        }

        self.poll_events(ctx);
        if self.is_loading_models || self.is_streaming {
            ctx.request_repaint_after(Duration::from_millis(200));
        }

        // Global Cmd+Enter (macOS) / Ctrl+Enter (Win/Linux) to send
        let send_shortcut =
            ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter));
        if send_shortcut {
            self.trigger_send(ctx);
        }

        // Top Header Bar
        egui::TopBottomPanel::top("header").show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label("Ollama:");
                let url_resp = ui.add(
                    egui::TextEdit::singleline(&mut self.config.ollama_url).desired_width(185.0),
                );
                if url_resp.lost_focus() {
                    self.config.save();
                }

                if ui.button("Refresh").clicked() {
                    self.config.save();
                    self.refresh_models(Some(ctx));
                }

                ui.separator();
                ui.label("Model:");
                let prev_model = self.config.selected_model.clone();
                egui::ComboBox::from_id_salt("model_selector")
                    .selected_text(if self.config.selected_model.is_empty() {
                        "(none)"
                    } else {
                        &self.config.selected_model
                    })
                    .show_ui(ui, |ui| {
                        for m in &self.models {
                            ui.selectable_value(&mut self.config.selected_model, m.clone(), m);
                        }
                    });
                if self.config.selected_model != prev_model {
                    self.config.save();
                }

                ui.separator();
                if ui.button("Open Folder...").clicked() {
                    if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                        self.project_root = Some(folder.clone());
                        self.config.last_project_dir = Some(folder);
                        self.selections.clear();
                        self.config.save();
                    }
                }

                ui.separator();
                let current_title = self.active_conv().title.clone();
                let mut switch_idx: Option<usize> = None;
                egui::ComboBox::from_id_salt("conv_selector")
                    .width(160.0)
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
                }

                if ui
                    .add_enabled(!self.is_streaming, egui::Button::new("New"))
                    .clicked()
                {
                    self.new_conversation();
                }

                if ui
                    .add_enabled(!self.is_streaming, egui::Button::new("Clear"))
                    .clicked()
                {
                    self.active_conv_mut().messages.clear();
                    self.active_conv_mut().title = "New conversation".to_string();
                    self.save_active_conv();
                    self.auto_fetch_count = 0;
                    self.status = "Cleared conversation".to_string();
                }

                if ui
                    .add_enabled(!self.is_streaming, egui::Button::new("Delete"))
                    .on_hover_text("Delete current conversation from disk")
                    .clicked()
                {
                    self.delete_active_conversation();
                }
            });
        });

        // Bottom Status Bar + Theme & Zoom Controls
        egui::TopBottomPanel::bottom("status_bar").show(ctx, |ui| {
            ui.horizontal(|ui| {
                let is_err = self.status.starts_with("Error")
                    || self.status.starts_with("Ollama error")
                    || self.status.starts_with("Apply failed")
                    || self.status.starts_with("Save failed");
                let err_color = if self.config.dark_mode {
                    egui::Color32::LIGHT_RED
                } else {
                    egui::Color32::from_rgb(185, 30, 30)
                };
                let text = if is_err {
                    egui::RichText::new(&self.status).small().color(err_color)
                } else {
                    egui::RichText::new(&self.status).small().weak()
                };
                ui.label(text);

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let theme_label = if self.config.dark_mode {
                        "☀ Light"
                    } else {
                        "🌙 Dark"
                    };
                    if ui
                        .small_button(theme_label)
                        .on_hover_text("Toggle light/dark theme")
                        .clicked()
                    {
                        self.config.dark_mode = !self.config.dark_mode;
                        self.apply_theme(ctx);
                        self.config.save();
                    }

                    ui.separator();

                    let zoom_hint = if cfg!(target_os = "macos") {
                        "Zoom (⌘+ / ⌘- / ⌘0)"
                    } else {
                        "Zoom (Ctrl+ / Ctrl- / Ctrl+0)"
                    };
                    if ui.small_button("A+").on_hover_text(zoom_hint).clicked() {
                        let next = self.config.zoom_factor + ZOOM_STEP;
                        self.set_zoom(ctx, next);
                    }
                    let pct = (self.config.zoom_factor * 100.0).round() as i32;
                    if ui
                        .small_button(format!("{pct}%"))
                        .on_hover_text("Reset zoom to 100%")
                        .clicked()
                    {
                        self.set_zoom(ctx, 1.0);
                    }
                    if ui.small_button("A-").on_hover_text(zoom_hint).clicked() {
                        let next = self.config.zoom_factor - ZOOM_STEP;
                        self.set_zoom(ctx, next);
                    }
                });
            });
        });

        // Left Column: Standing Rules + Project Tree + Outline Editor + Copy/Send/Stop
        let max_left_width = (ctx.screen_rect().width() - 260.0).max(320.0);
        egui::SidePanel::left("left_pane")
            .default_width(430.0)
            .min_width(300.0)
            .max_width(max_left_width)
            .resizable(true)
            .show(ctx, |ui| {
                egui::CollapsingHeader::new("Standing Rules")
                    .default_open(false)
                    .show(ui, |ui| {
                        let resp = ui.add(
                            egui::TextEdit::multiline(&mut self.config.standing_rules)
                                .desired_rows(7)
                                .desired_width(f32::INFINITY)
                                .font(egui::TextStyle::Monospace),
                        );
                        if resp.changed() {
                            self.config.save();
                        }
                        ui.horizontal(|ui| {
                            if ui.small_button("Reset Defaults").clicked() {
                                self.config.standing_rules = DEFAULT_STANDING_RULES.to_string();
                                self.config.save();
                            }
                            ui.label(egui::RichText::new("Auto-saved to disk").small().weak());
                        });
                    });

                ui.separator();

                ui.horizontal(|ui| {
                    ui.strong("Project Files");
                    if let Some(root) = &self.project_root {
                        ui.label(
                            egui::RichText::new(root.to_string_lossy().as_ref())
                                .small()
                                .weak(),
                        );
                    }
                });

                egui::ScrollArea::vertical()
                    .id_salt("file_tree_scroll")
                    .max_height(260.0)
                    .show(ui, |ui| {
                        if let Some(root) = self.project_root.clone() {
                            Self::render_tree(ui, &root, &mut self.selections);
                        } else {
                            ui.label(
                                egui::RichText::new("Click 'Open Folder...' to browse a project.")
                                    .weak(),
                            );
                        }
                    });

                ui.separator();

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
                        ui.label(egui::RichText::new(send_hint).small().weak());
                    });
                });

                let mut add_after: Option<(usize, usize)> = None;
                let mut remove_idx: Option<usize> = None;
                let mut indent_delta: Option<(usize, isize)> = None;
                let mut move_focus: Option<usize> = None;

                egui::ScrollArea::vertical()
                    .id_salt("outline_scroll")
                    .max_height(220.0)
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
                                ui.add_space((indent as f32) * 16.0);
                                ui.label("•");
                                let text_w = (ui.available_width() - 116.0).max(40.0);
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
                                let btn_size = egui::vec2(22.0, 20.0);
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

                ui.separator();

                // Include Rules + Copy (left) | Send / Stop (right-justified)
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.copy_include_rules, "Include Rules");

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
                            .fill(egui::Color32::from_rgb(180, 50, 50));
                            if ui
                                .add(stop_btn)
                                .on_hover_text("Stop waiting for the LLM response")
                                .clicked()
                            {
                                self.stop_streaming();
                            }
                        } else {
                            let can_send = !self.config.selected_model.is_empty();
                            let send_tooltip = if cfg!(target_os = "macos") {
                                "Send prompt (⌘+Enter)"
                            } else {
                                "Send prompt (Ctrl+Enter)"
                            };
                            if ui
                                .add_enabled(can_send, egui::Button::new("  Send  "))
                                .on_hover_text(send_tooltip)
                                .clicked()
                            {
                                self.trigger_send(ctx);
                            }
                        }
                    });
                });

                ui.label(
                    egui::RichText::new(format!(
                        "Outgoing: ~{}t  |  Chat: ~{}t",
                        self.estimate_outgoing_tokens(),
                        self.estimate_chat_tokens()
                    ))
                    .small()
                    .weak(),
                );
            });

        // Right Column: Conversation Transcript
        let mut pending_apply: Option<Vec<CodeChange>> = None;
        let mut pending_save_as: Option<(String, String)> = None;
        let msg_count = self.active_conv().messages.len();
        let dark_mode = self.config.dark_mode;

        egui::CentralPanel::default().show(ctx, |ui| {
            ui.strong("Transcript");
            ui.separator();

            egui::ScrollArea::vertical()
                .id_salt("transcript_scroll")
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    let messages = &self.active_conv().messages;
                    for (i, msg) in messages.iter().enumerate() {
                        if i > 0 {
                            let prev_role = messages[i - 1].role.as_str();
                            if prev_role == "user" && msg.role == "assistant" {
                                draw_dotted_divider(ui);
                            } else {
                                draw_heavy_double_divider(ui);
                            }
                        }
                        ui.horizontal_wrapped(|ui| {
                            let user_color = if dark_mode {
                                egui::Color32::LIGHT_BLUE
                            } else {
                                egui::Color32::from_rgb(0, 90, 180)
                            };
                            let llm_color = if dark_mode {
                                egui::Color32::LIGHT_GREEN
                            } else {
                                egui::Color32::from_rgb(20, 130, 50)
                            };
                            let label = match msg.role.as_str() {
                                "user" => egui::RichText::new("YOU").strong().color(user_color),
                                "assistant" => egui::RichText::new("LLM").strong().color(llm_color),
                                other => egui::RichText::new(other.to_uppercase()).strong(),
                            };
                            ui.label(label);
                            if ui.small_button("Copy").clicked() {
                                ctx.copy_text(msg.content.clone());
                            }
                            if msg.role == "assistant" {
                                let changes = parse_changes(&msg.content);
                                if !changes.is_empty() {
                                    if ui
                                        .small_button(format!("Apply ({})", changes.len()))
                                        .on_hover_text(
                                            "Apply changes relative to open project folder",
                                        )
                                        .clicked()
                                    {
                                        pending_apply = Some(changes.clone());
                                    }

                                    let writes: Vec<(&String, &String)> = changes
                                        .iter()
                                        .filter_map(|c| match c {
                                            CodeChange::Write { path, content } => {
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
                                            .small_button(btn_label)
                                            .on_hover_text(format!("Save {fname} to disk"))
                                            .clicked()
                                        {
                                            pending_save_as =
                                                Some((fname.to_string(), (*content).clone()));
                                        }
                                    }
                                }
                            }
                        });
                        let display_text = if self.is_streaming
                            && i + 1 == msg_count
                            && msg.role == "assistant"
                            && msg.content.is_empty()
                        {
                            "(waiting for model...)"
                        } else {
                            msg.content.as_str()
                        };
                        ui.add(
                            egui::Label::new(egui::RichText::new(display_text).monospace())
                                .wrap()
                                .selectable(true),
                        );
                        ui.add_space(6.0);
                    }
                });
        });

        if let Some(changes) = pending_apply {
            if let Some(root) = &self.project_root {
                match apply_changes(root, &changes) {
                    Ok(n) => self.status = format!("Applied {n} change(s)"),
                    Err(e) => self.status = format!("Apply failed: {e}"),
                }
            } else {
                self.status = "Error: Open a project folder before applying changes.".to_string();
            }
        }

        if let Some((suggested_name, content)) = pending_save_as {
            let mut dialog = rfd::FileDialog::new().set_file_name(&suggested_name);
            if let Some(root) = &self.project_root {
                dialog = dialog.set_directory(root);
            }
            if let Some(dest) = dialog.save_file() {
                match fs::write(&dest, content) {
                    Ok(()) => {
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
