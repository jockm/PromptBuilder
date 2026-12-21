#![cfg_attr(not(feature = "gui"), allow(dead_code))]
use crate::config::{BackendKind, ModelOptions};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Duration;

fn apply_auth(req: reqwest::RequestBuilder, api_key: &str) -> reqwest::RequestBuilder {
    let key = api_key.trim();
    if key.is_empty() {
        req
    } else {
        req.bearer_auth(key)
    }
}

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
        } else if let Some(toks) = self.eval_count {
            parts.push(format!("{toks}t"));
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
    #[serde(skip)]
    pub custom_badge: Option<String>,
}

impl RunningModel {
    pub fn format_badge(&self) -> String {
        if let Some(badge) = &self.custom_badge {
            return badge.clone();
        }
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

// --- Ollama wire types ---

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
struct OllamaChatRequest<'a> {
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

// --- OpenAI-compatible / llamafile wire types ---

#[derive(Deserialize)]
struct OpenAiModelsResponse {
    #[serde(default)]
    data: Vec<OpenAiModelInfo>,
}

#[derive(Deserialize)]
struct OpenAiModelInfo {
    id: String,
}

#[derive(Deserialize)]
struct LlamaPropsResponse {
    #[serde(default)]
    default_generation_settings: Option<LlamaGenSettings>,
    #[serde(default)]
    model_alias: Option<String>,
    #[serde(default)]
    model_path: Option<String>,
}

#[derive(Deserialize)]
struct LlamaGenSettings {
    #[serde(default)]
    n_ctx: Option<u64>,
}

#[derive(Deserialize)]
struct LlamaHealthResponse {
    #[serde(default)]
    status: String,
}

#[derive(Serialize)]
struct OpenAiStreamOptions {
    include_usage: bool,
}

#[derive(Serialize)]
struct OpenAiChatRequest<'a> {
    model: &'a str,
    messages: Vec<WireMessage<'a>>,
    stream: bool,
    stream_options: OpenAiStreamOptions,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    repeat_penalty: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<i32>,
}

#[derive(Deserialize)]
struct OpenAiStreamChunk {
    #[serde(default)]
    choices: Vec<OpenAiChoice>,
    #[serde(default)]
    timings: Option<LlamaTimings>,
    #[serde(default)]
    usage: Option<OpenAiUsage>,
    #[serde(default)]
    error: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct OpenAiChoice {
    #[serde(default)]
    delta: Option<OpenAiDelta>,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct OpenAiDelta {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    reasoning_content: Option<String>,
}

#[derive(Deserialize)]
struct LlamaTimings {
    #[serde(default)]
    prompt_n: Option<u64>,
    #[serde(default)]
    cache_n: Option<u64>,
    #[serde(default)]
    predicted_n: Option<u64>,
    #[serde(default)]
    predicted_ms: Option<f64>,
}

#[derive(Deserialize)]
struct OpenAiUsage {
    #[serde(default)]
    prompt_tokens: Option<u64>,
    #[serde(default)]
    completion_tokens: Option<u64>,
}

// --- Public API ---

pub async fn fetch_models(
    backend: BackendKind,
    base_url: &str,
    api_key: &str,
) -> Result<Vec<String>, String> {
    let base = base_url.trim_end_matches('/');
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| e.to_string())?;

    match backend {
        BackendKind::Ollama => {
            let url = format!("{base}/api/tags");
            let resp = apply_auth(client.get(&url), api_key)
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
        BackendKind::OpenAiCompat => {
            let url = format!("{base}/v1/models");
            let resp = apply_auth(client.get(&url), api_key)
                .send()
                .await
                .map_err(|e| format!("Connection failed: {e}"))?;

            if !resp.status().is_success() {
                return Err(format!("HTTP {}", resp.status()));
            }

            let parsed: OpenAiModelsResponse = resp
                .json()
                .await
                .map_err(|e| format!("Invalid JSON: {e}"))?;
            let mut names: Vec<String> = parsed.data.into_iter().map(|m| m.id).collect();
            names.sort();
            if names.is_empty() {
                names.push("local-model".to_string());
            }
            Ok(names)
        }
    }
}

pub async fn fetch_ps(
    backend: BackendKind,
    base_url: &str,
    api_key: &str,
) -> Result<Vec<RunningModel>, String> {
    let base = base_url.trim_end_matches('/');
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| e.to_string())?;

    match backend {
        BackendKind::Ollama => {
            let url = format!("{base}/api/ps");
            let resp = apply_auth(client.get(&url), api_key)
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
        BackendKind::OpenAiCompat => {
            // Try llama.cpp / llamafile /props first for model name and n_ctx
            if let Ok(resp) = apply_auth(client.get(format!("{base}/props")), api_key)
                .send()
                .await
            {
                if resp.status().is_success() {
                    if let Ok(props) = resp.json::<LlamaPropsResponse>().await {
                        let name = props
                            .model_alias
                            .filter(|s| !s.trim().is_empty())
                            .or_else(|| {
                                props.model_path.as_deref().and_then(|p| {
                                    Path::new(p)
                                        .file_name()
                                        .map(|f| f.to_string_lossy().to_string())
                                })
                            })
                            .unwrap_or_else(|| "llamafile".to_string());
                        let ctx = props
                            .default_generation_settings
                            .and_then(|g| g.n_ctx);
                        let badge = match ctx {
                            Some(c) if c > 0 => format!("{name} (ready, ctx {c})"),
                            _ => format!("{name} (ready)"),
                        };
                        return Ok(vec![RunningModel {
                            name,
                            size: 0,
                            size_vram: 0,
                            context_length: ctx,
                            custom_badge: Some(badge),
                        }]);
                    }
                }
            }

            // Fallback to /health
            if let Ok(resp) = apply_auth(client.get(format!("{base}/health")), api_key)
                .send()
                .await
            {
                if resp.status().is_success() {
                    let status = resp
                        .json::<LlamaHealthResponse>()
                        .await
                        .map(|h| h.status)
                        .unwrap_or_else(|_| "ok".to_string());
                    let badge = format!("server ({status})");
                    return Ok(vec![RunningModel {
                        name: "server".to_string(),
                        size: 0,
                        size_vram: 0,
                        context_length: None,
                        custom_badge: Some(badge),
                    }]);
                }
            }

            Err("Server not reachable".to_string())
        }
    }
}

pub async fn unload_model(base_url: &str, api_key: &str, model: &str) -> Result<(), String> {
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

    let resp = apply_auth(client.post(&url), api_key)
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
    backend: BackendKind,
    base_url: &str,
    api_key: &str,
    model: &str,
    keep_alive: &str,
    opts: &ModelOptions,
    messages: &[ChatMessage],
    on_token: F,
) -> Result<Option<MessageMetrics>, String>
where
    F: FnMut(String),
{
    match backend {
        BackendKind::Ollama => {
            stream_chat_ollama(base_url, api_key, model, keep_alive, opts, messages, on_token).await
        }
        BackendKind::OpenAiCompat => {
            stream_chat_openai(base_url, api_key, model, opts, messages, on_token).await
        }
    }
}

async fn stream_chat_ollama<F>(
    base_url: &str,
    api_key: &str,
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

    let body = OllamaChatRequest {
        model,
        messages: wire_msgs,
        stream: true,
        keep_alive,
        think: opts.think.to_json_value(),
        options: WireOptions::from_model_options(opts),
    };

    let resp = apply_auth(client.post(&url), api_key)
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

async fn stream_chat_openai<F>(
    base_url: &str,
    api_key: &str,
    model: &str,
    opts: &ModelOptions,
    messages: &[ChatMessage],
    mut on_token: F,
) -> Result<Option<MessageMetrics>, String>
where
    F: FnMut(String),
{
    let url = format!("{}/v1/chat/completions", base_url.trim_end_matches('/'));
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

    let body = OpenAiChatRequest {
        model,
        messages: wire_msgs,
        stream: true,
        stream_options: OpenAiStreamOptions {
            include_usage: true,
        },
        temperature: opts.use_temperature.then_some(opts.temperature),
        repeat_penalty: opts.use_repeat_penalty.then_some(opts.repeat_penalty),
        max_tokens: opts.num_predict,
    };

    let resp = apply_auth(client.post(&url), api_key)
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
    let mut last_finish_reason: Option<String> = None;
    let mut metrics = MessageMetrics::default();
    let mut has_metrics = false;

    let mut handle_line = |line: &str| -> Result<bool, String> {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with(':') {
            return Ok(false);
        }

        let payload = if let Some(rest) = trimmed.strip_prefix("data:") {
            rest.trim()
        } else if trimmed.starts_with('{') {
            trimmed
        } else {
            return Ok(false);
        };

        if payload == "[DONE]" {
            if in_thinking {
                on_token("\n</think>\n".to_string());
                in_thinking = false;
            }
            return Ok(true);
        }

        let chunk: OpenAiStreamChunk = serde_json::from_str(payload)
            .map_err(|e| format!("Invalid SSE chunk ({e}): {payload}"))?;

        if let Some(err) = chunk.error {
            return Err(format!("Server error: {err}"));
        }

        for choice in chunk.choices {
            if choice.finish_reason.is_some() {
                last_finish_reason = choice.finish_reason;
            }
            if let Some(delta) = choice.delta {
                if let Some(reasoning) = delta.reasoning_content {
                    if !reasoning.is_empty() {
                        if !in_thinking {
                            on_token("<think>\n".to_string());
                            in_thinking = true;
                        }
                        on_token(reasoning);
                        received_any = true;
                    }
                }
                if let Some(content) = delta.content {
                    if !content.is_empty() {
                        if in_thinking {
                            on_token("\n</think>\n\n".to_string());
                            in_thinking = false;
                        }
                        on_token(content);
                        received_any = true;
                    }
                }
            }
        }

        if let Some(usage) = chunk.usage {
            if usage.completion_tokens.is_some() {
                metrics.eval_count = usage.completion_tokens;
                has_metrics = true;
            }
            if usage.prompt_tokens.is_some() {
                metrics.prompt_eval_count = usage.prompt_tokens;
                has_metrics = true;
            }
        }

        if let Some(timings) = chunk.timings {
            if let Some(pred_n) = timings.predicted_n {
                metrics.eval_count = Some(pred_n);
                has_metrics = true;
            }
            if let Some(pred_ms) = timings.predicted_ms {
                if pred_ms > 0.0 {
                    metrics.eval_duration_ns = Some((pred_ms * 1_000_000.0) as u64);
                    has_metrics = true;
                }
            }
            let prompt_n = timings.prompt_n.unwrap_or(0);
            let cache_n = timings.cache_n.unwrap_or(0);
            if prompt_n > 0 || cache_n > 0 {
                metrics.prompt_eval_count = Some(prompt_n + cache_n);
                metrics.prompt_eval_cached_count = Some(cache_n);
                has_metrics = true;
            }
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

    if in_thinking {
        on_token("\n</think>\n".to_string());
    }

    if !received_any {
        let reason = last_finish_reason.unwrap_or_else(|| "none".to_string());
        return Err(format!("Empty response from model (finish_reason: {reason})"));
    }

    Ok(has_metrics.then_some(metrics))
}
