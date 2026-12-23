//! Host reductions and admission reservations (D-337).
use std::collections::BTreeSet;

use velme_builtins::execution::HostBudget;
use velme_builtins::limits::{MAX_LIST_SIZE, MAX_RUN_FUEL, MAX_RUN_OUTPUT_BYTES, MAX_WALL_CLOCK_MS, MIB};
use velme_diagnostics::{Code, Diagnostic, InputStep};
use velme_interp::Limits;
use velme_sema::hir::Goal;

use super::{Failure, HostReason};
use crate::memory::MAX_MESSAGE_BYTES;

pub(super) const FIXED: u64 = 4 * MIB + 256; // Stack, data and terminal reply (RFC 0008 §2).
pub(super) const MAX_SOURCE: usize = (MIB / 4) as usize;
pub(super) const MAX_CONFIG: usize = (MIB / 16) as usize;
pub(super) const MAX_FRAMES: usize = 128;
pub(super) const SLOT: u64 = 96;

#[derive(Clone, Copy)]
pub(super) struct Bounds {
    pub snapshot: u64,
    pub message: u64,
    pub live: u64,
    pub frames: u64,
    pub load_ms: u64,
    pub invocation: Limits,
    pub fuel: u64,
    pub output: u64,
    pub run_ms: u64,
}

impl Bounds {
    pub const SYSTEM: Self = Self {
        snapshot: MAX_MESSAGE_BYTES as u64,
        message: MAX_MESSAGE_BYTES as u64,
        live: 128 * MIB,
        frames: MAX_FRAMES as u64,
        load_ms: MAX_WALL_CLOCK_MS,
        invocation: Limits::SYSTEM,
        fuel: MAX_RUN_FUEL,
        output: MAX_RUN_OUTPUT_BYTES,
        run_ms: MAX_WALL_CLOCK_MS,
    };

    // Enforce valid admission ceilings even when another option is invalid (D-352).
    pub fn envelope(limits: &[(&str, &str)]) -> Self {
        let mut bounds = Self::SYSTEM;
        for &(key, value) in limits {
            if matches!(key, "message_bytes" | "live_bytes" | "snapshot_bytes" | "load_ms")
                && let Ok(lower) = bounds.lower(&[(key, value)], true)
            {
                bounds = lower;
            }
        }
        bounds
    }

    pub fn lower(mut self, overrides: &[(&str, &str)], load: bool) -> Result<Self, Failure> {
        let mut seen = BTreeSet::new();
        for &(key, value) in overrides {
            let cap = match key {
                "snapshot_bytes" if load => &mut self.snapshot,
                "message_bytes" if load => &mut self.message,
                "live_bytes" if load => &mut self.live,
                "frames" if load => &mut self.frames,
                "load_ms" if load => &mut self.load_ms,
                "max_fuel" => &mut self.invocation.fuel,
                "max_memory" => &mut self.invocation.memory,
                "max_run_fuel" => &mut self.fuel,
                "max_run_output_bytes" => &mut self.output,
                "run_ms" => &mut self.run_ms,
                _ => return Err(Failure::invalid("Unknown limit for this operation.")),
            };
            if !seen.insert(key) || value.len() > 20 || !value.bytes().all(|b| b.is_ascii_digit()) {
                return Err(Failure::invalid("Supply each limit once as a positive integer."));
            }
            *cap = value
                .parse()
                .ok()
                .filter(|n| (1..=*cap).contains(n))
                .ok_or_else(|| Failure::invalid(format!("Give `{key}` a value from 1 to {cap}.")))?;
        }
        Ok(self)
    }

    pub fn budget(self, held: u64) -> Result<HostBudget, Failure> {
        let bytes = self.live.checked_sub(FIXED + held).ok_or_else(resource)?;
        Ok(HostBudget::new(bytes, self.frames as usize))
    }
}

pub(super) fn resource() -> Failure {
    Failure::host(HostReason::ResourceLimit)
}

pub(super) fn reserve(host: &HostBudget, bytes: u64) -> Result<(), Failure> {
    host.reserve(bytes).then_some(()).ok_or_else(resource)
}

// Count containers and slots before building a JSON tree. Syntax and duplicates belong to velme-ir.
pub(super) fn slots(text: &str, frames: usize) -> Option<u64> {
    measure(text, frames, None).ok()
}

#[derive(Clone, Copy)]
enum Segment<'a> {
    Key(&'a str),
    Index(u64),
}

// JSON decoding cannot lengthen a key. Pointer escaping can double it, and
// an index needs at most 20 digits. Allow for the growing pointer and the
// replacement/formatting buffers before constructing any of them.
fn path_scratch(path: &[Segment<'_>]) -> Option<u64> {
    let note = path.iter().try_fold(5_u64, |len, segment| {
        let width = match segment {
            Segment::Key(raw) => (raw.len() as u64).checked_mul(2)?,
            Segment::Index(_) => 20,
        };
        len.checked_add(1)?.checked_add(width)
    })?;
    let parts = (path.len() as u64).checked_mul((size_of::<String>() + 2 * size_of::<InputStep>()) as u64)?;
    note.checked_mul(5)?.checked_add(parts)
}

// Keep borrowed key tokens while scanning. Decode only the path of a rejected decimal.
fn decimal_error(goal: &Goal, path: &[Segment<'_>]) -> Failure {
    let parts: Vec<String> = path
        .iter()
        .map(|segment| match segment {
            Segment::Key(raw) => serde_json::from_str(raw).unwrap_or_default(),
            Segment::Index(index) => index.to_string(),
        })
        .collect();
    let param = parts
        .first()
        .and_then(|name| goal.params.iter().find(|p| p.name == *name));
    // An input that isn't a record names no parameter.
    let named = matches!(path.first(), Some(Segment::Key(_)));
    let steps = path.iter().zip(&parts).map(|(segment, part)| match segment {
        Segment::Key(_) => InputStep::Field(part.clone()),
        Segment::Index(index) => InputStep::Index(*index as usize),
    });
    Diagnostic::new(
        Code::InvalidInput,
        param.map_or(goal.span, |p| p.span),
        "Give a canonical Number within the decimal range.",
    )
    .with_note(format!("at `{}`", velme_ir::json_pointer(&parts)))
    .with_input(steps.filter(|_| named))
    .into()
}

// Artifact arrays can contain IR nodes. Only value frames have the language
// list bound and canonical, exponent-free 96-bit decimals.
pub(super) fn measure(text: &str, frames: usize, input: Option<(&Goal, &HostBudget)>) -> Result<u64, Failure> {
    let mut path = [Segment::Key(""); MAX_FRAMES];
    let mut key_start = 0;
    let mut last_string = "";
    let mut digits = 0;
    let (mut depth, mut slots, mut quoted, mut escaped) = (0usize, 0, false, false);
    for (offset, byte) in text.bytes().enumerate() {
        if let Some((goal, host)) = input {
            if !quoted && matches!(byte, b'-' | b'0'..=b'9' | b'.' | b'e' | b'E' | b'+') {
                digits += 1;
                // 29 digits, decimal point and sign.
                if digits > 31 {
                    let path = path.get(..depth).ok_or_else(resource)?;
                    let scratch = path_scratch(path).ok_or_else(resource)?;
                    reserve(host, scratch)?;
                    let error = decimal_error(goal, path);
                    host.release(scratch);
                    return Err(error);
                }
            } else {
                digits = 0;
            }
        }
        match (quoted, byte) {
            (true, _) if escaped => escaped = false,
            (true, b'\\') => escaped = true,
            (false, b'"') => {
                key_start = offset;
                quoted = true;
            }
            (true, b'"') => {
                last_string = text.get(key_start..=offset).unwrap_or_default();
                quoted = false;
            }
            (false, b':') if depth > 0 => {
                if let Some(key @ Segment::Key(_)) = path.get_mut(depth - 1) {
                    *key = Segment::Key(last_string);
                }
            }
            (false, b'[' | b'{') => {
                if depth >= frames {
                    return Err(resource());
                }
                *path.get_mut(depth).ok_or_else(resource)? = if byte == b'[' {
                    Segment::Index(0)
                } else {
                    Segment::Key("")
                };
                depth += 1;
                slots += 1;
            }
            (false, b']' | b'}') => depth = depth.saturating_sub(1),
            (false, b',') => {
                slots += 1;
                if let Some((goal, _)) = input
                    && depth > 0
                    && let Some(Segment::Index(index)) = path.get_mut(depth - 1)
                {
                    *index += 1;
                    if *index >= MAX_LIST_SIZE {
                        return Err(list_limit(goal));
                    }
                }
            }
            _ => {}
        }
    }
    Ok(slots)
}

// Account for one input diagnostic at a time. The fixed host reserve includes
// a terminal reply even when collecting the next diagnostic fails.
pub(super) fn charge_diagnostic(host: &HostBudget, remaining: &mut u64, diag: &Diagnostic) -> Result<(), Failure> {
    let heap = diag.clone_heap_bytes() as u64;
    // Header, code, spans and field names, plus JSON escaping of user text.
    let escapes: u64 = std::iter::once(diag.message.as_str())
        .chain(diag.notes.iter().map(String::as_str))
        .chain(diag.help.as_deref())
        .chain(diag.input().iter().filter_map(|step| match step {
            InputStep::Field(name) => Some(name.as_str()),
            InputStep::Index(_) => None,
        }))
        .flat_map(str::bytes)
        .map(|byte| match byte {
            b'"' | b'\\' => 1,
            0..=31 => 5,
            _ => 0,
        })
        .sum();
    let wire = 256 + heap + escapes;
    *remaining = remaining.checked_sub(wire).ok_or_else(resource)?;
    // Allow for growth of the diagnostic vector and its strings, and transmission.
    reserve(host, wire + 2 * heap + 4 * size_of::<Diagnostic>() as u64)
}

pub(super) fn list_limit(goal: &Goal) -> Failure {
    Diagnostic::new(
        Code::SizeLimitExceeded,
        goal.span,
        format!("`{}` made a list or answer that's too big.", goal.name),
    )
    .with_note(format!("An input list has more than {MAX_LIST_SIZE} items."))
    .into()
}
