//! Portable Anthropic Messages recipe and wire codec (R-SYNTH-44). No key or transport.

use serde_json::{Map, Value, json};
use std::time::Duration;
use velme_ir::{MAX_JSON_DEPTH, ReservedKeys, from_json_str_within, to_canonical_string};

use crate::options::{ReplyFormat, SynthOptions};
use crate::prompt::{Role, render_with};
use crate::provider::{
    Called, DEFAULT_MAX_OUTPUT_TOKENS, Identity, MalformedReason, ProviderError, ReplyMeta, SynthLimits, Unread, Usage,
    unread,
};
use crate::request::SynthRequest;
use crate::schema::{notation_reply_schema, reply_schema_for};
use crate::transport::ENVELOPE_DEPTH;

/// The API version header value.
pub const API_VERSION: &str = "2023-06-01";

/// The tool whose input is a goal's body, and the one whose input is a question (R-SYNTH-44).
const WRITE_GOAL: &str = "write_goal";
const ASK_QUESTION: &str = "ask_question";

/// The system prompt: `tool_choice` can't force a tool on current models, so the request asks for one (R-SYNTH-44).
pub(crate) const SYSTEM: &str = "Answer only by calling exactly one of the two tools, `write_goal` or `ask_question`, once. Write no text before or after the call: put everything in the tool input.";

/// The settings of the `anthropic` provider (`tooling/40` §5.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnthropicConfig {
    /// The model id; there is no built-in default.
    pub model: String,
    /// The model for retries; attempt 0 uses `model` (R-SYNTH-39).
    pub retry_model: Option<String>,
    /// Whether the end of the fixed prompt prefix is a cache breakpoint (R-SYNTH-34).
    pub prompt_cache: bool,
    /// The settings that shape the prompt and enter `input_version` (R-SYNTH-40).
    pub options: SynthOptions,
}

impl AnthropicConfig {
    /// The defaults with `model`.
    pub fn new(model: impl Into<String>) -> Self {
        AnthropicConfig {
            model: model.into(),
            retry_model: None,
            prompt_cache: true,
            options: SynthOptions::default(),
        }
    }

    /// Local identity, including the token budget and the language-specific tool schema.
    pub fn identity(&self, version: velme_sema::LanguageVersion) -> Identity {
        Identity {
            provider: "anthropic".to_owned(),
            model: match &self.retry_model {
                Some(retry) => format!("{}+{retry}", self.model),
                None => self.model.clone(),
            },
            input_version: input_version(&self.options, version),
            backend: None,
        }
    }

    /// The model for attempt `attempt` of a goal: `model` for attempt 0, `retry_model` for the rest (R-SYNTH-39).
    fn model_for(&self, attempt: u32) -> &str {
        match (&self.retry_model, attempt) {
            (Some(retry), 1..) => retry,
            _ => &self.model,
        }
    }

    /// The request body: the conversation of R-SYNTH-11, the two tools and the system prompt asking for one of them. It is
    /// what `call` sends, built with no network and no key, so a tool can show exactly what the model would be asked.
    pub fn request_body(&self, request: &SynthRequest, limits: &SynthLimits) -> Result<String, ProviderError> {
        let prompt = render_with(request, &self.options.prompt())
            .map_err(|_| ProviderError::Internal("the prompt could not be rendered".to_owned()))?;
        let mut messages = Vec::new();
        let mut prefix = json!({"type": "text", "text": prompt.prefix});
        if self.prompt_cache
            && let Some(block) = prefix.as_object_mut()
        {
            // The end of the fixed prefix: everything up to here is the same for every goal (R-SYNTH-34).
            block.insert("cache_control".to_owned(), json!({"type": "ephemeral"}));
        }
        let first = [prefix, json!({"type": "text", "text": prompt.task})];
        messages.push(json!({"role": "user", "content": first}));
        // An earlier reply goes back as the tool call it was and its feedback as that call's result; a reply that isn't
        // a JSON object, and its feedback, stay text (R-SYNTH-11, D-150).
        let mut call: Option<String> = None;
        for (n, turn) in prompt.retries.iter().enumerate() {
            let message = match turn.role {
                Role::Assistant => match from_json_str_within::<Value>(
                    &turn.text,
                    MAX_JSON_DEPTH,
                    ReservedKeys::for_ir(&request.ir_version),
                ) {
                    Ok(input @ Value::Object(_)) => {
                        let name = if input.get("question").is_some() && input.get("body").is_none() {
                            ASK_QUESTION
                        } else {
                            WRITE_GOAL
                        };
                        let id = format!("toolu_retry_{n}");
                        let block = json!({"type": "tool_use", "id": id, "name": name, "input": input});
                        call = Some(id);
                        json!({"role": "assistant", "content": [block]})
                    }
                    _ => {
                        call = None;
                        json!({"role": "assistant", "content": [{"type": "text", "text": turn.text}]})
                    }
                },
                Role::User => match call.take() {
                    Some(id) => json!({"role": "user", "content": [
                        {"type": "tool_result", "tool_use_id": id, "content": turn.text},
                    ]}),
                    None => json!({"role": "user", "content": [{"type": "text", "text": turn.text}]}),
                },
            };
            messages.push(message);
        }
        let body = json!({
            "model": self.model_for(limits.attempt),
            "max_tokens": self.options.max_output_tokens.unwrap_or(DEFAULT_MAX_OUTPUT_TOKENS),
            "system": SYSTEM,
            "messages": messages,
            "tools": tools(request, self.options.reply_format)?,
            "tool_choice": tool_choice(),
        });
        to_canonical_string(&body).map_err(|_| ProviderError::Internal("the request could not be written".to_owned()))
    }
}

/// Recipe identity of the Messages envelope, independent of the provider and model.
pub fn input_version(options: &SynthOptions, version: velme_sema::LanguageVersion) -> String {
    options.input_version_for(&envelope(options, version), version)
}

/// Classify failures before retrying. Only native transport may read a rejection message.
pub fn status_error(status: u16, retry_after: Option<Duration>) -> Option<ProviderError> {
    Some(match status {
        200..=299 => return None,
        401 | 403 => ProviderError::KeyRejected,
        404 => ProviderError::NotConfigured,
        429 => ProviderError::RateLimited { retry_after },
        300..=399 | 408 | 500..=599 => {
            ProviderError::Unavailable(format!("the provider answered with status {status}"))
        }
        400..=499 => ProviderError::Rejected {
            status: Some(status),
            message: String::new(),
        },
        _ => ProviderError::Internal(format!("the provider answered with status {status}")),
    })
}

/// Decode an already bounded, screened Messages response.
pub fn decode(text: &str, latency: Duration, reserved: ReservedKeys) -> Called {
    Called::from_response(read_response(text, reserved), || latency)
}

fn tool_choice() -> Value {
    json!({"type": "auto"})
}

#[allow(clippy::expect_used)] // The built-in reply schema always defines both tools.
pub(crate) fn envelope(options: &SynthOptions, version: velme_sema::LanguageVersion) -> Value {
    json!({
        "api_version": API_VERSION,
        "system": SYSTEM,
        "tools": tools_from_schema(&reply_schema_for(options.reply_format, version), options.reply_format)
            .expect("the built-in reply schema defines both tools"),
        "tool_choice": tool_choice(),
        "max_tokens": options.max_output_tokens.unwrap_or(DEFAULT_MAX_OUTPUT_TOKENS),
    })
}

/// The two tools of R-SYNTH-44. `write_goal` takes the body object (D-103), `ask_question` the question object; the reply
/// schema's shared definitions move under the goal's, where its `$ref`s resolve.
fn tools(request: &SynthRequest, format: ReplyFormat) -> Result<Value, ProviderError> {
    tools_from_schema(&request.output_schema, format)
}

fn tools_from_schema(schema: &Value, format: ReplyFormat) -> Result<Value, ProviderError> {
    let bad = || ProviderError::Internal("the reply schema has no goal or question".to_owned());
    let (goal, question) = match format {
        ReplyFormat::IrJson => {
            let mut defs: Map<String, Value> = schema
                .get("$defs")
                .and_then(Value::as_object)
                .cloned()
                .ok_or_else(bad)?;
            let Value::Object(mut goal) = defs.remove("Body").ok_or_else(bad)? else {
                return Err(bad());
            };
            let question = defs.remove("Question").ok_or_else(bad)?;
            goal.insert("$defs".to_owned(), Value::Object(defs));
            (Value::Object(goal), question)
        }
        ReplyFormat::Notation => match notation_reply_schema()
            .get("anyOf")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
        {
            Some([goal, question]) => (goal.clone(), question.clone()),
            _ => return Err(bad()),
        },
    };
    let shape = if format == ReplyFormat::Notation {
        "\"<notation text>\""
    } else {
        "<expression>"
    };
    let description = format!("Return the goal's body: {{\"body\": {shape}}}.");
    Ok(json!([
        {
            "name": WRITE_GOAL,
            "description": description,
            "input_schema": goal,
        },
        {
            "name": ASK_QUESTION,
            "description": "Ask one question, only when the plan leaves open a choice that changes the result.",
            "input_schema": question,
        },
    ]))
}

/// The reply and the tokens of a successful response (R-SYNTH-44): the input of the one tool called. A refusal is
/// `Refused`; no tool call, a second one, an unknown tool or a cut-off reply is `Malformed`.
// A response that gave no reply is rare and read once; boxing it would only add noise to every `?`.
#[allow(clippy::result_large_err)]
pub(crate) fn read_response(text: &str, reserved: ReservedKeys) -> Result<(String, Usage, ReplyMeta), Unread> {
    let malformed = |why: MalformedReason| ProviderError::Malformed(Some(why));
    // The envelope adds a few levels around a reply, which is itself held to the IR depth limit.
    let doc: Value = from_json_str_within(text, MAX_JSON_DEPTH + ENVELOPE_DEPTH, reserved)
        .map_err(|_| (malformed(MalformedReason::ResponseNotJson), None))?;
    // Cache use is reported by the fields being there; `0` is a report (R-SYNTH-23).
    let reported = |name: &str| doc.pointer(&format!("/usage/{name}")).and_then(Value::as_u64);
    let usage = Usage {
        input_tokens: reported("input_tokens").unwrap_or(0),
        output_tokens: reported("output_tokens").unwrap_or(0),
        cache_read_tokens: reported("cache_read_input_tokens"),
        cache_write_tokens: reported("cache_creation_input_tokens"),
    };
    let blocks = doc.get("content").and_then(Value::as_array).map(|blocks| {
        blocks
            .iter()
            .map(|block| block.get("type").and_then(Value::as_str).unwrap_or_default().to_owned())
            .collect()
    });
    let meta = ReplyMeta {
        stop_reason: doc.get("stop_reason").and_then(Value::as_str).map(str::to_owned),
        blocks,
    };
    // A failure from here on still shows how the response looked and what it billed.
    let unread = |why: ProviderError| unread(why, &meta, usage);
    match doc.get("stop_reason").and_then(Value::as_str) {
        Some("refusal") => return Err(unread(ProviderError::Refused(String::new()))),
        Some("max_tokens") => return Err(unread(malformed(MalformedReason::CutOff))),
        _ => {}
    }
    let mut calls = doc
        .get("content")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("tool_use"));
    let (Some(call), None) = (calls.next(), calls.next()) else {
        return Err(unread(malformed(MalformedReason::NotOneTool)));
    };
    let name = call.get("name").and_then(Value::as_str);
    let input = call.get("input").filter(|input| input.is_object());
    let (true, Some(input)) = (matches!(name, Some(WRITE_GOAL | ASK_QUESTION)), input) else {
        return Err(unread(malformed(MalformedReason::UnknownTool)));
    };
    let reply = to_canonical_string(input).map_err(|_| unread(malformed(MalformedReason::ReplyNotJson)))?;
    Ok((reply, usage, meta.clone()))
}
