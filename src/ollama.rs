use crate::config::ModelOptions;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MessageMetrics {
    pub eval_count: Option<u64>,
    pub eval_duration_ns: Option<u64>,
    pub prompt_eval_count: Option<u64>,
    pub prompt_eval_cached_count: Option<u64>,
    pub load_duration_ns: Option<u64>,
}

impl MessageMetrics {
    pub fn format_summary(&self) -> String {
        let mut parts = Vec::new();

        if let (Some(toks), Some(dur)) = (self.eval_count, self.eval_duration_ns) {
            if dur > 0 {
                let tps = toks as f64 / (dur as f64 / 1e9);
                parts.push(format!("{tps:.1} tok/s ({toks}t)"));
            }
        }

        if let Some(pe) = self.prompt_eval_count {
            if let Some(cached) = self.prompt_eval_cached_count {
                let total = if cached <= pe { pe } else { pe + cached };
                if total > 0 {
                    let pct = (cached as f64 / total as f64 * 100.0).round() as u64;
                    parts.push(format!("prompt {total}t (KV {pct}%)"));
                } else {
                    parts.push(format!("prompt {pe}t"));
                }
            } else {
                parts.push(format!("prompt {pe}t"));
            }
        }

        if let Some(load) = self.load_duration_ns {
            if load >= 100_000_000 {
                let secs = load as f64 / 1e9;
                parts.push(format!("load {secs:.1}s"));
            }
        }

        parts.join(" • ")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metrics: Option<MessageMetrics>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RunningModel {
    pub name: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub size_vram: u64,
    #[serde(default)]
    pub context_length: Option<u64>,
}

impl RunningModel {
    pub fn format_badge(&self) -> String {
        let gb = self.size as f64 / 1_073_741_824.0;
        let gpu_pct = if self.size > 0 {
            ((self.size_vram as f64 / self.size as f64) * 100.0).round() as u64
        } else {
            0
        };
        let mut details = vec![format!("{gpu_pct}% GPU"), format!("{gb:.1} GB")];
        if let Some(ctx) = self.context_length {
            if ctx > 0 {
                details.push(format!("ctx {ctx}"));
            }
        }
        format!("{} ({})", self.name, details.join(", "))
    }
}

#[derive(Deserialize)]
struct TagsResponse {
    models: Vec<ModelInfo>,
}

#[derive(Deserialize)]
struct ModelInfo {
    name: String,
}

#[derive(Deserialize)]
struct PsResponse {
    #[serde(default)]
    models: Vec<RunningModel>,
}

#[derive(Serialize)]
struct WireMessage<'a> {
    role: &'a str,
    content: &'a str,
}

#[derive(Serialize)]
struct WireOptions {
    #[serde(skip_serializing_if = "Option::is_none")]
    num_ctx: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    repeat_penalty: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    num_predict: Option<i32>,
}

impl WireOptions {
    fn from_model_options(opts: &ModelOptions) -> Option<Self> {
        let w = Self {
            num_ctx: opts.num_ctx,
            temperature: opts.use_temperature.then_some(opts.temperature),
            repeat_penalty: opts.use_repeat_penalty.then_some(opts.repeat_penalty),
            num_predict: opts.num_predict,
        };
        if w.num_ctx.is_none()
            && w.temperature.is_none()
            && w.repeat_penalty.is_none()
            && w.num_predict.is_none()
        {
            None
        } else {
            Some(w)
        }
    }
}

#[derive(Serialize)]
struct ChatRequest<'a> {
    model: &'a str,
    messages: Vec<WireMessage<'a>>,
    stream: bool,
    keep_alive: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    think: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    options: Option<WireOptions>,
}

#[derive(Serialize)]
struct UnloadRequest<'a> {
    model: &'a str,
    messages: Vec<WireMessage<'a>>,
    stream: bool,
    keep_alive: u32,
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
    eval_count: Option<u64>,
    eval_duration: Option<u64>,
    prompt_eval_count: Option<u64>,
    prompt_eval_cached_count: Option<u64>,
    load_duration: Option<u64>,
}

pub async fn fetch_models(base_url: &str) -> Result<Vec<String>, String> {
    let url = format!("{}/api/tags", base_url.trim_end_matches('/'));
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| e.to_string())?;

    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("Connection failed: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status()));
    }

    let parsed: TagsResponse = resp
        .json()
        .await
        .map_err(|e| format!("Invalid JSON: {e}"))?;
    let mut names: Vec<String> = parsed.models.into_iter().map(|m| m.name).collect();
    names.sort();
    Ok(names)
}

pub async fn fetch_ps(base_url: &str) -> Result<Vec<RunningModel>, String> {
    let url = format!("{}/api/ps", base_url.trim_end_matches('/'));
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| e.to_string())?;

    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("ps failed: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status()));
    }

    let parsed: PsResponse = resp
        .json()
        .await
        .map_err(|e| format!("Invalid ps JSON: {e}"))?;
    Ok(parsed.models)
}

pub async fn unload_model(base_url: &str, model: &str) -> Result<(), String> {
    let url = format!("{}/api/chat", base_url.trim_end_matches('/'));
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| e.to_string())?;

    let body = UnloadRequest {
        model,
        messages: Vec::new(),
        stream: false,
        keep_alive: 0,
    };

    let resp = client
        .post(&url)
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("Unload failed: {e}"))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        return Err(format!("HTTP {status}: {text}"));
    }

    Ok(())
}

pub async fn stream_chat<F>(
    base_url: &str,
    model: &str,
    keep_alive: &str,
    opts: &ModelOptions,
    messages: &[ChatMessage],
    mut on_token: F,
) -> Result<Option<MessageMetrics>, String>
where
    F: FnMut(String),
{
    let url = format!("{}/api/chat", base_url.trim_end_matches('/'));
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| e.to_string())?;

    let wire_msgs = messages
        .iter()
        .map(|m| WireMessage {
            role: &m.role,
            content: &m.content,
        })
        .collect();

    let body = ChatRequest {
        model,
        messages: wire_msgs,
        stream: true,
        keep_alive,
        think: opts.think.to_json_value(),
        options: WireOptions::from_model_options(opts),
    };

    let resp = client
        .post(&url)
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("Request failed: {e}"))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        return Err(format!("HTTP {status}: {text}"));
    }

    let mut stream = resp.bytes_stream();
    let mut buf: Vec<u8> = Vec::new();
    let mut in_thinking = false;
    let mut received_any = false;
    let mut last_done_reason: Option<String> = None;
    let mut final_metrics: Option<MessageMetrics> = None;

    let mut handle_line = |line: &str| -> Result<bool, String> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return Ok(false);
        }
        let chunk: ChatStreamChunk = serde_json::from_str(trimmed)
            .map_err(|e| format!("Invalid stream chunk ({e}): {trimmed}"))?;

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
                in_thinking = false;
            }
            final_metrics = Some(MessageMetrics {
                eval_count: chunk.eval_count,
                eval_duration_ns: chunk.eval_duration,
                prompt_eval_count: chunk.prompt_eval_count,
                prompt_eval_cached_count: chunk.prompt_eval_cached_count,
                load_duration_ns: chunk.load_duration,
            });
            return Ok(true);
        }

        Ok(false)
    };

    'outer: while let Some(item) = stream.next().await {
        let bytes = item.map_err(|e| format!("Stream read error: {e}"))?;
        buf.extend_from_slice(&bytes);

        while let Some(nl_pos) = buf.iter().position(|&b| b == b'\n') {
            let line_bytes: Vec<u8> = buf.drain(..=nl_pos).collect();
            let line = String::from_utf8_lossy(&line_bytes);
            if handle_line(&line)? {
                break 'outer;
            }
        }
    }

    if !buf.is_empty() {
        let line = String::from_utf8_lossy(&buf);
        let _ = handle_line(&line)?;
    }

    if !received_any {
        let reason = last_done_reason.unwrap_or_else(|| "none".to_string());
        return Err(format!("Empty response from model (done_reason: {reason})"));
    }

    Ok(final_metrics)
}
