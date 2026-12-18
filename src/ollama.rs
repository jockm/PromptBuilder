use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

#[derive(Deserialize)]
struct TagsResponse {
    models: Vec<ModelInfo>,
}

#[derive(Deserialize)]
struct ModelInfo {
    name: String,
}

#[derive(Serialize)]
struct ChatRequest<'a> {
    model: &'a str,
    messages: &'a [ChatMessage],
    stream: bool,
    keep_alive: &'a str,
}

#[derive(Deserialize)]
struct StreamMessage {
    #[serde(default)]
    content: String,
    #[serde(default)]
    thinking: String,
}

#[derive(Deserialize)]
struct ChatStreamChunk {
    message: Option<StreamMessage>,
    done: Option<bool>,
    done_reason: Option<String>,
    error: Option<String>,
}

pub fn fetch_models(base_url: &str) -> Result<Vec<String>, String> {
    let url = format!("{}/api/tags", base_url.trim_end_matches('/'));
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| e.to_string())?;

    let resp = client
        .get(&url)
        .send()
        .map_err(|e| format!("Connection failed: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status()));
    }

    let parsed: TagsResponse = resp.json().map_err(|e| format!("Invalid JSON: {e}"))?;
    let mut names: Vec<String> = parsed.models.into_iter().map(|m| m.name).collect();
    names.sort();
    Ok(names)
}

pub fn stream_chat<F>(
    base_url: &str,
    model: &str,
    keep_alive: &str,
    messages: &[ChatMessage],
    cancel: &AtomicBool,
    mut on_token: F,
) -> Result<(), String>
where
    F: FnMut(String),
{
    if cancel.load(Ordering::Relaxed) {
        return Ok(());
    }

    let url = format!("{}/api/chat", base_url.trim_end_matches('/'));
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(None)
        .build()
        .map_err(|e| e.to_string())?;

    let body = ChatRequest {
        model,
        messages,
        stream: true,
        keep_alive,
    };

    let resp = client
        .post(&url)
        .json(&body)
        .send()
        .map_err(|e| format!("Request failed: {e}"))?;

    if cancel.load(Ordering::Relaxed) {
        return Ok(());
    }

    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().unwrap_or_default();
        return Err(format!("HTTP {status}: {text}"));
    }

    let reader = BufReader::new(resp);
    let mut in_thinking = false;
    let mut received_any = false;
    let mut last_done_reason: Option<String> = None;

    for line in reader.lines() {
        if cancel.load(Ordering::Relaxed) {
            return Ok(());
        }

        let line = line.map_err(|e| format!("Stream read error: {e}"))?;
        if line.trim().is_empty() {
            continue;
        }
        let chunk: ChatStreamChunk = serde_json::from_str(&line)
            .map_err(|e| format!("Invalid stream chunk ({e}): {line}"))?;

        if let Some(err) = chunk.error {
            return Err(format!("Ollama error: {err}"));
        }
        if chunk.done_reason.is_some() {
            last_done_reason = chunk.done_reason;
        }

        if let Some(msg) = chunk.message {
            if !msg.thinking.is_empty() {
                if !in_thinking {
                    on_token("<think>\n".to_string());
                    in_thinking = true;
                }
                on_token(msg.thinking);
                received_any = true;
            }
            if !msg.content.is_empty() {
                if in_thinking {
                    on_token("\n</think>\n\n".to_string());
                    in_thinking = false;
                }
                on_token(msg.content);
                received_any = true;
            }
        }

        if chunk.done.unwrap_or(false) {
            if in_thinking {
                on_token("\n</think>\n".to_string());
            }
            break;
        }
    }

    if cancel.load(Ordering::Relaxed) {
        return Ok(());
    }

    if !received_any {
        let reason = last_done_reason.unwrap_or_else(|| "none".to_string());
        return Err(format!("Empty response from model (done_reason: {reason})"));
    }

    Ok(())
}
