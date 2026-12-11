//! The other AI providers Aureola may use (Claude, OpenAI, DeepSeek), behind Gemini's own types: the
//! brain builds a Gemini request as always, and here it is turned into the provider's request
//! (Anthropic's Messages API, or the chat-completions API that OpenAI and DeepSeek share), and the
//! answer back into a Gemini answer. Raw HTTP: there is no official Rust SDK for any of them.
//!
//! - Claude's thinking blocks come back as parts of their own (`claudeBlock`) and go back unchanged
//!   on the next request, as the API asks; Gemini never sees them (see [`strip_foreign`]).
//! - Tool calls get ids when they have none, and each tool result finds its call's id.
//! - The [`meter`] keeps what each answer said about what is left (rate-limit headers, DeepSeek's
//!   balance) and why a model is out, for the keys panel.
//! - Answers come whole (not streamed): simpler, and fine for an agent loop.

use std::collections::{HashMap, VecDeque};
use std::time::Duration;

use aureola_core::keys::Provider;
use reqwest::header::HeaderMap;
use serde_json::{Map, Value, json};

use crate::client::GeminiError;
use crate::types::{
    Candidate, Content, FunctionCall, GenerateContentRequest, GenerateContentResponse, Part, UsageMetadata,
};

pub const ANTHROPIC_URL: &str = "https://api.anthropic.com";
pub const OPENAI_URL: &str = "https://api.openai.com";
pub const DEEPSEEK_URL: &str = "https://api.deepseek.com";
/// The model a new key starts with.
pub const CLAUDE_MODEL: &str = "claude-opus-5-5";
pub const DEEPSEEK_MODEL: &str = "deepseek-chat";
/// A Claude content block kept as it came (thinking), in a part of its own.
pub const CLAUDE_BLOCK: &str = "claudeBlock";
const MAX_TOKENS: u32 = 16_000;
/// The longest one whole answer may take.
const ANSWER_WITHIN: Duration = Duration::from_secs(10 * 60);

/// Where a provider's API is (`AUREOLA_<PROVIDER>_URL` replaces it, for tests).
pub fn base_url(provider: Provider) -> String {
    let (var, url) = match provider {
        Provider::Anthropic => ("AUREOLA_ANTHROPIC_URL", ANTHROPIC_URL),
        Provider::Openai => ("AUREOLA_OPENAI_URL", OPENAI_URL),
        Provider::Deepseek => ("AUREOLA_DEEPSEEK_URL", DEEPSEEK_URL),
    };
    std::env::var(var)
        .ok()
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| url.to_string())
        .trim_end_matches('/')
        .to_string()
}

// ---------- what is left ----------

pub mod meter {
    //! What Aureola last learned about how much each model (or key) has left. In memory: it is
    //! learned again from the next answer.

    use std::collections::HashMap;
    use std::sync::{LazyLock, Mutex};
    use std::time::SystemTime;

    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct Gauge {
        /// Requests left this minute, of how many.
        pub requests: Option<(u64, u64)>,
        /// Tokens left this minute, of how many.
        pub tokens: Option<(u64, u64)>,
        /// The account's balance and its currency (DeepSeek).
        pub balance: Option<(f64, String)>,
        /// Out for now: why, and until when.
        pub out: Option<(String, SystemTime)>,
    }

    static GAUGES: LazyLock<Mutex<HashMap<String, Gauge>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

    fn with<T>(model: &str, f: impl FnOnce(&mut Gauge) -> T) -> T {
        let mut gauges = GAUGES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        f(gauges.entry(model.to_string()).or_default())
    }

    pub fn get(model: &str) -> Gauge {
        let gauges = GAUGES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut gauge = gauges.get(model).cloned().unwrap_or_default();
        if gauge.out.as_ref().is_some_and(|(_, until)| *until <= SystemTime::now()) {
            gauge.out = None;
        }
        gauge
    }

    pub fn set_out(model: &str, why: &str, until: SystemTime) {
        with(model, |g| g.out = Some((why.to_string(), until)));
    }

    pub fn clear_out(model: &str) {
        with(model, |g| g.out = None);
    }

    pub(crate) fn limits(model: &str, requests: Option<(u64, u64)>, tokens: Option<(u64, u64)>) {
        with(model, |g| {
            if requests.is_some() {
                g.requests = requests;
            }
            if tokens.is_some() {
                g.tokens = tokens;
            }
        });
    }

    pub fn balance(model: &str, amount: f64, currency: &str) {
        with(model, |g| g.balance = Some((amount, currency.to_string())));
    }
}

/// Reads the rate-limit headers (Anthropic's `anthropic-ratelimit-*`, OpenAI's `x-ratelimit-*`).
fn note_limits(model: &str, headers: &HeaderMap) {
    let num = |name: &str| headers.get(name).and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse::<u64>().ok());
    let pair = |remaining: &str, limit: &str| Some((num(remaining)?, num(limit)?));
    let requests = pair("anthropic-ratelimit-requests-remaining", "anthropic-ratelimit-requests-limit")
        .or_else(|| pair("x-ratelimit-remaining-requests", "x-ratelimit-limit-requests"));
    let tokens = pair("anthropic-ratelimit-tokens-remaining", "anthropic-ratelimit-tokens-limit")
        .or_else(|| pair("x-ratelimit-remaining-tokens", "x-ratelimit-limit-tokens"));
    meter::limits(model, requests, tokens);
}

// ---------- telling a key's provider ----------

/// Which provider a pasted key belongs to, and the model to start with: by its shape, then by
/// asking each provider whether it knows the key. Gemini keys (`AIza…`) are not handled here.
pub async fn detect(http: &reqwest::Client, key: &str) -> Result<(Provider, String), String> {
    let key = key.trim();
    if key.starts_with("sk-ant-admin") {
        return Err("Essa é uma chave de administrador da Anthropic. Crie uma chave comum de API no Console.".into());
    }
    if key.starts_with("sk-ant-") {
        let response = http
            .get(format!("{}/v1/models", base_url(Provider::Anthropic)))
            .header("x-api-key", key)
            .header("anthropic-version", "2023-06-01")
            .send()
            .await
            .map_err(|e| format!("não consegui falar com a Anthropic: {}", e.without_url()))?;
        return match response.status().as_u16() {
            200 => Ok((Provider::Anthropic, CLAUDE_MODEL.into())),
            401 | 403 => Err("A Anthropic recusou essa chave (ela foi apagada ou digitada errado?).".into()),
            other => Err(format!("A Anthropic respondeu {other}; tente de novo daqui a pouco.")),
        };
    }
    if !key.starts_with("sk-") {
        return Err("Não reconheci essa chave. A Auréola aceita chaves do Gemini, Claude, OpenAI e DeepSeek.".into());
    }
    // DeepSeek and OpenAI keys look alike: ask DeepSeek first (it answers with the balance).
    if !key.starts_with("sk-proj-") && !key.starts_with("sk-svcacct-") {
        let deepseek = http.get(format!("{}/user/balance", base_url(Provider::Deepseek))).bearer_auth(key).send().await;
        if deepseek.is_ok_and(|r| r.status().is_success()) {
            return Ok((Provider::Deepseek, DEEPSEEK_MODEL.into()));
        }
    }
    let response = http
        .get(format!("{}/v1/models", base_url(Provider::Openai)))
        .bearer_auth(key)
        .send()
        .await
        .map_err(|e| format!("não consegui falar com a OpenAI: {}", e.without_url()))?;
    if !response.status().is_success() {
        return Err("Nem a OpenAI nem a DeepSeek aceitaram essa chave.".into());
    }
    let list: Value = serde_json::from_str(&response.text().await.unwrap_or_default()).unwrap_or_default();
    let ids: Vec<&str> =
        list["data"].as_array().map(|d| d.iter().filter_map(|m| m["id"].as_str()).collect()).unwrap_or_default();
    Ok((Provider::Openai, pick_openai_model(&ids)))
}

/// The newest general chat model in OpenAI's list (not mini, audio, image…); editable later.
fn pick_openai_model(ids: &[&str]) -> String {
    const NOT: [&str; 10] =
        ["mini", "nano", "audio", "realtime", "search", "image", "tts", "transcribe", "instruct", "codex"];
    let mut chat: Vec<&str> =
        ids.iter().copied().filter(|id| id.starts_with("gpt-") && !NOT.iter().any(|n| id.contains(n))).collect();
    // Plain names before dated snapshots, then the highest version.
    chat.sort_by(|a, b| {
        let dated = |s: &str| s.matches('-').count() > 2;
        dated(a).cmp(&dated(b)).then_with(|| b.cmp(a))
    });
    chat.first().map_or_else(|| "gpt-4o".to_string(), |id| id.to_string())
}

/// DeepSeek's balance for a key, in its currency.
pub async fn deepseek_balance(http: &reqwest::Client, key: &str) -> Option<(f64, String)> {
    let response =
        http.get(format!("{}/user/balance", base_url(Provider::Deepseek))).bearer_auth(key).send().await.ok()?;
    let body: Value = serde_json::from_str(&response.text().await.ok()?).ok()?;
    let infos = body["balance_infos"].as_array()?;
    let info = infos.iter().find(|i| i["currency"] == "USD").or_else(|| infos.first())?;
    let amount =
        info["total_balance"].as_str().and_then(|s| s.parse().ok()).or_else(|| info["total_balance"].as_f64())?;
    Some((amount, info["currency"].as_str().unwrap_or("USD").to_string()))
}

// ---------- one answer ----------

/// One whole answer from `provider` (`model_id` names the key for the meter; `model` is the
/// provider's own model name).
pub async fn generate(
    http: &reqwest::Client,
    provider: Provider,
    key: &str,
    model_id: &str,
    model: &str,
    request: &GenerateContentRequest,
) -> Result<GenerateContentResponse, GeminiError> {
    let base = base_url(provider);
    let call = match provider {
        Provider::Anthropic => {
            let mut beta = vec!["server-side-fallback-2026-07-01"];
            if std::env::var("AUREOLA_ANTHROPIC_NO_FALLBACK").is_ok() {
                beta.clear();
            }
            let mut builder = http
                .post(format!("{base}/v1/messages"))
                .header("x-api-key", key)
                .header("anthropic-version", "2023-06-01")
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(anthropic_body(model, request, !beta.is_empty()).to_string());
            if !beta.is_empty() {
                builder = builder.header("anthropic-beta", beta.join(","));
            }
            builder
        }
        Provider::Openai => http
            .post(format!("{base}/v1/chat/completions"))
            .bearer_auth(key)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(chat_body(model, request).to_string()),
        Provider::Deepseek => http
            .post(format!("{base}/chat/completions"))
            .bearer_auth(key)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(chat_body(model, request).to_string()),
    };
    let response = tokio::time::timeout(ANSWER_WITHIN, call.send())
        .await
        .map_err(|_| GeminiError::Idle(ANSWER_WITHIN.as_secs()))?
        .map_err(|e| GeminiError::Network(e.without_url().to_string()))?;
    note_limits(model_id, response.headers());
    let status = response.status().as_u16();
    let retry_after = response
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(Duration::from_secs);
    let text = tokio::time::timeout(ANSWER_WITHIN, response.text())
        .await
        .map_err(|_| GeminiError::Idle(ANSWER_WITHIN.as_secs()))?
        .map_err(|e| GeminiError::Network(e.without_url().to_string()))?;
    if !(200..300).contains(&status) {
        return Err(provider_error(provider, status, &text, retry_after));
    }
    let body: Value = serde_json::from_str(&text).map_err(|e| GeminiError::Decode(e.to_string()))?;
    let answer = match provider {
        Provider::Anthropic => from_anthropic(&body),
        Provider::Openai | Provider::Deepseek => from_chat(&body),
    };
    if provider == Provider::Deepseek
        && let Some((amount, currency)) = deepseek_balance(http, key).await
    {
        meter::balance(model_id, amount, &currency);
    }
    Ok(answer)
}

/// `{"error": {"type"|"code", "message", "details": {"error_code"}}}`, the same for all three.
fn provider_error(provider: Provider, status: u16, body: &str, retry_after: Option<Duration>) -> GeminiError {
    let value: Value = serde_json::from_str(body).unwrap_or_default();
    let error = &value["error"];
    let code = error["details"]["error_code"]
        .as_str()
        .or_else(|| error["code"].as_str())
        .or_else(|| error["type"].as_str())
        .unwrap_or_default()
        .to_string();
    let message = error["message"].as_str().map_or_else(|| body.chars().take(300).collect(), str::to_string);
    // Anthropic says "no credit" with a 400: named like the other providers' "no credit".
    let lower = message.to_lowercase();
    let code = if lower.contains("credit balance") || lower.contains("insufficient balance") {
        "billing_error".to_string()
    } else {
        code
    };
    GeminiError::Api { status, code, message: format!("{}: {message}", provider.name()), retry_after }
}

/// Gives every tool call an id (when it has none) and every tool result its call's id.
#[derive(Default)]
struct Ids {
    pending: HashMap<String, VecDeque<String>>,
    made: usize,
}

impl Ids {
    fn clean(id: &str) -> String {
        id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).take(64).collect()
    }

    fn call(&mut self, call: &FunctionCall) -> String {
        let id = match &call.id {
            Some(id) if !id.is_empty() => Self::clean(id),
            _ => {
                self.made += 1;
                format!("aureola_{}", self.made)
            }
        };
        self.pending.entry(call.name.clone()).or_default().push_back(id.clone());
        id
    }

    fn result(&mut self, name: &str, id: Option<&str>) -> String {
        let queue = self.pending.entry(name.to_string()).or_default();
        match id.filter(|id| !id.is_empty()).map(Self::clean) {
            Some(id) => {
                queue.retain(|p| *p != id);
                id
            }
            None => queue.pop_front().unwrap_or_else(|| {
                self.made += 1;
                format!("aureola_{}", self.made)
            }),
        }
    }
}

fn system_text(request: &GenerateContentRequest) -> String {
    request.system_instruction.as_ref().map(Content::text).unwrap_or_default()
}

fn effort(request: &GenerateContentRequest) -> &'static str {
    let level = request
        .generation_config
        .as_ref()
        .and_then(|g| g.thinking_config.as_ref())
        .and_then(|t| t.thinking_level.as_deref())
        .unwrap_or("medium");
    match level {
        "minimal" | "low" => "low",
        "high" => "high",
        _ => "medium",
    }
}

fn is_gemini_thought(part: &Part) -> bool {
    part.thought == Some(true)
}

/// A function's arguments as an object (what both APIs want).
fn object(args: &Value) -> Value {
    if args.is_object() { args.clone() } else { json!({}) }
}

// ---------- Anthropic (Messages API) ----------

fn anthropic_body(model: &str, request: &GenerateContentRequest, fallbacks: bool) -> Value {
    let mut ids = Ids::default();
    let mut messages: Vec<Value> = Vec::new();
    for content in &request.contents {
        let role = if content.role == "model" { "assistant" } else { "user" };
        let mut blocks = Vec::new();
        for part in &content.parts {
            if let Some(block) = part.other.get(CLAUDE_BLOCK) {
                if role == "assistant" {
                    blocks.push(block.clone());
                }
            } else if let Some(call) = &part.function_call {
                blocks.push(
                    json!({ "type": "tool_use", "id": ids.call(call), "name": call.name, "input": object(&call.args) }),
                );
            } else if let Some(result) = &part.function_response {
                let text = serde_json::to_string(&result.response).unwrap_or_default();
                let mut content = vec![json!({ "type": "text", "text": text })];
                content.extend(crate::pictures(result).map(|(mime, data)| {
                    json!({ "type": "image", "source": { "type": "base64", "media_type": mime, "data": data } })
                }));
                blocks.push(json!({ "type": "tool_result", "tool_use_id": ids.result(&result.name, result.id.as_deref()), "content": content }));
            } else if let Some((mime, data)) = attached(part) {
                // A file the user attached: a picture, or a PDF as a document.
                if role == "user" {
                    let kind = if mime == "application/pdf" { "document" } else { "image" };
                    blocks.push(
                        json!({ "type": kind, "source": { "type": "base64", "media_type": mime, "data": data } }),
                    );
                }
            } else if let Some(text) = part.text.as_deref().filter(|t| !t.trim().is_empty() && !is_gemini_thought(part))
            {
                blocks.push(json!({ "type": "text", "text": text }));
            }
        }
        if blocks.is_empty() {
            continue;
        }
        // Tool results first in a user turn, as the API wants.
        if role == "user" {
            blocks.sort_by_key(|b| b["type"] != "tool_result");
        }
        match messages.last_mut() {
            Some(last) if last["role"] == role => {
                if let Some(list) = last["content"].as_array_mut() {
                    list.extend(blocks);
                }
            }
            _ => messages.push(json!({ "role": role, "content": blocks })),
        }
    }
    let tools: Vec<Value> = request
        .tools
        .iter()
        .flat_map(|t| &t.function_declarations)
        .map(|f| json!({ "name": f.name, "description": f.description, "input_schema": f.parameters_json_schema }))
        .collect();
    let mut body = json!({
        "model": model,
        "max_tokens": MAX_TOKENS,
        "messages": messages,
        "output_config": { "effort": effort(request) },
    });
    let system = system_text(request);
    if !system.is_empty() {
        body["system"] = json!(system);
    }
    let none = request.tool_config.as_ref().is_some_and(|c| c.function_calling_config.mode == "NONE");
    if !tools.is_empty() {
        body["tools"] = json!(tools);
        if none {
            body["tool_choice"] = json!({ "type": "none" });
        }
    }
    if fallbacks {
        body["fallbacks"] = json!("default");
    }
    body
}

fn from_anthropic(body: &Value) -> GenerateContentResponse {
    let mut parts = Vec::new();
    for block in body["content"].as_array().into_iter().flatten() {
        match block["type"].as_str() {
            Some("text") => {
                if let Some(text) = block["text"].as_str() {
                    parts.push(Part::text(text));
                }
            }
            Some("tool_use") => parts.push(Part {
                function_call: Some(FunctionCall {
                    name: block["name"].as_str().unwrap_or_default().to_string(),
                    args: block["input"].clone(),
                    id: block["id"].as_str().map(str::to_string),
                    other: Map::new(),
                }),
                ..Part::default()
            }),
            // Thinking (and anything else): kept as it came, to go back unchanged.
            _ => {
                let mut other = Map::new();
                other.insert(CLAUDE_BLOCK.into(), block.clone());
                parts.push(Part { other, ..Part::default() });
            }
        }
    }
    let usage = &body["usage"];
    let n = |v: &Value| v.as_u64().unwrap_or(0);
    let cached = n(&usage["cache_read_input_tokens"]);
    let prompt = n(&usage["input_tokens"]) + cached + n(&usage["cache_creation_input_tokens"]);
    let output = n(&usage["output_tokens"]);
    let (finish, message) = match body["stop_reason"].as_str() {
        Some("max_tokens") => ("MAX_TOKENS", None),
        Some("refusal") => ("SAFETY", body["stop_details"]["explanation"].as_str().map(str::to_string)),
        _ => ("STOP", None),
    };
    answer(parts, finish, message, prompt, cached, output, body["model"].as_str())
}

// ---------- OpenAI and DeepSeek (chat completions) ----------

/// A file attached to a user turn (Gemini's `inlineData` part): (mime type, base64 data).
fn attached(part: &Part) -> Option<(&str, &str)> {
    let inline = part.other.get("inlineData")?;
    Some((inline["mimeType"].as_str()?, inline["data"].as_str()?))
}

/// DeepSeek's chat models read text only.
fn sees_pictures(model: &str) -> bool {
    !model.to_ascii_lowercase().contains("deepseek")
}

fn chat_body(model: &str, request: &GenerateContentRequest) -> Value {
    let mut ids = Ids::default();
    let mut messages = Vec::new();
    let system = system_text(request);
    if !system.is_empty() {
        messages.push(json!({ "role": "system", "content": system }));
    }
    for content in &request.contents {
        if content.role == "model" {
            let text: String = content
                .parts
                .iter()
                .filter(|p| !is_gemini_thought(p) && p.function_call.is_none())
                .filter_map(|p| p.text.as_deref())
                .collect::<Vec<_>>()
                .join("");
            let calls: Vec<Value> = content
                .parts
                .iter()
                .filter_map(|p| p.function_call.as_ref())
                .map(|c| {
                    json!({ "id": ids.call(c), "type": "function",
                        "function": { "name": c.name, "arguments": object(&c.args).to_string() } })
                })
                .collect();
            if text.trim().is_empty() && calls.is_empty() {
                continue;
            }
            let mut message = json!({ "role": "assistant", "content": if text.trim().is_empty() { Value::Null } else { json!(text) } });
            if !calls.is_empty() {
                message["tool_calls"] = json!(calls);
            }
            messages.push(message);
        } else {
            let mut text = Vec::new();
            // Tool messages carry text only: pictures follow them in a user message (DeepSeek's
            // models see none, so they only hear that one was taken).
            let mut pictures = Vec::new();
            // Files the user attached (pictures, PDFs).
            let mut files = Vec::new();
            for part in &content.parts {
                if let Some(result) = &part.function_response {
                    let mut content = serde_json::to_string(&result.response).unwrap_or_default();
                    for (mime, data) in crate::pictures(result) {
                        if sees_pictures(model) {
                            pictures.push(json!({ "type": "image_url", "image_url": { "url": format!("data:{mime};base64,{data}") } }));
                        } else {
                            content.push_str(" [a picture was taken, but this model cannot see pictures]");
                        }
                    }
                    messages
                        .push(json!({ "role": "tool", "tool_call_id": ids.result(&result.name, result.id.as_deref()),
                        "content": content }));
                } else if let Some((mime, data)) = attached(part) {
                    let url = format!("data:{mime};base64,{data}");
                    let name = part.other["inlineData"]["displayName"].as_str().unwrap_or("document.pdf");
                    if !sees_pictures(model) {
                        text.push("[a file was attached, but this model cannot see pictures or PDFs]");
                    } else if mime == "application/pdf" {
                        files.push(json!({ "type": "file", "file": { "filename": name, "file_data": url } }));
                    } else {
                        files.push(json!({ "type": "image_url", "image_url": { "url": url } }));
                    }
                } else if let Some(t) = part.text.as_deref().filter(|t| !t.trim().is_empty()) {
                    text.push(t);
                }
            }
            if !pictures.is_empty() || !files.is_empty() {
                let mut parts = Vec::new();
                if !pictures.is_empty() {
                    parts.push(json!({ "type": "text", "text": "The picture the tool took:" }));
                    parts.extend(pictures);
                }
                if !text.is_empty() {
                    parts.push(json!({ "type": "text", "text": text.join("\n") }));
                }
                parts.extend(files);
                messages.push(json!({ "role": "user", "content": parts }));
            } else if !text.is_empty() {
                messages.push(json!({ "role": "user", "content": text.join("\n") }));
            }
        }
    }
    let tools: Vec<Value> = request
        .tools
        .iter()
        .flat_map(|t| &t.function_declarations)
        .map(|f| json!({ "type": "function", "function": { "name": f.name, "description": f.description, "parameters": f.parameters_json_schema } }))
        .collect();
    let mut body = json!({ "model": model, "messages": messages });
    if !tools.is_empty() {
        body["tools"] = json!(tools);
        if request.tool_config.as_ref().is_some_and(|c| c.function_calling_config.mode == "NONE") {
            body["tool_choice"] = json!("none");
        }
    }
    body
}

fn from_chat(body: &Value) -> GenerateContentResponse {
    let choice = &body["choices"][0];
    let message = &choice["message"];
    let mut parts = Vec::new();
    if let Some(text) = message["content"].as_str().filter(|t| !t.is_empty()) {
        parts.push(Part::text(text));
    }
    for call in message["tool_calls"].as_array().into_iter().flatten() {
        let args = call["function"]["arguments"]
            .as_str()
            .and_then(|a| serde_json::from_str(a).ok())
            .unwrap_or_else(|| json!({}));
        parts.push(Part {
            function_call: Some(FunctionCall {
                name: call["function"]["name"].as_str().unwrap_or_default().to_string(),
                args,
                id: call["id"].as_str().map(str::to_string),
                other: Map::new(),
            }),
            ..Part::default()
        });
    }
    let usage = &body["usage"];
    let n = |v: &Value| v.as_u64().unwrap_or(0);
    let cached = n(&usage["prompt_tokens_details"]["cached_tokens"]).max(n(&usage["prompt_cache_hit_tokens"]));
    let finish = match choice["finish_reason"].as_str() {
        Some("length") => "MAX_TOKENS",
        Some("content_filter") => "SAFETY",
        _ => "STOP",
    };
    answer(
        parts,
        finish,
        None,
        n(&usage["prompt_tokens"]),
        cached,
        n(&usage["completion_tokens"]),
        body["model"].as_str(),
    )
}

fn answer(
    parts: Vec<Part>,
    finish: &str,
    message: Option<String>,
    prompt: u64,
    cached: u64,
    output: u64,
    model: Option<&str>,
) -> GenerateContentResponse {
    GenerateContentResponse {
        candidates: vec![Candidate {
            content: Some(Content::model(parts)),
            finish_reason: Some(finish.to_string()),
            finish_message: message,
        }],
        usage_metadata: Some(UsageMetadata {
            prompt_token_count: prompt,
            cached_content_token_count: cached,
            candidates_token_count: output,
            thoughts_token_count: 0,
            tool_use_prompt_token_count: 0,
            total_token_count: prompt + output,
        }),
        prompt_feedback: None,
        model_version: model.map(str::to_string),
    }
}

/// The request without what only other providers understand (Claude's blocks), for Gemini.
pub fn strip_foreign(request: &GenerateContentRequest) -> Option<GenerateContentRequest> {
    let foreign = |p: &Part| p.other.contains_key(CLAUDE_BLOCK);
    if !request.contents.iter().any(|c| c.parts.iter().any(foreign)) {
        return None;
    }
    let mut clean = request.clone();
    for content in &mut clean.contents {
        content.parts.retain(|p| !foreign(p));
    }
    clean.contents.retain(|c| !c.parts.is_empty());
    Some(clean)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{FunctionDeclaration, FunctionResponse, Tool};

    fn request() -> GenerateContentRequest {
        let call =
            FunctionCall { name: "read_file".into(), args: json!({ "path": "a.rs" }), id: None, other: Map::new() };
        let mut thinking = Map::new();
        thinking.insert(CLAUDE_BLOCK.into(), json!({ "type": "thinking", "thinking": "", "signature": "sig" }));
        GenerateContentRequest {
            contents: vec![
                Content::user_text("leia a.rs"),
                Content::model(vec![
                    Part { other: thinking, ..Part::default() },
                    Part::text("Vou ler."),
                    Part { function_call: Some(call), ..Part::default() },
                ]),
                Content::user(vec![Part::function_response(FunctionResponse {
                    name: "read_file".into(),
                    response: json!({ "text": "fn main() {}" }),
                    id: None,
                    parts: Vec::new(),
                })]),
            ],
            system_instruction: Some(Content::system("Você é a Auréola.")),
            tools: vec![Tool {
                function_declarations: vec![FunctionDeclaration {
                    name: "read_file".into(),
                    description: "reads".into(),
                    parameters_json_schema: json!({ "type": "object", "properties": {} }),
                }],
            }],
            ..GenerateContentRequest::default()
        }
    }

    #[test]
    fn attached_files_reach_claude_and_openai_in_their_formats() {
        let mut picture = Part::default();
        picture
            .other
            .insert("inlineData".into(), json!({"mimeType": "image/png", "data": "iVBO", "displayName": "a.png"}));
        let mut pdf = Part::default();
        pdf.other.insert(
            "inlineData".into(),
            json!({"mimeType": "application/pdf", "data": "JVBE", "displayName": "b.pdf"}),
        );
        let request = GenerateContentRequest {
            contents: vec![Content::user(vec![Part::text("o que é isso?"), picture, pdf])],
            ..GenerateContentRequest::default()
        };
        let claude = anthropic_body("claude-opus-5-5", &request, false);
        let blocks = &claude["messages"][0]["content"];
        assert_eq!(blocks[1]["type"], "image");
        assert_eq!(blocks[1]["source"]["media_type"], "image/png");
        assert_eq!(blocks[2]["type"], "document");
        let chat = chat_body("gpt-5", &request);
        let parts = &chat["messages"][0]["content"];
        assert_eq!(parts[0]["text"], "o que é isso?");
        assert_eq!(parts[1]["image_url"]["url"], "data:image/png;base64,iVBO");
        assert_eq!(parts[2]["file"]["filename"], "b.pdf");
        let deepseek = chat_body("deepseek-chat", &request);
        assert!(deepseek["messages"][0]["content"].as_str().unwrap().contains("cannot see pictures"));
    }

    #[test]
    fn a_gemini_conversation_becomes_a_claude_one() {
        let body = anthropic_body("claude-opus-5-5", &request(), true);
        assert_eq!(body["system"], "Você é a Auréola.");
        assert_eq!(body["fallbacks"], "default");
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 3);
        let assistant = messages[1]["content"].as_array().unwrap();
        assert_eq!(assistant[0]["type"], "thinking", "thinking goes back first and unchanged");
        assert_eq!(assistant[0]["signature"], "sig");
        assert_eq!(assistant[2]["type"], "tool_use");
        let id = assistant[2]["id"].as_str().unwrap();
        assert_eq!(messages[2]["content"][0]["tool_use_id"], id, "the result finds its call");
        assert_eq!(body["tools"][0]["input_schema"]["type"], "object");
    }

    #[test]
    fn a_claude_answer_becomes_a_gemini_one() {
        let answer = from_anthropic(&json!({
            "model": "claude-opus-5-5",
            "content": [
                { "type": "thinking", "thinking": "", "signature": "s1" },
                { "type": "text", "text": "Pronto." },
                { "type": "tool_use", "id": "toolu_1", "name": "run_check", "input": { "path": "." } }
            ],
            "stop_reason": "tool_use",
            "usage": { "input_tokens": 100, "cache_read_input_tokens": 900, "output_tokens": 50 }
        }));
        let content = answer.candidates[0].content.as_ref().unwrap();
        assert!(content.parts[0].other.contains_key(CLAUDE_BLOCK));
        assert_eq!(content.text(), "Pronto.");
        let call = content.function_calls().next().unwrap();
        assert_eq!((call.name.as_str(), call.id.as_deref()), ("run_check", Some("toolu_1")));
        let usage = answer.usage_metadata.unwrap();
        assert_eq!(
            (usage.prompt_token_count, usage.cached_content_token_count, usage.candidates_token_count),
            (1000, 900, 50)
        );
        assert_eq!(answer.candidates[0].finish_reason.as_deref(), Some("STOP"));
    }

    #[test]
    fn chat_apis_get_tool_messages() {
        let body = chat_body("deepseek-chat", &request());
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages[0]["role"], "system");
        assert_eq!(messages[2]["role"], "assistant");
        let id = messages[2]["tool_calls"][0]["id"].as_str().unwrap();
        assert_eq!(messages[3]["role"], "tool");
        assert_eq!(messages[3]["tool_call_id"], id);
        assert_eq!(messages[2]["content"], "Vou ler.", "Claude's blocks are not sent elsewhere");
        let answer = from_chat(&json!({
            "choices": [{ "message": { "content": null, "tool_calls": [
                { "id": "c1", "type": "function", "function": { "name": "list_dir", "arguments": "{\"path\":\".\"}" } }
            ] }, "finish_reason": "tool_calls" }],
            "usage": { "prompt_tokens": 10, "completion_tokens": 5 }
        }));
        let call = answer.candidates[0].content.as_ref().unwrap().function_calls().next().unwrap().clone();
        assert_eq!(call.args["path"], ".");
    }

    #[test]
    fn gemini_never_sees_claude_blocks() {
        let clean = strip_foreign(&request()).unwrap();
        assert!(clean.contents.iter().all(|c| c.parts.iter().all(|p| !p.other.contains_key(CLAUDE_BLOCK))));
        assert_eq!(clean.contents.len(), 3);
        assert!(strip_foreign(&clean).is_none());
    }

    #[test]
    fn the_newest_plain_gpt_is_picked() {
        let ids = ["gpt-4o", "gpt-5.5-mini", "gpt-5.5", "gpt-5.5-2026-03-01", "dall-e-3", "gpt-5"];
        assert_eq!(pick_openai_model(&ids), "gpt-5.5");
    }

    #[test]
    fn no_credit_is_named_as_such() {
        let e = provider_error(
            Provider::Anthropic,
            400,
            r#"{"type":"error","error":{"type":"invalid_request_error","message":"Your credit balance is too low to access the Anthropic API."}}"#,
            None,
        );
        assert!(matches!(e, GeminiError::Api { ref code, .. } if code == "billing_error"), "{e:?}");
        assert!(e.to_string().starts_with("Claude answered 400 billing_error: Your credit"), "{e}");
    }

    #[test]
    fn errors_say_which_provider_and_why() {
        let e = provider_error(
            Provider::Anthropic,
            429,
            r#"{"type":"error","error":{"type":"rate_limit_error","message":"cap","details":{"error_code":"enforced_spend_limit_reached"}}}"#,
            None,
        );
        match e {
            GeminiError::Api { status, code, message, .. } => {
                assert_eq!((status, code.as_str()), (429, "enforced_spend_limit_reached"));
                assert!(message.starts_with("Claude:"));
            }
            other => panic!("{other:?}"),
        }
    }
}
