//! Anthropic and OpenAI, behind one interface.
//!
//! The two wire formats are similar enough to be confusing and different
//! enough to break if treated as the same. Both are implemented by hand
//! rather than through a vendor SDK, which keeps the dependency list at one
//! HTTP client and makes the differences visible instead of buried.
//!
//! What actually differs:
//!
//! | | Anthropic Messages | OpenAI Chat Completions |
//! |---|---|---|
//! | auth | `x-api-key` header | `Authorization: Bearer` |
//! | system prompt | top-level `system` field | a message with role `system` |
//! | tool schema | `input_schema` | nested under `function.parameters` |
//! | tool call | `tool_use` block in `content` | `tool_calls` on the message |
//! | call arguments | a JSON object | a JSON **string** that must be parsed |
//! | tool result | `user` message, `tool_result` block | message with role `tool` |
//! | `max_tokens` | required | optional |
//!
//! The arguments-as-a-string difference is the one that bites: forget to
//! parse it and every OpenAI tool call arrives with no arguments at all.

use super::http::{self, HttpError, Reply};
use super::tools::{ToolCall, ToolResult, AI_TOOLS};

/// Which service to talk to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    Anthropic,
    OpenAi,
}

impl Provider {
    pub const ALL: [Provider; 2] = [Provider::Anthropic, Provider::OpenAi];

    pub fn label(&self) -> &'static str {
        match self {
            Provider::Anthropic => "Claude",
            Provider::OpenAi => "OpenAI API",
        }
    }

    pub fn company(&self) -> &'static str {
        match self {
            Provider::Anthropic => "Anthropic",
            Provider::OpenAi => "OpenAI",
        }
    }

    pub fn endpoint(&self) -> &'static str {
        match self {
            Provider::Anthropic => "https://api.anthropic.com/v1/messages",
            Provider::OpenAi => "https://api.openai.com/v1/chat/completions",
        }
    }

    /// The environment variable checked at startup.
    pub fn env_var(&self) -> &'static str {
        match self {
            Provider::Anthropic => "ANTHROPIC_API_KEY",
            Provider::OpenAi => "OPENAI_API_KEY",
        }
    }

    /// Where a user gets a key.
    pub fn console_url(&self) -> &'static str {
        match self {
            Provider::Anthropic => "https://console.anthropic.com/settings/keys",
            Provider::OpenAi => "https://platform.openai.com/api-keys",
        }
    }

    /// Model names offered in the picker.
    ///
    /// Free text is also accepted, because this list ages the moment it is
    /// written and a user should never be blocked from a model that exists
    /// simply because GeoverseGIS has not heard of it.
    pub fn suggested_models(&self) -> &'static [&'static str] {
        match self {
            Provider::Anthropic => &["claude-opus-4-5", "claude-sonnet-4-5", "claude-haiku-4-5"],
            Provider::OpenAi => &["gpt-5.1", "gpt-5-mini", "gpt-4.1"],
        }
    }

    pub fn default_model(&self) -> &'static str {
        self.suggested_models()[0]
    }
}

/// One turn in the conversation, in GeoverseGIS's own form.
#[derive(Clone, Debug)]
pub enum Turn {
    User(String),
    /// Assistant prose, and any tool calls it made.
    Assistant {
        text: String,
        calls: Vec<ToolCall>,
    },
    /// Results handed back for a previous turn's calls.
    ToolResults(Vec<ToolResult>),
}

/// What came back from one request.
#[derive(Clone, Debug, Default)]
pub struct Response {
    pub text: String,
    pub calls: Vec<ToolCall>,
    /// Provider's stop reason, for diagnostics.
    pub stop_reason: Option<String>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
}

impl Response {
    pub fn wants_tools(&self) -> bool {
        !self.calls.is_empty()
    }
}

/// Everything needed to make one request.
pub struct Request<'a> {
    pub provider: Provider,
    pub api_key: &'a str,
    pub model: &'a str,
    pub system: &'a str,
    pub turns: &'a [Turn],
    pub max_tokens: u32,
    /// Off for a plain question, so a chat turn cannot trigger a tool call.
    pub allow_tools: bool,
}

/// Send one request and parse the reply.
pub fn send(agent: &ureq::Agent, request: &Request<'_>) -> Result<Response, HttpError> {
    // Headers own their values so the bearer string, which only one arm
    // builds, does not have to outlive the match by reference.
    let (body, headers): (String, Vec<(&'static str, String)>) = match request.provider {
        Provider::Anthropic => (
            anthropic_body(request),
            vec![
                ("x-api-key", request.api_key.to_string()),
                ("anthropic-version", ANTHROPIC_VERSION.to_string()),
            ],
        ),
        Provider::OpenAi => (
            openai_body(request),
            vec![("authorization", format!("Bearer {}", request.api_key))],
        ),
    };

    let header_refs: Vec<(&str, &str)> = headers.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let reply = http::post_json(agent, request.provider.endpoint(), &header_refs, &body)?;
    parse(request.provider, reply)
}

/// The Anthropic API version header. Pinned deliberately: this API is
/// versioned by date and an unpinned client breaks on the next change.
const ANTHROPIC_VERSION: &str = "2023-06-01";

fn parse(provider: Provider, reply: Reply) -> Result<Response, HttpError> {
    if !reply.is_success() {
        return Err(HttpError::Status {
            code: reply.status,
            provider: provider.company(),
            message: http::error_message(&reply.body),
        });
    }
    let value: serde_json::Value = serde_json::from_str(&reply.body)
        .map_err(|e| HttpError::Decode(format!("{e}; body began: {}", preview(&reply.body))))?;
    match provider {
        Provider::Anthropic => Ok(parse_anthropic(&value)),
        Provider::OpenAi => Ok(parse_openai(&value)),
    }
}

fn preview(body: &str) -> String {
    body.chars().take(120).collect()
}

// ───────────────────────────── Anthropic ─────────────────────────────

fn anthropic_body(request: &Request<'_>) -> String {
    let mut messages = Vec::new();
    for turn in request.turns {
        match turn {
            Turn::User(text) => messages.push(serde_json::json!({
                "role": "user",
                "content": [{"type": "text", "text": text}],
            })),
            Turn::Assistant { text, calls } => {
                let mut content = Vec::new();
                if !text.trim().is_empty() {
                    content.push(serde_json::json!({"type": "text", "text": text}));
                }
                for call in calls {
                    content.push(serde_json::json!({
                        "type": "tool_use",
                        "id": call.id,
                        "name": call.name,
                        "input": call.arguments,
                    }));
                }
                if !content.is_empty() {
                    messages.push(serde_json::json!({
                        "role": "assistant",
                        "content": content,
                    }));
                }
            }
            Turn::ToolResults(results) => {
                // Anthropic carries tool results in a *user* message; sending
                // them with role "tool", as OpenAI expects, is rejected.
                let content: Vec<serde_json::Value> = results
                    .iter()
                    .map(|r| {
                        serde_json::json!({
                            "type": "tool_result",
                            "tool_use_id": r.id,
                            "content": r.content,
                            "is_error": r.is_error,
                        })
                    })
                    .collect();
                messages.push(serde_json::json!({"role": "user", "content": content}));
            }
        }
    }

    let mut body = serde_json::json!({
        "model": request.model,
        // Required by this API, unlike OpenAI's.
        "max_tokens": request.max_tokens,
        "system": request.system,
        "messages": messages,
    });
    if request.allow_tools {
        let tools: Vec<serde_json::Value> = AI_TOOLS
            .iter()
            .map(|t| {
                serde_json::json!({
                    "name": t.name,
                    "description": t.description,
                    "input_schema": schema_value(t.schema),
                })
            })
            .collect();
        body["tools"] = serde_json::Value::Array(tools);
    }
    body.to_string()
}

fn parse_anthropic(value: &serde_json::Value) -> Response {
    let mut out = Response {
        stop_reason: value["stop_reason"].as_str().map(str::to_string),
        input_tokens: value["usage"]["input_tokens"].as_u64(),
        output_tokens: value["usage"]["output_tokens"].as_u64(),
        ..Default::default()
    };
    let Some(blocks) = value["content"].as_array() else {
        return out;
    };
    for block in blocks {
        match block["type"].as_str() {
            Some("text") => {
                if let Some(t) = block["text"].as_str() {
                    out.text.push_str(t);
                }
            }
            Some("tool_use") => out.calls.push(ToolCall {
                id: block["id"].as_str().unwrap_or_default().to_string(),
                name: block["name"].as_str().unwrap_or_default().to_string(),
                // Already an object here, unlike OpenAI.
                arguments: block["input"].clone(),
            }),
            _ => {}
        }
    }
    out
}

// ─────────────────────────────── OpenAI ───────────────────────────────

fn openai_body(request: &Request<'_>) -> String {
    let mut messages = vec![serde_json::json!({
        // The system prompt is a message here, not a top-level field.
        "role": "system",
        "content": request.system,
    })];

    for turn in request.turns {
        match turn {
            Turn::User(text) => messages.push(serde_json::json!({"role": "user", "content": text})),
            Turn::Assistant { text, calls } => {
                let mut message = serde_json::json!({
                    "role": "assistant",
                    "content": if text.trim().is_empty() {
                        serde_json::Value::Null
                    } else {
                        serde_json::Value::String(text.clone())
                    },
                });
                if !calls.is_empty() {
                    let tool_calls: Vec<serde_json::Value> = calls
                        .iter()
                        .map(|c| {
                            serde_json::json!({
                                "id": c.id,
                                "type": "function",
                                "function": {
                                    "name": c.name,
                                    // Arguments go back as a string too.
                                    "arguments": c.arguments.to_string(),
                                },
                            })
                        })
                        .collect();
                    message["tool_calls"] = serde_json::Value::Array(tool_calls);
                }
                messages.push(message);
            }
            Turn::ToolResults(results) => {
                // One message per result, with role "tool".
                for r in results {
                    messages.push(serde_json::json!({
                        "role": "tool",
                        "tool_call_id": r.id,
                        "content": if r.is_error {
                            format!("ERROR: {}", r.content)
                        } else {
                            r.content.clone()
                        },
                    }));
                }
            }
        }
    }

    let mut body = serde_json::json!({
        "model": request.model,
        "messages": messages,
        "max_completion_tokens": request.max_tokens,
    });
    if request.allow_tools {
        let tools: Vec<serde_json::Value> = AI_TOOLS
            .iter()
            .map(|t| {
                serde_json::json!({
                    "type": "function",
                    "function": {
                        "name": t.name,
                        "description": t.description,
                        "parameters": schema_value(t.schema),
                    },
                })
            })
            .collect();
        body["tools"] = serde_json::Value::Array(tools);
    }
    body.to_string()
}

fn parse_openai(value: &serde_json::Value) -> Response {
    let mut out = Response {
        input_tokens: value["usage"]["prompt_tokens"].as_u64(),
        output_tokens: value["usage"]["completion_tokens"].as_u64(),
        ..Default::default()
    };
    let choice = &value["choices"][0];
    out.stop_reason = choice["finish_reason"].as_str().map(str::to_string);
    let message = &choice["message"];
    if let Some(t) = message["content"].as_str() {
        out.text.push_str(t);
    }
    if let Some(calls) = message["tool_calls"].as_array() {
        for c in calls {
            let raw = c["function"]["arguments"].as_str().unwrap_or("{}");
            // The arguments arrive as a JSON *string*. Parsing it is not
            // optional: skip this and every call looks argument-less.
            let arguments = serde_json::from_str(raw).unwrap_or_else(|_| {
                // A truncated or malformed object is reported rather than
                // silently dropped, so the model can be told to retry.
                serde_json::json!({ "__unparsed_arguments": raw })
            });
            out.calls.push(ToolCall {
                id: c["id"].as_str().unwrap_or_default().to_string(),
                name: c["function"]["name"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
                arguments,
            });
        }
    }
    out
}

/// Parse a schema literal, falling back to a permissive object.
fn schema_value(schema: &str) -> serde_json::Value {
    serde_json::from_str(schema)
        .unwrap_or_else(|_| serde_json::json!({"type": "object", "properties": {}}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turns() -> Vec<Turn> {
        vec![
            Turn::User("buffer the roads by 500 m".into()),
            Turn::Assistant {
                text: "I'll list the layers first.".into(),
                calls: vec![ToolCall {
                    id: "call_a".into(),
                    name: "list_layers".into(),
                    arguments: serde_json::json!({}),
                }],
            },
            Turn::ToolResults(vec![ToolResult {
                id: "call_a".into(),
                name: "list_layers".into(),
                content: "[{\"id\":1,\"name\":\"roads\"}]".into(),
                is_error: false,
            }]),
        ]
    }

    fn request(provider: Provider, allow_tools: bool) -> Request<'static> {
        // Leaked so the borrowed fields outlive the call in tests only.
        let turns: &'static [Turn] = Box::leak(turns().into_boxed_slice());
        Request {
            provider,
            api_key: "test-key",
            model: "test-model",
            system: "system prompt here",
            turns,
            max_tokens: 4096,
            allow_tools,
        }
    }

    fn body(provider: Provider, allow_tools: bool) -> serde_json::Value {
        let r = request(provider, allow_tools);
        let text = match provider {
            Provider::Anthropic => anthropic_body(&r),
            Provider::OpenAi => openai_body(&r),
        };
        serde_json::from_str(&text).expect("the body must be valid JSON")
    }

    // ── request shape ──

    #[test]
    fn anthropic_puts_the_system_prompt_at_the_top_level() {
        let b = body(Provider::Anthropic, true);
        assert_eq!(b["system"].as_str(), Some("system prompt here"));
        assert!(
            b["messages"][0]["role"].as_str() != Some("system"),
            "a system *message* would be rejected by this API"
        );
        assert!(b["max_tokens"].as_u64().is_some(), "max_tokens is required");
    }

    #[test]
    fn openai_puts_the_system_prompt_in_the_message_list() {
        let b = body(Provider::OpenAi, true);
        assert_eq!(b["messages"][0]["role"].as_str(), Some("system"));
        assert_eq!(
            b["messages"][0]["content"].as_str(),
            Some("system prompt here")
        );
        assert!(b["system"].is_null());
    }

    #[test]
    fn anthropic_returns_tool_results_as_a_user_message() {
        let b = body(Provider::Anthropic, true);
        let messages = b["messages"].as_array().unwrap();
        let last = messages.last().unwrap();
        assert_eq!(
            last["role"].as_str(),
            Some("user"),
            "tool results travel as a user message in this API"
        );
        assert_eq!(last["content"][0]["type"].as_str(), Some("tool_result"));
        assert_eq!(last["content"][0]["tool_use_id"].as_str(), Some("call_a"));
    }

    #[test]
    fn openai_returns_tool_results_with_the_tool_role() {
        let b = body(Provider::OpenAi, true);
        let messages = b["messages"].as_array().unwrap();
        let last = messages.last().unwrap();
        assert_eq!(last["role"].as_str(), Some("tool"));
        assert_eq!(last["tool_call_id"].as_str(), Some("call_a"));
    }

    #[test]
    fn openai_serialises_call_arguments_as_a_string() {
        let b = body(Provider::OpenAi, true);
        let assistant = b["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["role"] == "assistant")
            .unwrap();
        let args = &assistant["tool_calls"][0]["function"]["arguments"];
        assert!(
            args.is_string(),
            "this API takes arguments as a JSON string, not an object"
        );
    }

    #[test]
    fn anthropic_keeps_call_arguments_as_an_object() {
        let b = body(Provider::Anthropic, true);
        let assistant = b["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["role"] == "assistant")
            .unwrap();
        assert!(assistant["content"][1]["input"].is_object());
        assert_eq!(assistant["content"][1]["type"].as_str(), Some("tool_use"));
    }

    #[test]
    fn tool_schemas_sit_where_each_api_expects_them() {
        let a = body(Provider::Anthropic, true);
        assert!(a["tools"][0]["input_schema"].is_object());
        assert!(a["tools"][0]["name"].is_string());

        let o = body(Provider::OpenAi, true);
        assert_eq!(o["tools"][0]["type"].as_str(), Some("function"));
        assert!(o["tools"][0]["function"]["parameters"].is_object());
    }

    #[test]
    fn disabling_tools_omits_them_entirely() {
        assert!(body(Provider::Anthropic, false)["tools"].is_null());
        assert!(body(Provider::OpenAi, false)["tools"].is_null());
    }

    #[test]
    fn every_advertised_tool_reaches_both_bodies() {
        let a = body(Provider::Anthropic, true);
        let o = body(Provider::OpenAi, true);
        assert_eq!(a["tools"].as_array().unwrap().len(), AI_TOOLS.len());
        assert_eq!(o["tools"].as_array().unwrap().len(), AI_TOOLS.len());
    }

    // ── response parsing ──

    #[test]
    fn parses_an_anthropic_tool_use_reply() {
        let raw = r#"{
            "stop_reason":"tool_use",
            "usage":{"input_tokens":120,"output_tokens":45},
            "content":[
              {"type":"text","text":"Buffering now."},
              {"type":"tool_use","id":"toolu_1","name":"run_geoprocessing",
               "input":{"tool_id":"buffer","layer_id":2,"output_path":"/d/o.gpkg"}}
            ]}"#;
        let r = parse_anthropic(&serde_json::from_str(raw).unwrap());
        assert_eq!(r.text, "Buffering now.");
        assert_eq!(r.calls.len(), 1);
        assert_eq!(r.calls[0].name, "run_geoprocessing");
        assert_eq!(r.calls[0].arguments["layer_id"].as_i64(), Some(2));
        assert_eq!(r.input_tokens, Some(120));
        assert!(r.wants_tools());
    }

    #[test]
    fn parses_an_openai_tool_call_reply_and_decodes_the_argument_string() {
        let raw = r#"{
            "usage":{"prompt_tokens":90,"completion_tokens":30},
            "choices":[{"finish_reason":"tool_calls","message":{
              "content":null,
              "tool_calls":[{"id":"call_x","type":"function","function":{
                "name":"run_geoprocessing",
                "arguments":"{\"tool_id\":\"buffer\",\"layer_id\":2}"}}]}}]}"#;
        let r = parse_openai(&serde_json::from_str(raw).unwrap());
        assert_eq!(r.calls.len(), 1);
        assert_eq!(
            r.calls[0].arguments["layer_id"].as_i64(),
            Some(2),
            "the arguments string must be parsed, not passed through"
        );
        assert_eq!(r.calls[0].arguments["tool_id"].as_str(), Some("buffer"));
        assert_eq!(r.stop_reason.as_deref(), Some("tool_calls"));
        assert!(r.text.is_empty(), "a null content must not become \"null\"");
    }

    #[test]
    fn malformed_openai_arguments_are_flagged_not_dropped() {
        let raw = r#"{"choices":[{"message":{"tool_calls":[
            {"id":"c","type":"function","function":{"name":"add_layer","arguments":"{broken"}}]}}]}"#;
        let r = parse_openai(&serde_json::from_str(raw).unwrap());
        assert_eq!(r.calls.len(), 1);
        assert!(r.calls[0].arguments["__unparsed_arguments"].is_string());
    }

    #[test]
    fn parses_plain_text_replies_from_both() {
        let a = parse_anthropic(
            &serde_json::from_str(r#"{"content":[{"type":"text","text":"hello"}]}"#).unwrap(),
        );
        assert_eq!(a.text, "hello");
        assert!(!a.wants_tools());

        let o = parse_openai(
            &serde_json::from_str(r#"{"choices":[{"message":{"content":"hi"}}]}"#).unwrap(),
        );
        assert_eq!(o.text, "hi");
        assert!(!o.wants_tools());
    }

    #[test]
    fn empty_or_odd_replies_do_not_panic() {
        for raw in ["{}", r#"{"content":[]}"#, r#"{"choices":[]}"#, "null"] {
            let v: serde_json::Value = serde_json::from_str(raw).unwrap();
            let _ = parse_anthropic(&v);
            let _ = parse_openai(&v);
        }
    }

    #[test]
    fn multiple_text_blocks_are_concatenated() {
        let raw = r#"{"content":[{"type":"text","text":"a"},
                      {"type":"thinking","thinking":"ignored"},
                      {"type":"text","text":"b"}]}"#;
        let r = parse_anthropic(&serde_json::from_str(raw).unwrap());
        assert_eq!(r.text, "ab", "unknown block types are skipped");
    }

    #[test]
    fn an_error_status_becomes_a_status_error_with_the_providers_message() {
        let reply = Reply {
            status: 401,
            body: r#"{"error":{"message":"invalid x-api-key"}}"#.into(),
        };
        let err = parse(Provider::Anthropic, reply).unwrap_err();
        match err {
            HttpError::Status {
                code,
                provider,
                message,
            } => {
                assert_eq!(code, 401);
                assert_eq!(provider, "Anthropic");
                assert_eq!(message, "invalid x-api-key");
            }
            other => panic!("expected a status error, got {other:?}"),
        }
    }

    #[test]
    fn a_non_json_success_body_is_a_decode_error() {
        let reply = Reply {
            status: 200,
            body: "<html>gateway</html>".into(),
        };
        assert!(matches!(
            parse(Provider::OpenAi, reply).unwrap_err(),
            HttpError::Decode(_)
        ));
    }

    // ── provider metadata ──

    #[test]
    fn providers_are_distinct_and_complete() {
        for p in Provider::ALL {
            assert!(p.endpoint().starts_with("https://"));
            assert!(!p.suggested_models().is_empty());
            assert_eq!(p.default_model(), p.suggested_models()[0]);
            assert!(p.env_var().ends_with("_API_KEY"));
            assert!(p.console_url().starts_with("https://"));
        }
        assert_ne!(Provider::Anthropic.endpoint(), Provider::OpenAi.endpoint());
        assert_ne!(Provider::Anthropic.env_var(), Provider::OpenAi.env_var());
        assert_eq!(Provider::Anthropic.label(), "Claude");
        assert_eq!(Provider::OpenAi.label(), "OpenAI API");
    }
}
