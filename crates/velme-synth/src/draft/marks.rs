//! What the user should know about an item before confirming it (R-DRAFT-11). A mark never refuses anything.

use serde::Serialize;
use serde_json::Value as Json;

/// How deep JSON inside a text is searched.
const JSON_DEPTH: usize = 32;

/// Something about an item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "mark", rename_all = "snake_case")]
pub enum Mark {
    /// It holds whole lines of the sample file.
    SampleLines {
        /// Which, from 1. A host may treat a header, which an invented file repeats, differently from a row.
        lines: Vec<usize>,
    },
    /// It holds characters that show as nothing.
    HiddenCharacters,
}

/// The marks of an item with this `source` and these decoded `values`.
pub(super) fn of(source: &str, values: &[String], sample: Option<&str>) -> Vec<Mark> {
    // An escape can hide a line or a character in the source, and JSON in a text hides them once more.
    let inside: Vec<String> = values.iter().flat_map(|value| json_texts(value)).collect();
    let texts = || values.iter().chain(&inside).map(String::as_str).chain([source]);
    let mut marks = Vec::new();
    let lines: Vec<usize> = sample
        .into_iter()
        .flat_map(|sample| sample.trim_start_matches('\u{feff}').lines().enumerate())
        // A line of signs alone, such as `[`, says nothing about where a text comes from.
        .filter(|(_, line)| line.contains(char::is_alphanumeric) && texts().any(|text| holds(text, line.trim())))
        .map(|(i, _)| i + 1)
        .collect();
    if !lines.is_empty() {
        marks.push(Mark::SampleLines { lines });
    }
    if texts().any(|text| text.contains(is_hidden)) {
        marks.push(Mark::HiddenCharacters);
    }
    marks
}

/// The keys and texts of `text` read as JSON.
fn json_texts(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut pending: Vec<Json> = match text.trim_start().chars().next() {
        Some('{' | '[' | '"') => velme_ir::from_json_str_within(text, JSON_DEPTH, velme_ir::ReservedKeys::Reject)
            .into_iter()
            .collect(),
        _ => Vec::new(),
    };
    while let Some(value) = pending.pop() {
        match value {
            Json::String(text) => found.push(text),
            Json::Array(items) => pending.extend(items),
            Json::Object(members) => {
                for (key, value) in members {
                    found.push(key);
                    pending.push(value);
                }
            }
            _ => {}
        }
    }
    found
}

/// Whether `text` holds `line`, and not as part of a longer word or number.
fn holds(text: &str, line: &str) -> bool {
    let mut from = 0;
    while let Some(at) = text.get(from..).and_then(|rest| rest.find(line)) {
        let start = from + at;
        if !joined(text, start) && !joined(text, start + line.len()) {
            return true;
        }
        from = start + line.chars().next().map_or(1, char::len_utf8);
    }
    false
}

/// Whether the characters on both sides of byte `at` of `text` belong to one word or number: `a_b`, `4.2`.
fn joined(text: &str, at: usize) -> bool {
    let (left, right) = text.split_at(at);
    let (mut left, mut right) = (left.chars().rev(), right.chars());
    let (Some(before), Some(after)) = (left.next(), right.next()) else {
        return false;
    };
    let word = |c: char| c.is_alphanumeric() || c == '_' || is_mark(c);
    let digit = |c: Option<char>| c.is_some_and(char::is_numeric);
    match (before, after) {
        ('.', after) => digit(left.next()) && digit(Some(after)),
        (before, '.') => digit(Some(before)) && digit(right.next()),
        (before, after) => word(before) && word(after),
    }
}

/// Whether `c` is a combining mark that isn't alphanumeric and still belongs to the letter before it: the combining
/// diacritical blocks, and the nuktas and viramas of the Indic blocks.
fn is_mark(c: char) -> bool {
    matches!(u32::from(c),
        0x300..=0x36f | 0x1ab0..=0x1aff | 0x1dc0..=0x1dff | 0x20d0..=0x20ff | 0xfe20..=0xfe2f
        | 0x93c | 0x94d | 0x9bc | 0x9cd | 0xa3c | 0xa4d | 0xabc | 0xacd | 0xb3c | 0xb4d | 0xbcd | 0xc3c | 0xc4d
        | 0xcbc | 0xccd | 0xd3b..=0xd3c | 0xd4d | 0xdca)
}

/// Whether `c` shows as nothing: Unicode's `Default_Ignorable_Code_Point`, but for the bidi controls, which `VL0107`
/// reports and every host escapes (R-SYN-22, R-CLI-17).
pub(super) fn is_hidden(c: char) -> bool {
    !velme_diagnostics::is_bidi_control(c)
        && matches!(u32::from(c),
            0xad | 0x34f | 0x115f..=0x1160 | 0x17b4..=0x17b5 | 0x180b..=0x180f | 0x200b..=0x200f | 0x202a..=0x202e
            | 0x2060..=0x206f | 0x3164 | 0xfe00..=0xfe0f | 0xfeff | 0xffa0 | 0xfff0..=0xfff8 | 0x1bca0..=0x1bca3
            | 0x1d173..=0x1d17a | 0xe0000..=0xe0fff)
}
