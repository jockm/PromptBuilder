#![allow(dead_code)]

use crate::config::{AppConfig, BackendKind};
use crate::directives::{
    execute_directives, format_file_block, parse_directives, parse_line_range, UndoSnapshot,
};
use crate::history::Conversation;
use crate::ollama::{
    fetch_models, fetch_ps, stream_chat, unload_model, ChatMessage, MessageMetrics, RunningModel,
};
use crate::runner::WakeFn;
use crate::secrets;
use crate::tree::TreeNode;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Instant;

pub const MAX_AUTO_FETCH_ROUNDS: usize = 3;

enum WorkerEvent {
    ModelsLoaded(Result<Vec<String>, String>),
    PsLoaded(Result<Vec<RunningModel>, String>),
    ModelUnloaded(Result<String, String>),
    ChatToken(u64, String),
    ChatDone(u64, Option<MessageMetrics>),
    ChatError(u64, String),
}

#[derive(Clone)]
pub struct FileSelection {
    pub selected: bool,
    pub line_range: String,
    pub approx_tokens: usize,
}

#[derive(Clone)]
pub struct OutlineItem {
    pub indent: usize,
    pub text: String,
}

pub fn split_thinking(content: &str) -> (Vec<String>, String, bool) {
    let mut thinking = Vec::new();
    let mut visible = String::new();
    let mut rest = content;
    let mut unclosed = false;

    while let Some(start) = rest.find("<think>") {
        visible.push_str(&rest[..start]);
        let after_open = &rest[start + "<think>".len()..];
        if let Some(end) = after_open.find("</think>") {
            let block = after_open[..end].trim();
            if !block.is_empty() {
                thinking.push(block.to_string());
            }
            rest = &after_open[end + "</think>".len()..];
        } else {
            let block = after_open.trim();
            if !block.is_empty() {
                thinking.push(block.to_string());
            }
            unclosed = true;
            rest = "";
            break;
        }
    }

    visible.push_str(rest);
    let cleaned_visible = visible.trim_start_matches(['\r', '\n']).to_string();
    (thinking, cleaned_visible, unclosed)
}

pub struct AppCore {
    pub rt: tokio::runtime::Runtime,
    pub config: AppConfig,
    pub active_key_cache: String,
    pub active_key_loaded_for: String,
    pub models: Vec<String>,
    pub running_models: Vec<RunningModel>,
    pub last_ps_poll: Instant,

    pub status: String,
    pub last_metrics: Option<MessageMetrics>,
    pub is_loading_models: bool,
    pub is_streaming: bool,
    pub active_request_id: u64,
    pub chat_abort: Option<tokio::task::AbortHandle>,
    pub auto_fetch_count: usize,

    pub project_root: Option<PathBuf>,
    pub file_tree: Vec<TreeNode>,
    pub selections: BTreeMap<PathBuf, FileSelection>,
    pub outline: Vec<OutlineItem>,

    pub conversations: Vec<Conversation>,
    pub active_conv_idx: usize,

    pub undo_stack: Vec<UndoSnapshot>,

    tx: Sender<WorkerEvent>,
    rx: Receiver<WorkerEvent>,
}

impl AppCore {
    pub fn new() -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("Failed to create Tokio runtime");

        let config = AppConfig::load();
        let (tx, rx) = mpsc::channel();
        let project_root = config
            .last_project_dir
            .clone()
            .filter(|p| p.exists() && p.is_dir());

        let file_tree = project_root
            .as_deref()
            .map(TreeNode::build)
            .unwrap_or_default();

        let mut conversations = Conversation::load_all();
        if conversations.is_empty() {
            conversations.push(Conversation::new(&config.selected_model));
        }

        let mut core = Self {
            rt,
            config,
            active_key_cache: String::new(),
            active_key_loaded_for: String::new(),
            models: Vec::new(),
            running_models: Vec::new(),
            last_ps_poll: Instant::now(),
            status: "Ready".to_string(),
            last_metrics: None,
            is_loading_models: false,
            is_streaming: false,
            active_request_id: 0,
            chat_abort: None,
            auto_fetch_count: 0,
            project_root,
            file_tree,
            selections: BTreeMap::new(),
            outline: vec![OutlineItem {
                indent: 0,
                text: String::new(),
            }],
            conversations,
            active_conv_idx: 0,
            undo_stack: Vec::new(),
            tx,
            rx,
        };

        core.reload_active_key();
        core.refresh_models(None);
        core.refresh_ps(None);
        core
    }

    pub fn reload_active_key(&mut self) {
        let target = self.config.effective_key_url(self.config.active_url());
        if self.active_key_loaded_for == target {
            return;
        }
        self.active_key_loaded_for = target.clone();
        match secrets::get_key(&target) {
            Ok(Some(k)) => {
                self.active_key_cache = k;
                self.config.record_saved_key(&target);
            }
            Ok(None) => {
                self.active_key_cache.clear();
            }
            Err(e) => {
                self.active_key_cache.clear();
                self.status = format!("Error: {e}");
            }
        }
    }

    pub fn force_reload_active_key(&mut self) {
        self.active_key_loaded_for.clear();
        self.reload_active_key();
    }

    pub fn set_initial_dir(&mut self, dir: PathBuf) {
        if dir.is_dir() {
            let resolved = fs::canonicalize(&dir).unwrap_or(dir);
            self.project_root = Some(resolved);
            self.reload_file_tree();
        } else {
            self.status = format!("Directory not found: {}", dir.display());
        }
    }

    pub fn reload_file_tree(&mut self) {
        self.file_tree = self
            .project_root
            .as_deref()
            .map(TreeNode::build)
            .unwrap_or_default();
        self.selections.retain(|p, _| p.exists());
        for (path, sel) in self.selections.iter_mut() {
            if let Ok(m) = fs::metadata(path) {
                sel.approx_tokens = (m.len() as usize) / 4;
            }
        }
    }

    pub fn active_conv(&self) -> &Conversation {
        &self.conversations[self.active_conv_idx]
    }

    pub fn active_conv_mut(&mut self) -> &mut Conversation {
        &mut self.conversations[self.active_conv_idx]
    }

    pub fn save_active_conv(&mut self) {
        let model = self.config.selected_model.clone();
        let conv = self.active_conv_mut();
        conv.touch(&model);
        conv.save();
    }

    pub fn new_conversation(&mut self) {
        if !self.active_conv().messages.is_empty() {
            self.save_active_conv();
        }
        let fresh = Conversation::new(&self.config.selected_model);
        self.conversations.insert(0, fresh);
        self.active_conv_idx = 0;
        self.auto_fetch_count = 0;
        self.last_metrics = None;
        self.status = "Started new conversation".to_string();
    }

    pub fn delete_active_conversation(&mut self) {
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
        self.last_metrics = None;
        self.status = "Deleted conversation".to_string();
    }

    pub fn refresh_models(&mut self, wake: Option<WakeFn>) {
        let backend = self.config.backend;
        let url = self.config.active_url().to_string();
        let api_key = self.active_key_cache.clone();
        let tx = self.tx.clone();
        self.is_loading_models = true;
        self.status = format!("Fetching models from {url}...");

        self.rt.spawn(async move {
            let res = fetch_models(backend, &url, &api_key).await;
            let _ = tx.send(WorkerEvent::ModelsLoaded(res));
            if let Some(w) = wake {
                w();
            }
        });
    }

    pub fn refresh_ps(&mut self, wake: Option<WakeFn>) {
        self.last_ps_poll = Instant::now();
        let backend = self.config.backend;
        let url = self.config.active_url().to_string();
        let api_key = self.active_key_cache.clone();
        let tx = self.tx.clone();

        self.rt.spawn(async move {
            let res = fetch_ps(backend, &url, &api_key).await;
            let _ = tx.send(WorkerEvent::PsLoaded(res));
            if let Some(w) = wake {
                w();
            }
        });
    }

    pub fn trigger_unload(&mut self, wake: Option<WakeFn>) {
        if self.config.backend != BackendKind::Ollama || self.config.selected_model.is_empty() {
            return;
        }
        let url = self.config.ollama_url.clone();
        let api_key = self.active_key_cache.clone();
        let model = self.config.selected_model.clone();
        let tx = self.tx.clone();
        self.status = format!("Unloading {model}...");

        self.rt.spawn(async move {
            let res = unload_model(&url, &api_key, &model).await.map(|()| model);
            let _ = tx.send(WorkerEvent::ModelUnloaded(res));
            if let Some(w) = wake {
                w();
            }
        });
    }

    pub fn build_user_prompt(&self) -> String {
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

    pub fn build_clipboard_prompt(&self) -> String {
        let user_prompt = self.build_user_prompt();
        let include_rules =
            self.config.include_rules && !self.config.standing_rules.trim().is_empty();

        match (include_rules, user_prompt.is_empty()) {
            (true, false) => format!("{}\n\n{}", self.config.standing_rules.trim(), user_prompt),
            (true, true) => self.config.standing_rules.trim().to_string(),
            (false, _) => user_prompt,
        }
    }

    pub fn estimate_outgoing_tokens(&self) -> usize {
        let rules_chars = if self.config.include_rules {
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

    pub fn estimate_chat_tokens(&self) -> usize {
        let msg_chars: usize = self
            .active_conv()
            .messages
            .iter()
            .map(|m| m.content.len())
            .sum();
        let rules_chars = if self.config.include_rules {
            self.config.standing_rules.len()
        } else {
            0
        };
        (msg_chars + rules_chars) / 4
    }

    pub fn clear_composer(&mut self) {
        self.outline = vec![OutlineItem {
            indent: 0,
            text: String::new(),
        }];
        for sel in self.selections.values_mut() {
            sel.selected = false;
        }
    }

    pub fn trigger_send(&mut self, wake: Option<WakeFn>) {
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
            metrics: None,
        });
        self.save_active_conv();
        self.clear_composer();
        self.send_to_backend(wake);
    }

    pub fn stop_streaming(&mut self) {
        if !self.is_streaming {
            return;
        }
        if let Some(handle) = self.chat_abort.take() {
            handle.abort();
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
        self.status = "Stopped by user (connection closed)".to_string();
    }

    pub fn send_to_backend(&mut self, wake: Option<WakeFn>) {
        if self.config.selected_model.is_empty() {
            self.status = "Error: Select a model first.".to_string();
            return;
        }

        let mut messages = Vec::new();
        if self.config.include_rules && !self.config.standing_rules.trim().is_empty() {
            messages.push(ChatMessage {
                role: "system".to_string(),
                content: self.config.standing_rules.clone(),
                metrics: None,
            });
        }
        messages.extend(self.active_conv().messages.clone());

        self.active_conv_mut().messages.push(ChatMessage {
            role: "assistant".to_string(),
            content: String::new(),
            metrics: None,
        });

        self.active_request_id = self.active_request_id.wrapping_add(1);
        let req_id = self.active_request_id;

        let backend = self.config.backend;
        let url = self.config.active_url().to_string();
        let api_key = self.active_key_cache.clone();
        let model = self.config.selected_model.clone();
        let keep_alive = self.config.keep_alive.clone();
        let opts = self.config.model_options.clone();
        let tx = self.tx.clone();

        self.is_streaming = true;
        self.status = format!("Waiting for {model} at {url}...");

        let join = self.rt.spawn(async move {
            let wake_tok = wake.clone();
            let tx_tok = tx.clone();
            let res = stream_chat(
                backend,
                &url,
                &api_key,
                &model,
                &keep_alive,
                &opts,
                &messages,
                move |token| {
                    let _ = tx_tok.send(WorkerEvent::ChatToken(req_id, token));
                    if let Some(ref w) = wake_tok {
                        w();
                    }
                },
            )
            .await;
            match res {
                Ok(metrics) => {
                    let _ = tx.send(WorkerEvent::ChatDone(req_id, metrics));
                }
                Err(e) => {
                    let _ = tx.send(WorkerEvent::ChatError(req_id, e));
                }
            }
            if let Some(ref w) = wake {
                w();
            }
        });
        self.chat_abort = Some(join.abort_handle());
    }

    pub fn poll_events(&mut self, wake: Option<WakeFn>) -> bool {
        let mut completed = false;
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
                    self.status = format!("Backend error: {e}");
                }
                WorkerEvent::PsLoaded(Ok(running)) => {
                    self.running_models = running;
                }
                WorkerEvent::PsLoaded(Err(_)) => {
                    self.running_models.clear();
                }
                WorkerEvent::ModelUnloaded(Ok(model)) => {
                    self.status = format!("Unloaded {model}");
                    self.refresh_ps(wake.clone());
                }
                WorkerEvent::ModelUnloaded(Err(e)) => {
                    self.status = format!("Error: {e}");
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
                WorkerEvent::ChatDone(req_id, metrics) => {
                    if req_id != self.active_request_id {
                        continue;
                    }
                    self.is_streaming = false;
                    self.chat_abort = None;
                    if let Some(last) = self.active_conv_mut().messages.last_mut() {
                        last.metrics = metrics.clone();
                    }
                    self.last_metrics = metrics;
                    self.save_active_conv();
                    self.status = "Done".to_string();
                    self.refresh_ps(wake.clone());
                    self.maybe_handle_directives(wake.clone());
                    if !self.is_streaming {
                        completed = true;
                    }
                }
                WorkerEvent::ChatError(req_id, e) => {
                    if req_id != self.active_request_id {
                        continue;
                    }
                    self.is_streaming = false;
                    self.chat_abort = None;
                    self.status = format!("Error: {e}");
                    if let Some(last) = self.active_conv_mut().messages.last_mut() {
                        if last.content.is_empty() {
                            last.content = format!("[Error: {e}]");
                        }
                    }
                    self.save_active_conv();
                    completed = true;
                }
            }
        }
        completed
    }

    pub fn maybe_handle_directives(&mut self, wake: Option<WakeFn>) {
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

        if !self.config.auto_fetch {
            self.status = format!(
                "LLM requested {} file/list item(s) — click Fulfill & Send or Fulfill & Copy in transcript",
                directives.len()
            );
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
            metrics: None,
        });
        self.save_active_conv();
        self.send_to_backend(wake);
    }

    pub fn insert_output_xml(&mut self, xml: String) -> usize {
        if self.outline.len() == 1 && self.outline[0].text.trim().is_empty() {
            self.outline[0].text = xml;
            self.status = "Inserted <output> into prompt outline.".to_string();
            0
        } else {
            self.outline.push(OutlineItem { indent: 0, text: xml });
            self.status = "Inserted <output> into prompt outline.".to_string();
            self.outline.len() - 1
        }
    }

    pub fn send_output_xml(&mut self, xml: String, wake: Option<WakeFn>) {
        if self.is_streaming {
            return;
        }
        self.auto_fetch_count = 0;
        self.active_conv_mut().messages.push(ChatMessage {
            role: "user".to_string(),
            content: xml,
            metrics: None,
        });
        self.save_active_conv();
        self.send_to_backend(wake);
    }
}
