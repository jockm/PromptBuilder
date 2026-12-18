use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

pub const CURRENT_RULES_VERSION: u32 = 3;

pub const DEFAULT_STANDING_RULES: &str = "\
<rules>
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
6. Be terse. Output only requested code or direct answers. Never repeat unchanged code.
</rules>";

fn default_keep_alive() -> String {
    "5m".to_string()
}

fn default_dark_mode() -> bool {
    true
}

fn default_zoom_factor() -> f32 {
    1.0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub ollama_url: String,
    pub selected_model: String,
    pub standing_rules: String,
    pub last_project_dir: Option<PathBuf>,
    #[serde(default = "default_keep_alive")]
    pub keep_alive: String,
    #[serde(default)]
    pub rules_version: u32,
    #[serde(default = "default_dark_mode")]
    pub dark_mode: bool,
    #[serde(default = "default_zoom_factor")]
    pub zoom_factor: f32,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            ollama_url: "http://localhost:11434".to_string(),
            selected_model: String::new(),
            standing_rules: DEFAULT_STANDING_RULES.to_string(),
            last_project_dir: None,
            keep_alive: default_keep_alive(),
            rules_version: CURRENT_RULES_VERSION,
            dark_mode: default_dark_mode(),
            zoom_factor: default_zoom_factor(),
        }
    }
}

impl AppConfig {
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

        if cfg.rules_version < CURRENT_RULES_VERSION {
            cfg.standing_rules = DEFAULT_STANDING_RULES.to_string();
            cfg.rules_version = CURRENT_RULES_VERSION;
            cfg.save();
        }
        cfg.zoom_factor = cfg.zoom_factor.clamp(0.75, 2.0);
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
