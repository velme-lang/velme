//! Portable Responses framing. The page owns transport and authorization.

use serde_json::{Value, json};
use std::time::Duration;
use velme_ir::{MAX_JSON_DEPTH, ReservedKeys, from_json_str_within, to_canonical_string};

use crate::options::SynthOptions;
use crate::prompt::{Role, render_with};
use crate::provider::{
    Called, DEFAULT_MAX_OUTPUT_TOKENS, MalformedReason, ProviderError, ReplyMeta, Unread, Usage, unread,
};
use crate::request::SynthRequest;
use crate::transport::ENVELOPE_DEPTH;

/// Responses shares the HTTP retry policy (R-SEC-22).
pub use crate::anthropic_codec::status_error;

/// The provider id in synthesis keys, independent of the Responses wire format.
pub const PROVIDER: &str = "openai";

/// Provenance for a browser request with its already clamped options.
pub fn identity(model: &str, options: &SynthOptions, version: velme_sema::LanguageVersion) -> crate::Identity {
    crate::Identity {
        provider: PROVIDER.to_owned(),
        model: model.to_owned(),
        input_version: input_version_for(options, version),
        backend: None,
    }
}

fn envelope(options: &SynthOptions) -> serde_json::Map<String, Value> {
    let cap = options.max_output_tokens.unwrap_or(DEFAULT_MAX_OUTPUT_TOKENS);
    serde_json::Map::from_iter([
        ("max_output_tokens".into(), json!(cap)),
        ("store".into(), json!(false)),
        ("stream".into(), json!(false)),
    ])
}

/// The model is already part of the synthesis key.
pub fn input_version(options: &SynthOptions) -> String {
    input_version_for(options, velme_sema::LanguageVersion::DEFAULT)
}

/// The Responses identity for the file's recipe (R-SYNTH-92).
pub fn input_version_for(options: &SynthOptions, version: velme_sema::LanguageVersion) -> String {
    options.input_version_for(&json!({"responses": envelope(options)}), version)
}

/// Use the shared prefix as instructions so framing adds no prompt text.
pub fn request_body(model: &str, options: &SynthOptions, request: &SynthRequest) -> Result<String, ProviderError> {
    let prompt = render_with(request, &options.prompt())
        .map_err(|_| ProviderError::Internal("the prompt could not be rendered".to_owned()))?;
    let mut input = vec![json!({"role":"user", "content":prompt.task})];
    for turn in prompt.retries {
        let role = match turn.role {
            Role::Assistant => "assistant",
            Role::User => "user",
        };
        input.push(json!({"role":role, "content":turn.text}));
    }
    let mut body = envelope(options);
    body.insert("model".into(), json!(model));
    body.insert("instructions".into(), json!(prompt.prefix));
    body.insert("input".into(), Value::Array(input));
    to_canonical_string(&body).map_err(|_| ProviderError::Internal("the request could not be written".to_owned()))
}

/// Decode a screened, bounded response.
pub fn decode(text: &str, latency: Duration, reserved: ReservedKeys) -> Called {
    Called::from_response(read_response(text, reserved), || latency)
}

// Keep the shared Unread payload for Called::from_response, as in Messages.
#[allow(clippy::result_large_err)]
fn read_response(text: &str, reserved: ReservedKeys) -> Result<(String, Usage, ReplyMeta), Unread> {
    let malformed = |why| ProviderError::Malformed(Some(why));
    let doc: Value = from_json_str_within(text, MAX_JSON_DEPTH + ENVELOPE_DEPTH, reserved)
        .map_err(|_| (malformed(MalformedReason::ResponseNotJson), None))?;
    let cached = doc
        .pointer("/usage/input_tokens_details/cached_tokens")
        .and_then(Value::as_u64);
    let usage = Usage {
        input_tokens: doc
            .pointer("/usage/input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or_default()
            .saturating_sub(cached.unwrap_or_default()),
        output_tokens: doc
            .pointer("/usage/output_tokens")
            .and_then(Value::as_u64)
            .unwrap_or_default(),
        cache_read_tokens: cached,
        cache_write_tokens: None,
    };
    let blocks = doc
        .get("output")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|item| item.get("type").and_then(Value::as_str) == Some("message"))
        .filter(|item| match item.get("phase") {
            None => true,
            Some(phase) => phase == "final_answer",
        })
        .flat_map(|item| item.get("content").and_then(Value::as_array).into_iter().flatten());
    let meta = ReplyMeta {
        stop_reason: doc.get("status").and_then(Value::as_str).map(str::to_owned),
        blocks: Some(
            blocks
                .clone()
                .filter_map(|b| b.get("type").and_then(Value::as_str).map(str::to_owned))
                .collect(),
        ),
    };
    let error = |why| unread(malformed(why), &meta, usage);
    if meta.stop_reason.as_deref() == Some("incomplete")
        && doc.pointer("/incomplete_details/reason").and_then(Value::as_str) == Some("max_output_tokens")
    {
        return Err(error(MalformedReason::CutOff));
    }
    if meta.stop_reason.as_deref() != Some("completed") {
        return Err(error(MalformedReason::NoMessage));
    }
    let mut content = String::new();
    for block in blocks {
        match block.get("type").and_then(Value::as_str) {
            Some("refusal") => return Err(error(MalformedReason::NoMessage)),
            Some("output_text") => content.push_str(
                block
                    .get("text")
                    .and_then(Value::as_str)
                    .ok_or_else(|| error(MalformedReason::NoMessage))?,
            ),
            _ => {}
        }
    }
    if content.is_empty() {
        return Err(error(MalformedReason::NoMessage));
    }
    let reply: Value =
        from_json_str_within(&content, MAX_JSON_DEPTH, reserved).map_err(|_| error(MalformedReason::ReplyNotJson))?;
    if !reply.is_object() {
        return Err(error(MalformedReason::ReplyNotObject));
    }
    let reply = to_canonical_string(&reply).map_err(|_| error(MalformedReason::ReplyNotJson))?;
    Ok((reply, usage, meta))
}
