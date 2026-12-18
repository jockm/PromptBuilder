use crate::ollama::ChatMessage;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Conversation {
    pub id: String,
    pub title: String,
    pub updated_at: u64,
    pub model: String,
    pub messages: Vec<ChatMessage>,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn generate_id() -> String {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    format!("conv_{}_{:03}", dur.as_secs(), dur.subsec_millis())
}

pub fn conversations_dir() -> Option<PathBuf> {
    dirs::data_local_dir()
        .or_else(dirs::config_dir)
        .map(|d| d.join("promptbuilder").join("conversations"))
}

impl Conversation {
    pub fn new(model: &str) -> Self {
        Self {
            id: generate_id(),
            title: "New conversation".to_string(),
            updated_at: now_secs(),
            model: model.to_string(),
            messages: Vec::new(),
        }
    }

    pub fn touch(&mut self, model: &str) {
        self.updated_at = now_secs();
        if !model.is_empty() {
            self.model = model.to_string();
        }
        if self.title == "New conversation" {
            if let Some(first_user) = self.messages.iter().find(|m| m.role == "user") {
                if let Some(t) = derive_title(&first_user.content) {
                    self.title = t;
                }
            }
        }
    }

    pub fn save(&self) {
        let Some(dir) = conversations_dir() else {
            return;
        };
        let _ = fs::create_dir_all(&dir);
        let path = dir.join(format!("{}.json", self.id));
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(path, json);
        }
    }

    pub fn delete(id: &str) {
        let Some(dir) = conversations_dir() else {
            return;
        };
        let _ = fs::remove_file(dir.join(format!("{id}.json")));
    }

    pub fn load_all() -> Vec<Self> {
        let Some(dir) = conversations_dir() else {
            return Vec::new();
        };
        let Ok(entries) = fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut list: Vec<Self> = entries
            .flatten()
            .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("json"))
            .filter_map(|e| fs::read_to_string(e.path()).ok())
            .filter_map(|s| serde_json::from_str::<Self>(&s).ok())
            .collect();
        list.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        list
    }
}

fn derive_title(content: &str) -> Option<String> {
    let mut in_xml_block = false;
    for line in content.lines() {
        let t = line.trim();
        if t.starts_with("<file ") || t.starts_with("<list ") {
            in_xml_block = true;
            continue;
        }
        if t.starts_with("</file>") || t.starts_with("</list>") {
            in_xml_block = false;
            continue;
        }
        if in_xml_block || t.is_empty() {
            continue;
        }
        let cleaned = t.trim_start_matches(['-', '*', '•', ' ']);
        if !cleaned.is_empty() {
            let truncated: String = cleaned.chars().take(38).collect();
            return Some(if cleaned.chars().count() > 38 {
                format!("{truncated}...")
            } else {
                truncated
            });
        }
    }
    None
}
