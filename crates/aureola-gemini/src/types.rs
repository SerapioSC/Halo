//! Request and response shapes of `generateContent` / `streamGenerateContent` (Gemini API v1beta),
//! as documented in the API reference (checked 2026-12-08). Field names are camelCase on the wire.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// One turn of the conversation.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Content {
    /// `"user"` or `"model"`. Function responses go back with the `"user"` role.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub role: String,
    #[serde(default)]
    pub parts: Vec<Part>,
}

impl Content {
    pub fn user(parts: Vec<Part>) -> Self {
        Self { role: "user".into(), parts }
    }

    pub fn user_text(text: impl Into<String>) -> Self {
        Self::user(vec![Part::text(text)])
    }

    pub fn model(parts: Vec<Part>) -> Self {
        Self { role: "model".into(), parts }
    }

    /// A system instruction (no role).
    pub fn system(text: impl Into<String>) -> Self {
        Self { role: String::new(), parts: vec![Part::text(text)] }
    }

    /// The function calls in this turn, in order.
    pub fn function_calls(&self) -> impl Iterator<Item = &FunctionCall> {
        self.parts.iter().filter_map(|p| p.function_call.as_ref())
    }

    /// The visible text of this turn (thoughts excluded).
    pub fn text(&self) -> String {
        self.parts.iter().filter(|p| p.thought != Some(true)).filter_map(|p| p.text.as_deref()).collect()
    }
}

/// A piece of a turn. Model parts must be sent back **exactly as received** (thought signatures
/// included, see [`Part::thought_signature`]); fields Aureola does not know are kept in `other` so
/// nothing is lost on the way back.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Part {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// `true` when this part is a thought summary rather than an answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thought: Option<bool>,
    /// Opaque signature of the model's reasoning. Can sit on any part (often a function call or the
    /// last part). Dropping it breaks multi-step function calling.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thought_signature: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub function_call: Option<FunctionCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub function_response: Option<FunctionResponse>,
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

impl Part {
    pub fn text(text: impl Into<String>) -> Self {
        Self { text: Some(text.into()), ..Self::default() }
    }

    pub fn function_response(response: FunctionResponse) -> Self {
        Self { function_response: Some(response), ..Self::default() }
    }

    /// Plain text (or thought text) with nothing else attached.
    fn is_plain_text(&self) -> bool {
        self.text.is_some() && self.function_call.is_none() && self.function_response.is_none() && self.other.is_empty()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FunctionCall {
    pub name: String,
    #[serde(default)]
    pub args: Value,
    /// When present, the matching [`FunctionResponse`] must carry the same id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FunctionResponse {
    pub name: String,
    pub response: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Pictures that go with the result (a screenshot a tool took): Gemini 3's `inlineData` parts,
    /// nested in the response as its docs advise (see [`picture_part`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<Value>,
}

/// A picture for the model, as one part of a function response: `data` is base64.
pub fn picture_part(mime_type: &str, data: &str, name: &str) -> Value {
    serde_json::json!({ "inlineData": { "mimeType": mime_type, "data": data, "displayName": name } })
}

/// The pictures of a function response: (mime type, base64 data).
pub fn pictures(response: &FunctionResponse) -> impl Iterator<Item = (&str, &str)> {
    response
        .parts
        .iter()
        .filter_map(|part| Some((part["inlineData"]["mimeType"].as_str()?, part["inlineData"]["data"].as_str()?)))
}

/// Appends a streamed part to a turn. Consecutive text deltas are joined into one part so the turn
/// stays compact; a part that carries a thought signature closes its group, so every signature stays
/// on the text it came with. Everything else is kept as received.
pub fn append_part(parts: &mut Vec<Part>, part: Part) {
    if let Some(last) = parts.last_mut()
        && last.is_plain_text()
        && part.is_plain_text()
        && last.thought == part.thought
        && last.thought_signature.is_none()
    {
        last.text.get_or_insert_default().push_str(part.text.as_deref().unwrap_or_default());
        last.thought_signature = part.thought_signature;
        return;
    }
    parts.push(part);
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerateContentRequest {
    pub contents: Vec<Content>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_instruction: Option<Content>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<Tool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_config: Option<ToolConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation_config: Option<GenerationConfig>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tool {
    pub function_declarations: Vec<FunctionDeclaration>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FunctionDeclaration {
    pub name: String,
    pub description: String,
    /// Full JSON Schema (`parametersJsonSchema`, not the OpenAPI-subset `parameters`).
    pub parameters_json_schema: Value,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolConfig {
    pub function_calling_config: FunctionCallingConfig,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FunctionCallingConfig {
    /// `AUTO` (the model decides), `ANY`, `NONE` or `VALIDATED`.
    pub mode: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerationConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_config: Option<ThinkingConfig>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThinkingConfig {
    /// `MINIMAL`, `LOW`, `MEDIUM`, `HIGH` or `XHIGH` (Gemini 3 and later).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_thoughts: Option<bool>,
}

/// Gemini models that accept `thinkingLevel: "MINIMAL"` (checked 2026-12-11 against Google's
/// thinking docs): the Flash-Lites and 3.6 Flash. Others floor at `low` (3.8 Flash, Gemini 4).
const MINIMAL_MODELS: [&str; 4] =
    ["gemini-3.5-flash-lite", "gemini-3.1-flash-lite", "gemini-3.6-flash", "gemini-3-flash-preview"];

/// The thinking level to actually send to `model` when `asked` is configured. Only `minimal`
/// is downgraded — to `low` — for a Gemini model that rejects it: sending it there is a hard
/// 400 no fallback rescues. Another provider's model keeps `asked` (its adapter does not read
/// Gemini's thinking config). Returned normalised to lowercase.
pub fn thinking_level_for(model: &str, asked: &str) -> String {
    let asked = asked.trim().to_ascii_lowercase();
    if asked != "minimal" || aureola_core::keys::parse_model_id(model).is_some() {
        return asked;
    }
    let bare = model.strip_prefix("models/").unwrap_or(model);
    if MINIMAL_MODELS.contains(&bare) { asked } else { "low".into() }
}

/// One streamed chunk (or the whole answer of `generateContent`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GenerateContentResponse {
    pub candidates: Vec<Candidate>,
    pub usage_metadata: Option<UsageMetadata>,
    pub prompt_feedback: Option<PromptFeedback>,
    pub model_version: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Candidate {
    pub content: Option<Content>,
    /// `STOP`, `MAX_TOKENS`, `SAFETY`, `MALFORMED_FUNCTION_CALL`, `MISSING_THOUGHT_SIGNATURE`…
    pub finish_reason: Option<String>,
    pub finish_message: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PromptFeedback {
    pub block_reason: Option<String>,
}

/// Token counts. In a stream the last chunk carries the totals for the whole answer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UsageMetadata {
    /// Whole prompt, cached part included.
    pub prompt_token_count: u64,
    /// The part of the prompt served from the cache (cheaper).
    pub cached_content_token_count: u64,
    pub candidates_token_count: u64,
    /// Thinking tokens, billed as output.
    pub thoughts_token_count: u64,
    pub tool_use_prompt_token_count: u64,
    pub total_token_count: u64,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn request_uses_the_documented_field_names() {
        let request = GenerateContentRequest {
            contents: vec![Content::user_text("hi")],
            system_instruction: Some(Content::system("be brief")),
            tools: vec![Tool {
                function_declarations: vec![FunctionDeclaration {
                    name: "list_dir".into(),
                    description: "List a folder".into(),
                    parameters_json_schema: json!({"type": "object"}),
                }],
            }],
            tool_config: Some(ToolConfig { function_calling_config: FunctionCallingConfig { mode: "AUTO".into() } }),
            generation_config: Some(GenerationConfig {
                max_output_tokens: None,
                thinking_config: Some(ThinkingConfig { thinking_level: Some("LOW".into()), include_thoughts: None }),
            }),
        };
        assert_eq!(
            serde_json::to_value(&request).unwrap(),
            json!({
                "contents": [{"role": "user", "parts": [{"text": "hi"}]}],
                "systemInstruction": {"parts": [{"text": "be brief"}]},
                "tools": [{"functionDeclarations": [
                    {"name": "list_dir", "description": "List a folder", "parametersJsonSchema": {"type": "object"}}
                ]}],
                "toolConfig": {"functionCallingConfig": {"mode": "AUTO"}},
                "generationConfig": {"thinkingConfig": {"thinkingLevel": "LOW"}}
            })
        );
    }

    #[test]
    fn model_parts_round_trip_unchanged() {
        let wire = json!({
            "functionCall": {"name": "find_files", "args": {"root": "C:\\"}, "id": "call-1"},
            "thoughtSignature": "c2lnbmF0dXJl",
            "someFutureField": {"x": 1}
        });
        let part: Part = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(part.thought_signature.as_deref(), Some("c2lnbmF0dXJl"));
        assert_eq!(part.function_call.as_ref().unwrap().id.as_deref(), Some("call-1"));
        assert_eq!(serde_json::to_value(&part).unwrap(), wire);
    }

    #[test]
    fn text_deltas_are_joined_and_signatures_stay_put() {
        let mut parts = Vec::new();
        append_part(&mut parts, Part::text("Hel"));
        append_part(&mut parts, Part::text("lo"));
        append_part(
            &mut parts,
            Part { text: Some(String::new()), thought_signature: Some("sig".into()), ..Part::default() },
        );
        append_part(&mut parts, Part::text(" again"));
        append_part(
            &mut parts,
            Part {
                function_call: Some(FunctionCall { name: "f".into(), ..FunctionCall::default() }),
                ..Part::default()
            },
        );
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0].text.as_deref(), Some("Hello"));
        assert_eq!(parts[0].thought_signature.as_deref(), Some("sig"));
        assert_eq!(parts[1].text.as_deref(), Some(" again"));
        assert!(parts[2].function_call.is_some());
    }

    #[test]
    fn thoughts_are_not_mixed_with_answers() {
        let mut parts = Vec::new();
        append_part(&mut parts, Part { text: Some("thinking".into()), thought: Some(true), ..Part::default() });
        append_part(&mut parts, Part::text("answer"));
        assert_eq!(parts.len(), 2);
        assert_eq!(Content::model(parts).text(), "answer");
    }

    #[test]
    fn minimal_is_downgraded_only_where_it_is_rejected() {
        assert_eq!(thinking_level_for("gemini-3.5-flash-lite", "minimal"), "minimal");
        assert_eq!(thinking_level_for("gemini-3.1-flash-lite", "MINIMAL"), "minimal");
        assert_eq!(thinking_level_for("models/gemini-3.6-flash", " minimal "), "minimal");
        assert_eq!(thinking_level_for("gemini-3.8-flash", "minimal"), "low");
        assert_eq!(thinking_level_for("gemini-4-hydrogen", "minimal"), "low");
        assert_eq!(thinking_level_for("gemini-3.8-flash", "high"), "high");
        assert_eq!(thinking_level_for("anthropic:claude-opus-5-5#2", "minimal"), "minimal");
    }

    #[test]
    fn usage_reads_partial_metadata() {
        let usage: UsageMetadata =
            serde_json::from_value(json!({"promptTokenCount": 10, "candidatesTokenCount": 3})).unwrap();
        assert_eq!(usage.prompt_token_count, 10);
        assert_eq!(usage.cached_content_token_count, 0);
    }
}
