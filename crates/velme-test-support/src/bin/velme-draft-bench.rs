//! One drafting step per process, for the authoring benchmark (`compiler/23`, D-378): a thin adapter over
//! [`velme_synth::draft`] with no rule of its own. Not a product: nothing here is reachable from `velme` (D-375 (3)).
//!
//! It reads one JSON object from stdin and writes one to stdout. `op` says which step:
//!
//! ```text
//! {"op": "prompt", "description", "excerpt", "signature"}          -> {"prompt", "bytes", "fixed_bytes", "version"}
//!                                                                     or a prompt error (R-DRAFT-19)
//! {"op": "read", "reply", "signature", "sample"}                   -> the draft, or {"refusals", "retry"}
//! {"op": "assemble", "reply", "signature", "sample", "ids", "edits"} -> {"source", "diagnostics"} or {"errors"}
//! ```
//!
//! `excerpt` is the text of a sample file; it, `signature` and `sample` can be null. A refusal is an answer, so it exits
//! 0. A malformed request exits 2 and a fault of Velme's own 1, each with a line on stderr. The caller sets the time
//! limit: reading has none of its own (R-DRAFT-06).
#![forbid(unsafe_code)]
#![allow(clippy::print_stdout, clippy::print_stderr)]

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::process::ExitCode;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use velme_synth::draft::{
    AssembleError, Draft, Edit, FixedSignature, ItemId, Refusal, assemble, excerpt, fixed_text, prompt, read, retry,
    version,
};

/// The stack `velme check` has: reading recurses as deep (R-DRAFT-06).
const STACK: usize = 64 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Prompt {
    description: String,
    excerpt: Option<String>,
    signature: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    reply: String,
    signature: Option<String>,
    sample: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Assemble {
    reply: String,
    signature: Option<String>,
    sample: Option<String>,
    ids: BTreeSet<ItemId>,
    edits: BTreeMap<ItemId, Edit>,
}

/// Why there is no answer.
enum Failure {
    /// The caller's mistake.
    Request(String),
    /// Velme's.
    Internal(String),
}

type Answer = Result<String, Failure>;

fn main() -> ExitCode {
    let mut request = String::new();
    if let Err(error) = std::io::stdin().read_to_string(&mut request) {
        eprintln!("velme-draft-bench: the request can't be read: {error}");
        return ExitCode::from(2);
    }
    let worker = std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(move || answer(&request));
    let answered = match worker.map(std::thread::JoinHandle::join) {
        Ok(Ok(answered)) => answered,
        _ => Err(Failure::Internal("the step didn't finish".to_owned())),
    };
    match answered {
        Ok(text) => {
            println!("{text}");
            ExitCode::SUCCESS
        }
        Err(Failure::Request(why)) => {
            eprintln!("velme-draft-bench: malformed request: {why}");
            ExitCode::from(2)
        }
        Err(Failure::Internal(why)) => {
            eprintln!("velme-draft-bench: internal fault: {why}");
            ExitCode::FAILURE
        }
    }
}

fn answer(request: &str) -> Answer {
    let mut request: Value = serde_json::from_str(request).map_err(malformed)?;
    let op = request.as_object_mut().and_then(|members| members.remove("op"));
    match op.as_ref().and_then(Value::as_str) {
        Some("prompt") => ask(&members(request)?),
        Some("read") => {
            let Reply {
                reply,
                signature,
                sample,
            } = members(request)?;
            match draft(&reply, signature.as_deref(), sample.as_deref())? {
                Ok(draft) => written(&draft),
                Err(refusals) => written(&json!({"retry": retry(&reply, &refusals), "refusals": refusals})),
            }
        }
        Some("assemble") => put_together(&members(request)?),
        _ => Err(malformed("`op` is `prompt`, `read` or `assemble`")),
    }
}

fn ask(request: &Prompt) -> Answer {
    let signature = signature(request.signature.as_deref())?;
    let excerpt = request.excerpt.as_deref().map(excerpt);
    match prompt(&request.description, excerpt.as_ref(), signature.as_ref()) {
        Ok(prompt) => written(&json!({
            "bytes": prompt.len(),
            "fixed_bytes": fixed_text().len(),
            "version": version(),
            "prompt": prompt,
        })),
        Err(error) => written(&error),
    }
}

fn put_together(request: &Assemble) -> Answer {
    // The same reply gives the same items (R-DRAFT-10), so the caller sends it again rather than keep them.
    let draft = draft(&request.reply, request.signature.as_deref(), request.sample.as_deref())?
        .map_err(|_| malformed("the reply is refused, so it has no items"))?;
    match assemble(&draft, &request.ids, &request.edits, &[]) {
        Ok(assembled) => written(&assembled),
        Err(errors) if errors.contains(&AssembleError::Internal) => {
            Err(Failure::Internal(AssembleError::Internal.to_string()))
        }
        Err(errors) => written(&json!({ "errors": errors })),
    }
}

fn draft(reply: &str, fixed: Option<&str>, sample: Option<&str>) -> Result<Result<Draft, Vec<Refusal>>, Failure> {
    Ok(read(reply, signature(fixed)?.as_ref(), sample))
}

fn signature(text: Option<&str>) -> Result<Option<FixedSignature>, Failure> {
    text.map(FixedSignature::parse).transpose().map_err(|diagnostics| {
        let messages: Vec<_> = diagnostics.iter().map(|d| d.message.as_str()).collect();
        malformed(format!("the signature: {}", messages.join(" ")))
    })
}

fn members<T: DeserializeOwned>(request: Value) -> Result<T, Failure> {
    serde_json::from_value(request).map_err(malformed)
}

fn written(answer: &impl serde::Serialize) -> Answer {
    serde_json::to_string(answer).map_err(|error| Failure::Internal(error.to_string()))
}

fn malformed(why: impl ToString) -> Failure {
    Failure::Request(why.to_string())
}
