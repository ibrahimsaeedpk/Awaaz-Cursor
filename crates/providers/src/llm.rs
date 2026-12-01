use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use awaaz_core_types::context::ScreenContext;
use awaaz_core_types::guide::{GuideMode, GuideResponse};
use awaaz_core_types::language::Language;
use awaaz_core_types::prompt::{guide_response_schema, system_prompt, untrusted_user_content};
use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderValue};
use serde_json::{Value, json};
use zeroize::Zeroizing;

use crate::http::{append_path, client_for, endpoint, map_request_error, read_json_limited};
use crate::{LlmProvider, ProviderError, ProviderResult};

const LLM_TIMEOUT: Duration = Duration::from_secs(30);
/// Thinking tokens count toward `max_tokens` on current Claude models, so the
/// short JSON answer needs headroom beyond its own length.
const ANTHROPIC_MAX_TOKENS: u32 = 16_000;
const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
const ANTHROPIC_URL: &str = "https://api.anthropic.com/v1/messages";
const GEMINI_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta/models";

#[derive(Clone, Debug)]
pub struct LlmOptions {
    pub model: String,
}

pub struct AnthropicLlm {
    api_key: Zeroizing<String>,
}

impl AnthropicLlm {
    pub fn new(api_key: String) -> ProviderResult<Self> {
        Ok(Self {
            api_key: validated_key(api_key)?,
        })
    }

    async fn request_once(
        &self,
        context: &ScreenContext,
        options: &LlmOptions,
    ) -> ProviderResult<GuideResponse> {
        validate_model(&options.model)?;
        let url = endpoint(ANTHROPIC_URL, false)?;
        let client = client_for(&url, false).await?;
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.insert(
            "x-api-key",
            HeaderValue::from_str(self.api_key.as_str())
                .map_err(|_| ProviderError::MissingCredential)?,
        );
        headers.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
        let mut content = vec![json!({ "type": "text", "text": untrusted_user_content(context) })];
        if let Some(image) = &context.image {
            content.push(json!({
                "type": "image",
                "source": {
                    "type": "base64",
                    "media_type": image.mime,
                    "data": image.base64
                }
            }));
        }
        // Structured outputs replace the old forced `tool_choice`, which current
        // models (Claude Opus 5.5, Claude Sonnet 5.5) reject with a 400.
        let mut output_config = json!({
            "format": { "type": "json_schema", "schema": structured_output_schema() }
        });
        if supports_effort(&options.model) {
            // Thinking is always on for current models. Low effort keeps a spoken
            // guide inside the request timeout; raise it if pointing accuracy suffers.
            output_config["effort"] = json!("low");
        }
        let mut body = json!({
            "model": options.model,
            "max_tokens": ANTHROPIC_MAX_TOKENS,
            "system": system_with_schema(context.user_language),
            "messages": [{ "role": "user", "content": content }],
            "output_config": output_config
        });
        if supports_server_fallback(&options.model) {
            // On a safety decline, the API re-runs the request on a fallback model
            // inside the same call instead of returning an empty refusal.
            headers.insert(
                "anthropic-beta",
                HeaderValue::from_static("server-side-fallback-2026-07-01"),
            );
            body["fallbacks"] = json!("default");
        }
        let response = client
            .post(url)
            .headers(headers)
            .json(&body)
            .send()
            .await
            .map_err(map_request_error)?;
        let value = read_json_limited(response, MAX_RESPONSE_BYTES).await?;
        let text = anthropic_response_text(&value)?;
        parse_guide_json(&text, context)
    }
}

impl LlmProvider for AnthropicLlm {
    fn id(&self) -> &'static str {
        "anthropic"
    }

    fn guide<'a>(
        &'a self,
        context: &'a ScreenContext,
        options: &'a LlmOptions,
    ) -> Pin<Box<dyn Future<Output = ProviderResult<GuideResponse>> + Send + 'a>> {
        Box::pin(async move {
            let context = match sanitize_provider_context(context) {
                Ok(context) => context,
                Err(ProviderError::SensitiveScreen) => {
                    return Ok(private_screen_refusal(context.user_language));
                }
                Err(error) => return Err(error),
            };
            tokio::time::timeout(LLM_TIMEOUT, async {
                for attempt in 0..2 {
                    match self.request_once(&context, options).await {
                        Ok(guide) => return Ok(guide),
                        Err(ProviderError::InvalidResponse) if attempt == 0 => continue,
                        Err(error) => return Err(error),
                    }
                }
                Err(ProviderError::InvalidResponse)
            })
            .await
            .unwrap_or(Err(ProviderError::TimedOut))
        })
    }
}

pub struct GeminiLlm {
    api_key: Zeroizing<String>,
}

impl GeminiLlm {
    pub fn new(api_key: String) -> ProviderResult<Self> {
        Ok(Self {
            api_key: validated_key(api_key)?,
        })
    }

    async fn request_once(
        &self,
        context: &ScreenContext,
        options: &LlmOptions,
    ) -> ProviderResult<GuideResponse> {
        validate_model(&options.model)?;
        let model_endpoint = format!("{}:generateContent", options.model);
        let url = append_path(GEMINI_BASE_URL, false, &[&model_endpoint])?;
        let client = client_for(&url, false).await?;
        let mut parts = vec![json!({ "text": untrusted_user_content(context) })];
        if let Some(image) = &context.image {
            parts.push(json!({
                "inlineData": { "mimeType": image.mime, "data": image.base64 }
            }));
        }
        let body = json!({
            "systemInstruction": { "parts": [{ "text": system_with_schema(context.user_language) }] },
            "contents": [{ "role": "user", "parts": parts }],
            "generationConfig": {
                "responseMimeType": "application/json",
                "responseJsonSchema": guide_response_schema(),
                "maxOutputTokens": 1200
            }
        });
        let response = client
            .post(url)
            .header("x-goog-api-key", self.api_key.as_str())
            .json(&body)
            .send()
            .await
            .map_err(map_request_error)?;
        let value = read_json_limited(response, MAX_RESPONSE_BYTES).await?;
        let text = gemini_response_text(&value)?;
        parse_guide_json(&text, context)
    }
}

impl LlmProvider for GeminiLlm {
    fn id(&self) -> &'static str {
        "gemini"
    }

    fn guide<'a>(
        &'a self,
        context: &'a ScreenContext,
        options: &'a LlmOptions,
    ) -> Pin<Box<dyn Future<Output = ProviderResult<GuideResponse>> + Send + 'a>> {
        Box::pin(async move {
            let context = match sanitize_provider_context(context) {
                Ok(context) => context,
                Err(ProviderError::SensitiveScreen) => {
                    return Ok(private_screen_refusal(context.user_language));
                }
                Err(error) => return Err(error),
            };
            tokio::time::timeout(LLM_TIMEOUT, async {
                for attempt in 0..2 {
                    match self.request_once(&context, options).await {
                        Ok(guide) => return Ok(guide),
                        Err(ProviderError::InvalidResponse) if attempt == 0 => continue,
                        Err(error) => return Err(error),
                    }
                }
                Err(ProviderError::InvalidResponse)
            })
            .await
            .unwrap_or(Err(ProviderError::TimedOut))
        })
    }
}

pub struct OpenAiCompatibleLlm {
    base_url: String,
    api_key: Option<Zeroizing<String>>,
    allow_private: bool,
}

impl OpenAiCompatibleLlm {
    pub fn new(
        base_url: String,
        api_key: Option<String>,
        allow_private: bool,
    ) -> ProviderResult<Self> {
        let mut supplied_key = api_key.map(Zeroizing::new);
        endpoint(&base_url, allow_private)?;
        let api_key = supplied_key
            .take()
            .filter(|key| !key.trim().is_empty())
            .map(|mut key| validated_key(std::mem::take(&mut *key)))
            .transpose()?;
        if api_key.is_none() && !allow_private {
            return Err(ProviderError::MissingCredential);
        }
        Ok(Self {
            base_url,
            api_key,
            allow_private,
        })
    }

    async fn request_once(
        &self,
        context: &ScreenContext,
        options: &LlmOptions,
    ) -> ProviderResult<GuideResponse> {
        validate_model(&options.model)?;
        let url = append_path(&self.base_url, self.allow_private, &["chat", "completions"])?;
        let client = client_for(&url, self.allow_private).await?;
        let mut content = vec![json!({ "type": "text", "text": untrusted_user_content(context) })];
        if let Some(image) = &context.image {
            content.push(json!({
                "type": "image_url",
                "image_url": { "url": format!("data:{};base64,{}", image.mime, image.base64) }
            }));
        }
        let body = json!({
            "model": options.model,
            "max_tokens": 1200,
            "messages": [
                { "role": "system", "content": system_with_schema(context.user_language) },
                { "role": "user", "content": content }
            ],
            "response_format": { "type": "json_object" }
        });
        let mut request = client.post(url).json(&body);
        if let Some(api_key) = &self.api_key {
            request = request.bearer_auth(api_key.as_str());
        }
        let response = request.send().await.map_err(map_request_error)?;
        let value = read_json_limited(response, MAX_RESPONSE_BYTES).await?;
        let text = openai_response_text(&value)?;
        parse_guide_json(&text, context)
    }
}

impl LlmProvider for OpenAiCompatibleLlm {
    fn id(&self) -> &'static str {
        "openai_compatible"
    }

    fn guide<'a>(
        &'a self,
        context: &'a ScreenContext,
        options: &'a LlmOptions,
    ) -> Pin<Box<dyn Future<Output = ProviderResult<GuideResponse>> + Send + 'a>> {
        Box::pin(async move {
            let context = match sanitize_provider_context(context) {
                Ok(context) => context,
                Err(ProviderError::SensitiveScreen) => {
                    return Ok(private_screen_refusal(context.user_language));
                }
                Err(error) => return Err(error),
            };
            tokio::time::timeout(LLM_TIMEOUT, async {
                for attempt in 0..2 {
                    match self.request_once(&context, options).await {
                        Ok(guide) => return Ok(guide),
                        Err(ProviderError::InvalidResponse) if attempt == 0 => continue,
                        Err(error) => return Err(error),
                    }
                }
                Err(ProviderError::InvalidResponse)
            })
            .await
            .unwrap_or(Err(ProviderError::TimedOut))
        })
    }
}

fn system_with_schema(language: Language) -> String {
    format!(
        "{}\nJSON schema:\n{}",
        system_prompt(language),
        serde_json::to_string(&guide_response_schema())
            .expect("the guide schema is JSON serializable by construction")
    )
}

fn validated_key(value: String) -> ProviderResult<Zeroizing<String>> {
    let value = Zeroizing::new(value);
    if value.len() < 8 || value.len() > 4096 || value.chars().any(char::is_control) {
        return Err(ProviderError::MissingCredential);
    }
    Ok(value)
}

fn validate_model(model: &str) -> ProviderResult<()> {
    if model.is_empty()
        || model.len() > 128
        || !model.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-')
        })
    {
        return Err(ProviderError::InvalidEndpoint);
    }
    Ok(())
}

/// Models that accept `output_config.effort`. Older IDs reject it with a 400.
fn supports_effort(model: &str) -> bool {
    [
        "claude-opus-5",
        "claude-sonnet-5",
        "claude-haiku-5",
        "claude-fable-5",
        "claude-mythos-5",
        "claude-opus-4-6",
        "claude-opus-4-7",
        "claude-opus-4-8",
        "claude-sonnet-4-6",
    ]
    .iter()
    .any(|prefix| model.starts_with(prefix))
}

/// Models that accept the server-side `fallbacks` parameter.
fn supports_server_fallback(model: &str) -> bool {
    matches!(
        model,
        "claude-opus-5-5"
            | "claude-opus-5"
            | "claude-sonnet-5-5"
            | "claude-fable-5-1"
            | "claude-fable-5-2"
    )
}

/// The guide schema reduced to the JSON Schema subset that Anthropic structured
/// outputs accept. Length, range, pattern and array-size limits are removed here
/// and still enforced locally by `GuideResponse::validate`.
fn structured_output_schema() -> Value {
    fn reduce(value: &mut Value) {
        match value {
            Value::Object(map) => {
                for key in [
                    "$schema",
                    "title",
                    "minLength",
                    "maxLength",
                    "minimum",
                    "maximum",
                    "minItems",
                    "maxItems",
                    "pattern",
                ] {
                    map.remove(key);
                }
                for child in map.values_mut() {
                    reduce(child);
                }
                // `"type": ["string", "null"]` becomes an `anyOf` of each type,
                // with the remaining keywords kept on the non-null branch.
                if let Some(Value::Array(types)) = map.get("type").cloned() {
                    map.remove("type");
                    let rest = std::mem::take(map);
                    let branches = types
                        .into_iter()
                        .map(|kind| {
                            if kind == "null" {
                                json!({ "type": "null" })
                            } else {
                                let mut branch = rest.clone();
                                branch.insert("type".to_owned(), kind);
                                Value::Object(branch)
                            }
                        })
                        .collect::<Vec<_>>();
                    map.insert("anyOf".to_owned(), Value::Array(branches));
                }
            }
            Value::Array(items) => items.iter_mut().for_each(reduce),
            _ => {}
        }
    }
    let mut schema = guide_response_schema();
    reduce(&mut schema);
    schema
}

fn anthropic_response_text(value: &Value) -> ProviderResult<String> {
    // A refusal or a truncated answer does not match the schema.
    if value["stop_reason"] != "end_turn" {
        return Err(ProviderError::InvalidResponse);
    }
    let content = value["content"]
        .as_array()
        .ok_or(ProviderError::InvalidResponse)?;
    let mut text = String::new();
    for block in content {
        if block["type"] == "text" {
            if let Some(part) = block["text"].as_str() {
                text.push_str(part);
            }
        }
    }
    if text.is_empty() {
        Err(ProviderError::InvalidResponse)
    } else {
        Ok(text)
    }
}

fn gemini_response_text(value: &Value) -> ProviderResult<String> {
    let parts = value["candidates"][0]["content"]["parts"]
        .as_array()
        .ok_or(ProviderError::InvalidResponse)?;
    let mut text = String::new();
    for part in parts {
        if let Some(part) = part["text"].as_str() {
            text.push_str(part);
        }
    }
    if text.is_empty() {
        Err(ProviderError::InvalidResponse)
    } else {
        Ok(text)
    }
}

fn openai_response_text(value: &Value) -> ProviderResult<String> {
    let content = &value["choices"][0]["message"]["content"];
    if let Some(text) = content.as_str() {
        if text.is_empty() {
            Err(ProviderError::InvalidResponse)
        } else {
            Ok(text.to_owned())
        }
    } else if let Some(parts) = content.as_array() {
        let mut text = String::new();
        for part in parts {
            if let Some(part) = part["text"].as_str() {
                text.push_str(part);
            }
        }
        if text.is_empty() {
            Err(ProviderError::InvalidResponse)
        } else {
            Ok(text)
        }
    } else {
        Err(ProviderError::InvalidResponse)
    }
}

fn parse_guide_json(text: &str, context: &ScreenContext) -> ProviderResult<GuideResponse> {
    let value = serde_json::from_str(text.trim()).map_err(|_| ProviderError::InvalidResponse)?;
    parse_guide_value(&value, context)
}

fn parse_guide_value(value: &Value, context: &ScreenContext) -> ProviderResult<GuideResponse> {
    let guide = serde_json::from_value::<GuideResponse>(value.clone())
        .map_err(|_| ProviderError::InvalidResponse)?;
    guide
        .validate(context)
        .map_err(|_| ProviderError::InvalidResponse)
}

fn sanitize_provider_context(context: &ScreenContext) -> ProviderResult<ScreenContext> {
    if context.has_secure_input() {
        return Err(ProviderError::SensitiveScreen);
    }
    context
        .validate()
        .map_err(|_| ProviderError::InvalidResponse)?;
    context
        .clone()
        .sanitize_for_provider()
        .map_err(|_| ProviderError::InvalidResponse)
}

fn private_screen_refusal(language: Language) -> GuideResponse {
    let reason = match language {
        Language::Urdu => "پاس ورڈ یا نجی خانے کے فعال ہونے پر میں مدد نہیں کر سکتا۔".to_owned(),
        Language::English => {
            "I cannot help while a password or private field is active.".to_owned()
        }
        Language::RomanUrdu => {
            "Password ya private field active ho to main madad nahi kar sakta.".to_owned()
        }
    };
    GuideResponse {
        mode: GuideMode::Refuse,
        language,
        summary: reason.clone(),
        steps: Vec::new(),
        needs_more_steps: false,
        refusal: Some(reason),
        confidence: 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        anthropic_response_text, gemini_response_text, openai_response_text, parse_guide_json,
        sanitize_provider_context, structured_output_schema, supports_effort,
        supports_server_fallback,
    };
    use awaaz_core_types::context::{AppInfo, CursorPosition, ScreenContext, UiElement};
    use awaaz_core_types::language::Language;
    use awaaz_core_types::target::{MonitorGeometry, Rect};
    use serde_json::json;

    fn context() -> ScreenContext {
        ScreenContext {
            session_id: "s_test".to_owned(),
            transcript: "help".to_owned(),
            user_language: Language::English,
            app: AppInfo {
                process: "test.exe".to_owned(),
                window_title: "Test".to_owned(),
            },
            cursor: CursorPosition { x: 10, y: 10 },
            monitor: MonitorGeometry {
                left: 0,
                top: 0,
                width: 100,
                height: 100,
                scale: 1.0,
            },
            image: None,
            elements: vec![],
            truncated: false,
            history: vec![],
            secure_input: false,
        }
    }

    fn response() -> serde_json::Value {
        json!({
            "mode": "explain",
            "language": "english",
            "summary": "This is a test explanation.",
            "steps": [],
            "needsMoreSteps": false,
            "refusal": null,
            "confidence": 0.8
        })
    }

    #[test]
    fn rejects_fenced_json_and_unknown_fields() {
        let text = format!("```json\n{}\n```", response());
        assert!(parse_guide_json(&text, &context()).is_err());
        assert!(parse_guide_json(&response().to_string(), &context()).is_ok());
        let mut invalid = response();
        invalid["click"] = json!(true);
        assert!(parse_guide_json(&invalid.to_string(), &context()).is_err());
    }

    #[test]
    fn extracts_each_providers_text_or_tool_payload() {
        let anthropic = json!({
            "stop_reason": "end_turn",
            "content": [
                { "type": "thinking", "thinking": "", "signature": "sig" },
                { "type": "text", "text": response().to_string() }
            ]
        });
        let text = anthropic_response_text(&anthropic).unwrap();
        assert!(parse_guide_json(&text, &context()).is_ok());
        let refused = json!({ "stop_reason": "refusal", "content": [] });
        assert!(anthropic_response_text(&refused).is_err());
        let truncated = json!({
            "stop_reason": "max_tokens",
            "content": [{ "type": "text", "text": "{\"mode\":" }]
        });
        assert!(anthropic_response_text(&truncated).is_err());
        let gemini = json!({ "candidates": [{ "content": { "parts": [{ "text": "{}" }] } }] });
        assert_eq!(gemini_response_text(&gemini).unwrap().as_str(), "{}");
        let openai = json!({ "choices": [{ "message": { "content": "{}" } }] });
        assert_eq!(openai_response_text(&openai).unwrap().as_str(), "{}");
    }

    #[test]
    fn structured_output_schema_uses_only_the_supported_subset() {
        let schema = structured_output_schema().to_string();
        for keyword in [
            "\"maxLength\"",
            "\"minLength\"",
            "\"minimum\"",
            "\"maximum\"",
            "\"minItems\"",
            "\"maxItems\"",
            "\"pattern\"",
            "\"$schema\"",
            "[\"string\",\"null\"]",
            "[\"array\",\"null\"]",
        ] {
            assert!(!schema.contains(keyword), "schema still contains {keyword}");
        }
        let value = structured_output_schema();
        assert_eq!(value["additionalProperties"], false);
        let element_id = &value["properties"]["steps"]["items"]["properties"]["target"]["properties"]
            ["elementId"];
        assert_eq!(element_id["anyOf"][0]["type"], "string");
        assert_eq!(element_id["anyOf"][1]["type"], "null");
        let point =
            &value["properties"]["steps"]["items"]["properties"]["target"]["properties"]["point"];
        assert_eq!(point["anyOf"][0]["items"]["type"], "integer");
    }

    #[test]
    fn only_current_models_get_effort_and_fallbacks() {
        assert!(supports_effort("claude-opus-5-5"));
        assert!(supports_effort("claude-sonnet-5-5"));
        assert!(!supports_effort("claude-haiku-4-5"));
        assert!(supports_server_fallback("claude-opus-5-5"));
        assert!(!supports_server_fallback("claude-haiku-5-5"));
    }

    #[test]
    fn rejects_empty_provider_output() {
        assert!(gemini_response_text(&json!({ "candidates": [] })).is_err());
        assert!(openai_response_text(&json!({ "choices": [] })).is_err());
    }

    #[test]
    fn local_provider_constructor_preserves_explicit_endpoint_credentials() {
        let provider = super::OpenAiCompatibleLlm::new(
            "http://127.0.0.1:8080/v1".to_owned(),
            Some("stored-cloud-key".to_owned()),
            true,
        )
        .unwrap();

        assert!(provider.api_key.is_some());
    }

    #[test]
    fn sanitizes_context_before_any_provider_request() {
        let mut ctx = context();
        ctx.transcript = "CNIC 12345-6789012-3".to_owned();

        let sanitized = sanitize_provider_context(&ctx).unwrap();

        assert!(!sanitized.transcript.contains("12345"));
    }

    #[test]
    fn rejects_password_elements_even_without_the_aggregate_flag() {
        let mut ctx = context();
        ctx.elements.push(UiElement {
            id: "e1".to_owned(),
            control_type: "Edit".to_owned(),
            name: "Password".to_owned(),
            rect: Rect::new(10, 10, 40, 20),
            enabled: true,
            value: Some("secret".to_owned()),
            automation_id: None,
            is_password: true,
            focused: true,
            private: false,
        });

        assert_eq!(
            sanitize_provider_context(&ctx).unwrap_err(),
            crate::ProviderError::SensitiveScreen
        );
    }
}
