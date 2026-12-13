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
    /// Views the private credential snapshot through the runtime redaction port.
    pub fn as_redaction(&self) -> &dyn velme_runtime_core::redaction::Redaction {
        self
    }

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

    pub(crate) fn screens_mixed(&self, bytes: &[u8]) -> bool {
        self.mixed_matcher.as_ref().is_some_and(|matcher| {
            matcher.is_match(bytes)
                || (memchr(b'%', bytes).is_some()
                    && matcher.is_match(&decoded(bytes).map(|(_, byte)| byte).collect::<Vec<_>>()))
        })
    }

    /// Whether a data field contains a credential spelling (R-CLI-17).
    pub fn contains_in(&self, text: &str) -> bool {
        self.contains_bytes(text.as_bytes())
    }

    /// Whether raw response bytes contain a credential spelling, before decoding for display.
    pub fn contains_bytes(&self, bytes: &[u8]) -> bool {
        if self.mixed_matcher.is_some() {
            self.screens_mixed(bytes)
        } else {
            self.values().any(|(_, value)| contains_credential(bytes, value))
        }
    }
}

impl velme_runtime_core::redaction::Redaction for FetchCredentials {
    fn redact<'a>(&self, text: &'a str) -> std::borrow::Cow<'a, str> {
        self.redact(text)
    }
    fn display_value(&self, value: &velme_builtins::Value) -> String {
        self.display_value(value)
    }
    fn contains_in(&self, text: &str) -> bool {
        self.contains_in(text)
    }
    fn contains_json(&self, value: &serde_json::Value) -> bool {
        self.contains_json(value)
    }
    fn write_redacted(&self, text: &str, mut out: &mut dyn std::fmt::Write) -> std::fmt::Result {
        self.write_redacted(text, &mut out)
    }
    fn sensitive_value(&self, value: &velme_builtins::Value) -> bool {
        crate::record::sensitive_value(self, value)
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
        let trace = run.trace("test.velme").redacting(Some(&credentials));
        assert_eq!(trace.seed(), None);
        let json = trace.to_json();
        assert!(json.get("run_seed").is_none());
        assert!(json.get("now_ms").is_none());
        run.run_seed = Some(7);
        run.now_ms = Some(1_705_000_000_001);
        let trace = run.trace("test.velme").redacting(Some(&credentials));
        assert_eq!(trace.seed(), Some(7));
        let json = trace.to_json();
        assert_eq!(json["run_seed"], 7);
        assert_eq!(json["now_ms"], 1_705_000_000_001_u64);
    }
}
