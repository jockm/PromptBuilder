#![cfg_attr(not(feature = "gui"), allow(dead_code))]
use crate::secrets;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

pub const CURRENT_RULES_VERSION: u32 = 8;

pub const CODING_XML_RULES: &str = "\
<rules>
0. For general questions, reply in plain text. Only use <list>, <file>, <edit>, or <write> when asked to inspect, create, or modify code/files.
1. Context uses <file path=\"...\" lines=\"start-end\">...</file> and <list path=\"...\">...</list>.
2. All paths MUST be relative to the project root (no leading \"/\", no \"..\").
3. To inspect more files before answering, reply ONLY with self-closing tags (one per line):
   <list path=\"dir\" />
   <file path=\"relative/path\" />
   <file path=\"relative/path\" lines=\"start-end\" />
4. For targeted edits to an existing file, output:
   <edit path=\"relative/path\">
   <<<<<<< SEARCH
   exact existing lines
   =======
   replacement lines
   >>>>>>> REPLACE
   </edit>
5. For new files or full rewrites, output raw code inside <write> (never use CDATA or <file> for output):
   <write path=\"relative/path\">
   full file content
   </write>
- To run a command or shell script on the user\'s machine (in the project root), emit a <run> block. The user\'s app will show a Run button for approval and return the result in an <output> tag. Do not pipe output just to truncate it; optionally include `after=\"...\"` and `lines=\"N\"` attributes to hint which lines to keep:
  <run>cargo test</run>
  <run after=\"test result:\" lines=\"20\">cargo test</run>
6. Be terse. Output only requested code or direct answers. Never repeat unchanged code.
</rules>";

pub const CODE_REVIEW_RULES: &str = "\
<rules>
1. Context uses <file path=\"...\" lines=\"start-end\">...</file> and <list path=\"...\">...</list>.
2. To inspect additional files before reviewing, reply ONLY with:
   <list path=\"dir\" />
   <file path=\"relative/path\" />
   <file path=\"relative/path\" lines=\"start-end\" />
3. Review the provided code concisely: list bugs, edge cases, and performance or safety issues with file/line references. Do not rewrite whole files unless asked.
</rules>";

pub const PLAIN_CHAT_RULES: &str = "\
Be direct, concise, and accurate. Answer in plain text without extra filler.";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum BackendKind {
    #[default]
    Ollama,
    OpenAiCompat,
}

impl BackendKind {
    pub const ALL: [BackendKind; 2] = [BackendKind::Ollama, BackendKind::OpenAiCompat];

    pub fn label(self) -> &'static str {
        match self {
            BackendKind::Ollama => "Ollama",
            BackendKind::OpenAiCompat => "llamafile / OpenAI",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RulePreset {
    pub name: String,
    pub content: String,
}

pub fn default_rule_presets() -> Vec<RulePreset> {
    vec![
        RulePreset {
            name: "Coding (XML)".to_string(),
            content: CODING_XML_RULES.to_string(),
        },
        RulePreset {
            name: "Code Review".to_string(),
            content: CODE_REVIEW_RULES.to_string(),
        },
        RulePreset {
            name: "Plain Chat".to_string(),
            content: PLAIN_CHAT_RULES.to_string(),
        },
    ]
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum ThinkMode {
    #[default]
    Auto,
    Off,
    On,
    Low,
    Medium,
    High,
}

impl ThinkMode {
    pub const ALL: [ThinkMode; 6] = [
        ThinkMode::Auto,
        ThinkMode::Off,
        ThinkMode::On,
        ThinkMode::Low,
        ThinkMode::Medium,
        ThinkMode::High,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ThinkMode::Auto => "Auto",
            ThinkMode::Off => "Off",
            ThinkMode::On => "On",
            ThinkMode::Low => "Low",
            ThinkMode::Medium => "Medium",
            ThinkMode::High => "High",
        }
    }

    pub fn to_json_value(self) -> Option<serde_json::Value> {
        match self {
            ThinkMode::Auto => None,
            ThinkMode::Off => Some(serde_json::Value::Bool(false)),
            ThinkMode::On => Some(serde_json::Value::Bool(true)),
            ThinkMode::Low => Some(serde_json::Value::String("low".to_string())),
            ThinkMode::Medium => Some(serde_json::Value::String("medium".to_string())),
            ThinkMode::High => Some(serde_json::Value::String("high".to_string())),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelOptions {
    #[serde(default)]
    pub num_ctx: Option<u32>,
    #[serde(default)]
    pub think: ThinkMode,
    #[serde(default)]
    pub use_temperature: bool,
    #[serde(default = "default_temp")]
    pub temperature: f32,
    #[serde(default)]
    pub use_repeat_penalty: bool,
    #[serde(default = "default_repeat_penalty")]
    pub repeat_penalty: f32,
    #[serde(default)]
    pub num_predict: Option<i32>,
}

fn default_temp() -> f32 {
    0.2
}

fn default_repeat_penalty() -> f32 {
    1.15
}

impl Default for ModelOptions {
    fn default() -> Self {
        Self {
            num_ctx: None,
            think: ThinkMode::Auto,
            use_temperature: false,
            temperature: default_temp(),
            use_repeat_penalty: false,
            repeat_penalty: default_repeat_penalty(),
            num_predict: None,
        }
    }
}

impl ModelOptions {
    pub fn apply_coding_preset(&mut self) {
        self.use_temperature = true;
        self.temperature = 0.2;
        self.use_repeat_penalty = true;
        self.repeat_penalty = 1.15;
        if self.num_ctx.is_none() {
            self.num_ctx = Some(8192);
        }
    }
}

fn default_openai_url() -> String {
    "http://127.0.0.1:8080".to_string()
}

fn default_keep_alive() -> String {
    "5m".to_string()
}

fn default_true() -> bool {
    true
}

fn default_zoom_factor() -> f32 {
    1.0
}

fn default_active_preset() -> String {
    "Coding (XML)".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default)]
    pub backend: BackendKind,
    pub ollama_url: String,
    #[serde(default = "default_openai_url")]
    pub openai_url: String,
    /// Legacy plaintext field: migrated to OS Keychain on load and never written back.
    #[serde(default, skip_serializing)]
    pub api_key: String,
    /// Non-secret list of normalized URLs that have a key saved in the OS Keychain.
    #[serde(default)]
    pub saved_key_urls: Vec<String>,
    /// Non-secret links: normalized_url -> target_normalized_url whose Keychain entry is reused.
    #[serde(default)]
    pub key_links: BTreeMap<String, String>,
    pub selected_model: String,
    pub standing_rules: String,
    pub last_project_dir: Option<PathBuf>,
    #[serde(default = "default_keep_alive")]
    pub keep_alive: String,
    #[serde(default)]
    pub rules_version: u32,
    #[serde(default = "default_true")]
    pub dark_mode: bool,
    #[serde(default = "default_zoom_factor")]
    pub zoom_factor: f32,
    #[serde(default = "default_true")]
    pub include_rules: bool,
    #[serde(default = "default_true")]
    pub auto_fetch: bool,
    #[serde(default)]
    pub hide_thinking: bool,
    #[serde(default = "default_true")]
    pub render_markdown: bool,
    #[serde(default = "default_true")]
    pub syntax_highlight: bool,
    #[serde(default = "default_true")]
    pub notify_on_complete: bool,
    #[serde(default = "default_rule_presets")]
    pub rule_presets: Vec<RulePreset>,
    #[serde(default = "default_active_preset")]
    pub active_preset: String,
    #[serde(default)]
    pub model_options: ModelOptions,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            backend: BackendKind::Ollama,
            ollama_url: "http://localhost:11434".to_string(),
            openai_url: default_openai_url(),
            api_key: String::new(),
            saved_key_urls: Vec::new(),
            key_links: BTreeMap::new(),
            selected_model: String::new(),
            standing_rules: CODING_XML_RULES.to_string(),
            last_project_dir: None,
            keep_alive: default_keep_alive(),
            rules_version: CURRENT_RULES_VERSION,
            dark_mode: true,
            zoom_factor: default_zoom_factor(),
            include_rules: true,
            auto_fetch: true,
            hide_thinking: false,
            render_markdown: true,
            syntax_highlight: true,
            notify_on_complete: true,
            rule_presets: default_rule_presets(),
            active_preset: default_active_preset(),
            model_options: ModelOptions::default(),
        }
    }
}

impl AppConfig {
    pub fn active_url(&self) -> &str {
        match self.backend {
            BackendKind::Ollama => &self.ollama_url,
            BackendKind::OpenAiCompat => &self.openai_url,
        }
    }

    pub fn active_url_mut(&mut self) -> &mut String {
        match self.backend {
            BackendKind::Ollama => &mut self.ollama_url,
            BackendKind::OpenAiCompat => &mut self.openai_url,
        }
    }

    pub fn linked_target(&self, url: &str) -> Option<&str> {
        let norm = secrets::normalize_url(url);
        self.key_links.get(&norm).map(|s| s.as_str())
    }

    pub fn effective_key_url(&self, url: &str) -> String {
        let norm = secrets::normalize_url(url);
        self.key_links.get(&norm).cloned().unwrap_or(norm)
    }

    pub fn has_saved_key(&self, url: &str) -> bool {
        let norm = secrets::normalize_url(url);
        self.saved_key_urls.iter().any(|u| u == &norm)
    }

    pub fn record_saved_key(&mut self, url: &str) {
        let norm = secrets::normalize_url(url);
        if !norm.is_empty() && !self.saved_key_urls.iter().any(|u| u == &norm) {
            self.saved_key_urls.push(norm);
            self.saved_key_urls.sort();
        }
    }

    pub fn remove_saved_key(&mut self, url: &str) {
        let norm = secrets::normalize_url(url);
        self.saved_key_urls.retain(|u| u != &norm);
        self.key_links.retain(|_, target| target != &norm);
    }

    fn config_path() -> Option<PathBuf> {
        dirs::config_dir().map(|d| d.join("promptbuilder").join("config.json"))
    }

    pub fn load() -> Self {
        let Some(path) = Self::config_path() else {
            return Self::default();
        };
        let mut cfg: Self = fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();

        if cfg.rule_presets.is_empty() {
            cfg.rule_presets = default_rule_presets();
        }

        let mut dirty = false;

        // Migrate any legacy plaintext api_key into OS Keychain and wipe it from config.json
        if !cfg.api_key.trim().is_empty() {
            let target_url = cfg.active_url().to_string();
            if secrets::set_key(&target_url, &cfg.api_key).is_ok() {
                cfg.record_saved_key(&target_url);
                cfg.api_key.clear();
                dirty = true;
            }
        }

        if cfg.rules_version < CURRENT_RULES_VERSION {
            cfg.standing_rules = CODING_XML_RULES.to_string();
            cfg.active_preset = default_active_preset();
            if let Some(p) = cfg
                .rule_presets
                .iter_mut()
                .find(|p| p.name == "Coding (XML)")
            {
                p.content = CODING_XML_RULES.to_string();
            } else {
                cfg.rule_presets.insert(
                    0,
                    RulePreset {
                        name: "Coding (XML)".to_string(),
                        content: CODING_XML_RULES.to_string(),
                    },
                );
            }
            cfg.rules_version = CURRENT_RULES_VERSION;
            dirty = true;
        }

        cfg.zoom_factor = cfg.zoom_factor.clamp(0.75, 2.0);
        if dirty {
            cfg.save();
        }
        cfg
    }

    pub fn save(&self) {
        let Some(path) = Self::config_path() else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(path, json);
        }
    }
}
