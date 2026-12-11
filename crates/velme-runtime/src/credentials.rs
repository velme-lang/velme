//! Host-side matching and display redaction for resolved fetch credentials.

use std::borrow::Cow;
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::fmt;
use std::ops::Range;

use memchr::{memchr, memmem};

use crate::FetchCredentials;

pub(crate) fn percent_escape(bytes: &[u8]) -> Option<u8> {
    let hex = |byte| char::from(byte).to_digit(16).map(|digit| digit as u8);
    let [high, low, ..] = bytes else { return None };
    Some((hex(*high)? << 4) | hex(*low)?)
}

/// Decode one layer only. A malformed escape stays literal and doesn't hide a later valid one.
fn decoded(bytes: &[u8]) -> impl Iterator<Item = (Range<usize>, u8)> + '_ {
    let mut start = 0;
    std::iter::from_fn(move || {
        let (&byte, rest) = bytes.get(start..)?.split_first()?;
        let escape = (byte == b'%').then(|| percent_escape(rest)).flatten();
        let end = start + if escape.is_some() { 3 } else { 1 };
        let range = start..end;
        start = end;
        Some((range, escape.unwrap_or(byte)))
    })
}

pub(crate) fn contains_credential(bytes: &[u8], value: &str) -> bool {
    if value.is_empty() {
        return false;
    }
    let finder = memmem::Finder::new(value.as_bytes());
    finder.find(bytes).is_some()
        || (memchr(b'%', bytes).is_some()
            && finder
                .find(&decoded(bytes).map(|(_, byte)| byte).collect::<Vec<_>>())
                .is_some())
}

pub(crate) fn redacted<'a>(snapshot: Option<&FetchCredentials>, text: &'a str) -> Cow<'a, str> {
    snapshot.map_or(Cow::Borrowed(text), |snapshot| snapshot.redact(text))
}

/// Yield overlapping matches in source order. The prefix table avoids rescanning a repeated prefix.
fn match_spans<'a>(
    bytes: &'a [u8],
    value: &'a [u8],
    offsets: Option<&'a [usize]>,
) -> impl Iterator<Item = (usize, usize)> + 'a {
    let mut prefixes = Vec::with_capacity(value.len());
    prefixes.push(0);
    let advance = |mut len: usize, byte, prefixes: &[usize]| {
        while len > 0 && value.get(len) != Some(&byte) {
            len = prefixes.get(len - 1).copied().unwrap_or_default();
        }
        len + usize::from(value.get(len) == Some(&byte))
    };
    for &byte in value.iter().skip(1) {
        let prefix = prefixes.last().copied().unwrap_or_default();
        prefixes.push(advance(prefix, byte, &prefixes));
    }
    let mut len = 0;
    bytes.iter().enumerate().filter_map(move |(i, &byte)| {
        len = advance(len, byte, &prefixes);
        if len != value.len() {
            return None;
        }
        let end = i + 1;
        let start = end - len;
        len = prefixes.get(len.checked_sub(1)?).copied()?;
        match offsets {
            Some(offsets) => Some((*offsets.get(start)?, *offsets.get(end)?)),
            None => Some((start, end)),
        }
    })
}

impl FetchCredentials {
    /// Redact the credential spellings in a data field before formatting it for display.
    pub fn redact<'a>(&self, text: &'a str) -> Cow<'a, str> {
        let mut out = String::new();
        let offset = self
            .replacements(text, |prefix, name| {
                out.push_str(prefix);
                out.push('«');
                out.push_str(name);
                out.push('»');
                Ok(())
            })
            .unwrap_or_default();
        if offset == 0 {
            return Cow::Borrowed(text);
        }
        out.push_str(text.get(offset..).unwrap_or_default());
        Cow::Owned(out)
    }

    /// Write masked text in chunks, allowing the renderer to stop at its own limit.
    pub(crate) fn write_redacted(&self, text: &str, out: &mut impl fmt::Write) -> fmt::Result {
        let offset = self.replacements(text, |prefix, name| {
            out.write_str(prefix)?;
            out.write_str("«")?;
            out.write_str(name)?;
            out.write_str("»")
        })?;
        out.write_str(text.get(offset..).unwrap_or_default())
    }

    fn replacements(
        &self,
        text: &str,
        mut replace: impl FnMut(&str, &str) -> fmt::Result,
    ) -> Result<usize, fmt::Error> {
        let bytes = text.as_bytes();
        let escaped = (memchr(b'%', bytes).is_some()).then(|| {
            let (mut offsets, decoded): (Vec<_>, Vec<_>) =
                decoded(bytes).map(|(span, byte)| (span.start, byte)).unzip();
            offsets.push(bytes.len());
            (offsets, decoded)
        });
        let mut streams = Vec::new();
        for (name, value) in self.values() {
            streams.push((name, match_spans(bytes, value.as_bytes(), None)));
            if let Some((offsets, decoded)) = &escaped {
                streams.push((name, match_spans(decoded, value.as_bytes(), Some(offsets))));
            }
        }
        // Keep only the next match from each stream. An overlap extends the current replacement.
        let mut matches = BinaryHeap::new();
        for (i, (name, stream)) in streams.iter_mut().enumerate() {
            if let Some((start, end)) = stream.next() {
                matches.push(Reverse((start, Reverse(end), *name, i)));
            }
        }
        let mut next_match = || {
            let Reverse((start, Reverse(end), name, i)) = matches.pop()?;
            if let Some((start, end)) = streams.get_mut(i).and_then(|(_, stream)| stream.next()) {
                matches.push(Reverse((start, Reverse(end), name, i)));
            }
            Some((start, end, name))
        };
        let mut offset = 0;
        let mut matches = std::iter::from_fn(&mut next_match).peekable();
        while let Some((start, mut end, name)) = matches.next() {
            // Coalesce overlaps so one replacement doesn't leave a suffix of a second credential visible.
            while let Some((next_start, next_end, _)) = matches.peek().filter(|m| m.0 < end) {
                debug_assert!(*next_start >= start);
                end = end.max(*next_end);
                matches.next();
            }
            replace(text.get(offset..start).unwrap_or_default(), name)?;
            offset = end;
        }
        Ok(offset)
    }

    /// Sanitize a completed run used for human and JSON presentation.
    pub fn redact_run(&self, run: &mut crate::GoalRun) {
        use crate::{EventArgs, EventFailure, EventResult};

        self.redact_string(&mut run.goal);
        for (name, value) in &mut run.inputs {
            self.redact_string(name);
            self.redact_value(value);
        }
        for call in &mut run.calls {
            self.redact_string(&mut call.binding);
            self.redact_string(&mut call.callee);
            for value in &mut call.args {
                self.redact_value(value);
            }
            if let Some(run) = &mut call.run {
                self.redact_run(run);
            }
        }
        for gate in &mut run.gates {
            for (text, _) in &mut gate.conds {
                self.redact_string(text);
            }
            for line in &mut gate.not_taken {
                self.redact_string(&mut line.binding);
                self.redact_string(&mut line.goal);
            }
        }
        for check in &mut run.checks {
            self.redact_string(&mut check.text);
            for part in &mut check.values {
                self.redact_string(&mut part.text);
                if let Some(value) = &mut part.value {
                    self.redact_value(value);
                }
            }
        }
        for path in &mut run.saved {
            self.redact_string(path);
        }
        // Trace metadata stays numeric. Omit sensitive values here, after the record check and before rendering.
        run.run_seed = run.run_seed.filter(|seed| !self.contains_in(&seed.to_string()));
        run.now_ms = run.now_ms.filter(|now| !self.contains_in(&now.to_string()));
        if let Some(stopped) = &mut run.stopped_by
            && let Some(goal) = stopped.0.strip_prefix("calls:")
            && let Cow::Owned(redacted) = self.redact(goal)
        {
            stopped.0 = format!("calls:{redacted}");
        }
        match &mut run.outcome {
            Ok(value) => self.redact_value(value),
            Err(failure) => failure.redact(self),
        }
        for event in &mut run.effects {
            let event = std::sync::Arc::make_mut(event);
            for step in &mut event.path {
                if let velme_builtins::effect::InvocationStep::Binding(binding) = step {
                    self.redact_string(binding);
                }
            }
            if let EventArgs::Values(args) = &mut event.args {
                for value in args {
                    self.redact_value(value);
                }
            }
            match &mut event.outcome {
                Ok(EventResult::Value(value))
                | Ok(EventResult::Digest {
                    status: Some(value), ..
                }) => {
                    self.redact_value(value);
                }
                Err(EventFailure::Effect { target, .. }) => {
                    self.redact_string(target);
                }
                _ => {}
            }
        }
    }

    pub(crate) fn redact_string(&self, text: &mut String) {
        if let Cow::Owned(redacted) = self.redact(text) {
            *text = redacted;
        }
    }

    /// The bounded human rendering of a value, with its credential spellings masked (R-RUN-20, R-CLI-17).
    pub fn display_value(&self, value: &velme_builtins::Value) -> String {
        velme_ir::display_value_with(value, &|text, limit| {
            let mut prefix = String::new();
            let mut chars = 0;
            let mut count = |part: &str| {
                prefix.extend(part.chars().take(limit.saturating_sub(chars)));
                chars += part.chars().count();
            };
            let offset = self
                .replacements(text, |before, name| {
                    count(before);
                    count("«");
                    count(name);
                    count("»");
                    Ok(())
                })
                .unwrap_or_default();
            if offset == 0 {
                return None;
            }
            count(text.get(offset..).unwrap_or_default());
            Some((prefix, chars))
        })
    }

    fn redact_value(&self, value: &mut velme_builtins::Value) {
        use std::sync::Arc;
        use velme_builtins::Value;

        let scalar = match value {
            Value::Text(text) => {
                if let Cow::Owned(redacted) = self.redact(text) {
                    *text = Arc::from(redacted);
                }
                return;
            }
            Value::List(items) => {
                let mut redacted = items.to_vec();
                for item in &mut redacted {
                    self.redact_value(item);
                }
                *value = Value::list_of(redacted, items.optional_items());
                return;
            }
            Value::Record(record) => {
                let record = Arc::make_mut(record);
                self.redact_string(&mut record.name);
                for (name, item) in &mut record.fields {
                    self.redact_string(name);
                    self.redact_value(item);
                }
                return;
            }
            Value::Number(number) => number.to_string(),
            Value::Date(date) => date.to_string(),
            Value::Boolean(boolean) => boolean.to_string(),
            Value::Nothing | Value::Map(_) | Value::Entry(_) => return,
        };
        if let Cow::Owned(redacted) = self.redact(&scalar) {
            *value = Value::Text(Arc::from(redacted));
        }
    }

    pub(crate) fn contains_json(&self, value: &serde_json::Value) -> bool {
        use serde_json::Value;
        match value {
            Value::String(text) => self.contains_in(text),
            Value::Number(number) => self.contains_in(&number.to_string()),
            Value::Bool(value) => self.contains_in(if *value { "true" } else { "false" }),
            Value::Null => self.contains_in("null"),
            Value::Array(values) => values.iter().any(|value| self.contains_json(value)),
            Value::Object(fields) => fields
                .iter()
                .any(|(name, value)| self.contains_in(name) || self.contains_json(value)),
        }
    }

    /// Whether a data field contains a credential spelling (R-CLI-17).
    pub fn contains_in(&self, text: &str) -> bool {
        self.values()
            .any(|(_, value)| contains_credential(text.as_bytes(), value))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use velme_builtins::Value;

    use super::FetchCredentials;

    #[test]
    fn s2c_review_8_redacts_values_before_escaping_and_truncation() {
        let key = "key\"abcdef";
        let credentials = FetchCredentials::new(BTreeMap::new(), BTreeMap::from([("rates".into(), key.into())]));
        let prefix = "x".repeat(72);
        for spelling in [key, "key%22abcd%65f"] {
            let shown = credentials.display_value(&Value::text(&format!("{prefix}{spelling}\"")));
            assert_eq!(shown, format!("\"{prefix}«rates»\\\"\""));
        }
    }

    #[test]
    fn s2c_review_4_duplicate_values_over_large_anonymous_body() {
        let names = (0..64).map(|i| (format!("key_{i:02}"), "a".into())).collect();
        let credentials = FetchCredentials::new(BTreeMap::new(), names);
        assert_eq!(credentials.values().count(), 1);
        let size = 1024 * 1024;
        assert_eq!(credentials.redact(&"a".repeat(size)), "«key_00»".repeat(size));

        let credentials = FetchCredentials::new(BTreeMap::new(), BTreeMap::from([("rates".into(), "aba".into())]));
        assert_eq!(credentials.redact("ababa%62a"), "«rates»");
    }

    #[test]
    fn s2c_review_6_clock_and_seed_trace_values_screened() {
        let credentials = FetchCredentials::new(BTreeMap::new(), BTreeMap::from([("rates".into(), "583731".into())]));
        let mut run = crate::GoalRun::unstarted("Fetch", velme_sema::hir::GoalKind::Leaf);
        run.run_seed = Some(583_731);
        run.now_ms = Some(1_705_583_731_001);
        credentials.redact_run(&mut run);
        assert_eq!((run.run_seed, run.now_ms), (None, None));
        run.run_seed = Some(7);
        run.now_ms = Some(1_705_000_000_001);
        credentials.redact_run(&mut run);
        assert_eq!((run.run_seed, run.now_ms), (Some(7), Some(1_705_000_000_001)));
    }
}
