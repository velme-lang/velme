//! Literal effect answers and their bounded learner-facing display (D-203).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use velme_builtins::effect::EffectStub;
use velme_diagnostics::Diagnostic;
use velme_ir::{encode_value, to_canonical_string};

/// One whole effect answer sent to a synthesis provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Given {
    /// The operation's catalog name.
    pub op: String,
    /// Literal arguments in declaration order.
    #[serde(deserialize_with = "crate::request::deserialize_json_vec")]
    pub args: Vec<Value>,
    /// Its literal answer, never cut in the request.
    #[serde(deserialize_with = "velme_ir::deserialize_json_value")]
    pub result: Value,
}

pub(crate) fn json(value: &velme_builtins::Value) -> Result<Value, Diagnostic> {
    velme_ir::from_json_str(
        &encode_value(value).map_err(|_| Diagnostic::internal_error())?,
        velme_ir::ReservedKeys::Ordinary,
    )
    .map_err(|_| Diagnostic::internal_error())
}

pub(crate) fn answers(stubs: &[EffectStub]) -> Result<Vec<Given>, Diagnostic> {
    stubs
        .iter()
        .map(|s| {
            Ok(Given {
                op: s.op.clone(),
                args: s.args.iter().map(json).collect::<Result<_, _>>()?,
                result: json(&s.result)?,
            })
        })
        .collect()
}

/// The canonical input identity preserves the old spelling for stub-free cases.
pub(crate) fn identity(inputs: &str, stubs: &[EffectStub]) -> Result<String, Diagnostic> {
    if stubs.is_empty() {
        return Ok(inputs.to_owned());
    }
    let inputs: Value =
        velme_ir::from_json_str(inputs, velme_ir::ReservedKeys::Ordinary).map_err(|_| Diagnostic::internal_error())?;
    to_canonical_string(&serde_json::json!({"given": answers(stubs)?, "inputs": inputs}))
        .map_err(|_| Diagnostic::internal_error())
}

pub(crate) fn render(stubs: &[Given], ir_version: &str) -> Result<String, Diagnostic> {
    let mut lines = Vec::new();
    let mut bytes = 0;
    for stub in stubs.iter().take(16) {
        let args = stub
            .args
            .iter()
            .map(|arg| match arg {
                Value::String(text) => Ok(velme_builtins::effect::text_literal(text)),
                _ => to_canonical_string(arg),
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| Diagnostic::internal_error())?
            .join(", ");
        let mut result = to_canonical_string(&stub.result).map_err(|_| Diagnostic::internal_error())?;
        result = crate::prompt::shown(result, ir_version);
        let args = crate::prompt::shown(args, ir_version);
        if result.len() > 1024 {
            let mut end = 1024;
            while !result.is_char_boundary(end) {
                end -= 1;
            }
            result.truncate(end);
            result.push('…');
        }
        let line = format!("{}({args}) == {result}", stub.op);
        let next = bytes + line.len() + usize::from(!lines.is_empty());
        if next > 4096 {
            break;
        }
        bytes = next;
        lines.push(line);
    }
    let remaining = stubs.len() - lines.len();
    if remaining > 0 {
        lines.push(format!("… and {remaining} more given"));
    }
    Ok(lines.join("\n"))
}

/// First eight little-endian BLAKE3 bytes of canonical JSON (D-203's frozen verification seed).
pub fn verification_seed(document: &Value) -> Result<u64, Diagnostic> {
    let canonical = to_canonical_string(document).map_err(|_| Diagnostic::internal_error())?;
    let hash = blake3::hash(canonical.as_bytes());
    let bytes = hash.as_bytes()[..8]
        .try_into()
        .map_err(|_| Diagnostic::internal_error())?;
    Ok(u64::from_le_bytes(bytes))
}
