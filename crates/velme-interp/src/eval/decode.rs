//! `decode` (`decode_json`, `language/14` R-BLT-13) and `encode_json` (R-BLT-14) on the interpreter.
//!
//! The decoder is type-directed over the IR type and reads the JSON text once, left to right. What it can't read as
//! the type — malformed JSON, a mismatch, a missing or repeated declared field, an inexact number, a lone surrogate —
//! is `nothing`; a budget that runs out or a list past the limits is a failure, as everywhere. A member the type
//! doesn't declare is walked by [`Evaluator::skip`], which keeps its own nesting on the heap, never the Rust stack
//! (`runtime/30` R-RUN-25), so unknown JSON can nest as deep as the text is long.
//!
//! Fuel is `1 + ⌈text bytes / 64⌉ + 1 per JSON value` (§2): the node's unit is charged on entry, the blocks once the
//! text is known, and each value as it starts, so a text that runs out of fuel stops there. A value is any JSON value
//! met before the decoding stops, skipped ones and containers included, whether or not the text turns out to be
//! `nothing`. The result is charged its size once it is whole.

use velme_builtins::execution::{SCRATCH_FRAME_BYTES, SCRATCH_ITEM_BYTES};
use velme_builtins::limits::MAX_LIST_SIZE;
use velme_builtins::{Number, TEXT_BLOCK_BYTES, Value};
use velme_ir::Type;

use super::{Eval, Evaluator, internal};
use crate::Failure;

/// What a step of decoding gives: a value, `None` for a text that is not a value of the type, or a failure.
type Step<T> = Result<Option<T>, Failure>;

/// The JSON text being read and how far.
struct Reader<'t> {
    text: &'t str,
    at: usize,
    list_frames: usize,
}

impl<'t> Reader<'t> {
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    fn skip_space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    /// Consumes `byte` if it is next.
    fn eat(&mut self, byte: u8) -> bool {
        let found = self.peek() == Some(byte);
        if found {
            self.at += 1;
        }
        found
    }

    /// Consumes the keyword `word` (`true`, `false`, `null`) if it is next.
    fn keyword(&mut self, word: &str) -> bool {
        let found = self.text.get(self.at..).is_some_and(|rest| rest.starts_with(word));
        if found {
            self.at += word.len();
        }
        found
    }

    /// The number written here, by JSON's grammar (RFC 8259 §6), as its text.
    fn number(&mut self) -> Option<&'t str> {
        let start = self.at;
        self.eat(b'-');
        if self.eat(b'0') {
            // No leading zeros (RFC 8259 §6): `01` is not a number.
            if self.peek().is_some_and(|b| b.is_ascii_digit()) {
                return None;
            }
        } else if !self.digits() {
            return None;
        }
        if self.eat(b'.') && !self.digits() {
            return None;
        }
        if self.eat(b'e') || self.eat(b'E') {
            if !self.eat(b'+') {
                self.eat(b'-');
            }
            if !self.digits() {
                return None;
            }
        }
        self.text.get(start..self.at)
    }

    /// Consumes one or more digits.
    fn digits(&mut self) -> bool {
        let start = self.at;
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.at += 1;
        }
        self.at > start
    }

    /// The string written here, its escapes read (RFC 8259 §7); `None` for an unterminated one, a raw control
    /// character, a bad escape or a lone surrogate (`language/11` §10).
    fn string(&mut self) -> Option<String> {
        if !self.eat(b'"') {
            return None;
        }
        let mut out = String::new();
        loop {
            let start = self.at;
            while self.peek().is_some_and(|b| b != b'"' && b != b'\\' && b >= 0x20) {
                self.at += 1;
            }
            out.push_str(self.text.get(start..self.at)?);
            match self.peek()? {
                b'"' => {
                    self.at += 1;
                    return Some(out);
                }
                b'\\' => {
                    self.at += 1;
                    let escape = self.peek()?;
                    self.at += 1;
                    out.push(match escape {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => self.unicode()?,
                        _ => return None,
                    });
                }
                _ => return None,
            }
        }
    }

    /// The character of a `\u` escape, whose four digits are next; a high surrogate needs its low one.
    fn unicode(&mut self) -> Option<char> {
        let first = self.hex4()?;
        match first {
            0xD800..=0xDBFF => {
                if !(self.eat(b'\\') && self.eat(b'u')) {
                    return None;
                }
                let second = self.hex4()?;
                if !(0xDC00..=0xDFFF).contains(&second) {
                    return None;
                }
                char::from_u32(0x1_0000 + ((first - 0xD800) << 10) + (second - 0xDC00))
            }
            0xDC00..=0xDFFF => None,
            _ => char::from_u32(first),
        }
    }

    fn hex4(&mut self) -> Option<u32> {
        let digits = self.text.get(self.at..self.at + 4)?;
        if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        self.at += 4;
        u32::from_str_radix(digits, 16).ok()
    }
}

impl<'ir> Evaluator<'ir> {
    /// `decode`: the JSON in `text` read as `ty`, charged as the module says. `ty` is not optional at the top, so the
    /// result is a value of it or `nothing`.
    pub(super) fn decode(&mut self, text: Value, ty: &'ir Type) -> Eval {
        let Value::Text(text) = text else {
            return Err(internal());
        };
        self.charge(blocks(text.len()))?;
        let mut reader = Reader {
            text: &text,
            at: 0,
            list_frames: 0,
        };
        let Some(value) = self.document(&mut reader, ty)? else {
            return Ok(Value::Nothing);
        };
        self.allocate_value(&value)?;
        Ok(value)
    }

    /// `encode_json`: `value` as canonical JSON (R-BLT-14). The text is charged its size first, then the rest of its
    /// fuel, `⌈bytes / 64⌉ + 1 per value` (D-88). It stops writing once the text would pass the memory left, so a value
    /// that shares its parts into a vast text can't take unbounded work.
    pub(super) fn encode_json(&mut self, value: &Value, omit: bool) -> Eval {
        // The most bytes of text the memory left can hold: 16 + 8 per started slot (§7.1). Memory is paid before the
        // rest of the fuel (D-88), so a text past it is `VL0604` whatever the fuel left.
        let room = self.memory_left().checked_sub(velme_builtins::memory::HEADER_BYTES);
        let by_memory = room.map_or(0, |room| usize::try_from(room / 8 * 8).unwrap_or(usize::MAX));
        let encoded = match velme_ir::encode_json(value, by_memory, omit) {
            Ok(encoded) if room.is_some() => encoded,
            _ => {
                self.memory = self.max_memory.saturating_add(1);
                return Err(self.out_of_memory());
            }
        };
        let rest = blocks(encoded.text.len()).saturating_add(encoded.values);
        let text = Value::Text(encoded.text.into());
        self.allocate_value(&text)?;
        self.charge(rest)?;
        Ok(text)
    }

    /// The whole text as one value of `ty`: nothing may follow it but space.
    fn document(&mut self, r: &mut Reader<'_>, ty: &'ir Type) -> Step<Value> {
        let Some(value) = self.value(r, ty)? else {
            return Ok(None);
        };
        r.skip_space();
        Ok((r.at == r.text.len()).then_some(value))
    }

    /// Each JSON value met costs 1 fuel (§2).
    fn started(&mut self) -> Result<(), Failure> {
        self.charge(1)
    }

    /// The value at the reader as `ty`.
    fn value(&mut self, r: &mut Reader<'_>, ty: &'ir Type) -> Step<Value> {
        r.skip_space();
        match ty {
            Type::Map { .. } | Type::Entry { .. } => Err(internal()),
            Type::Optional { of } => {
                if r.keyword("null") {
                    self.started()?;
                    return Ok(Some(Value::Nothing));
                }
                self.value(r, of)
            }
            Type::Nothing {} => {
                if !r.keyword("null") {
                    return Ok(None);
                }
                self.started()?;
                Ok(Some(Value::Nothing))
            }
            // A domain decodes as its base; output membership checks it later (R-BLT-13).
            Type::Domain { name } => match self.domains.get(name) {
                Some(domain) => self.value(r, &domain.base),
                None => Err(internal()),
            },
            Type::Number {} => {
                let Some(number) = r.number() else { return Ok(None) };
                self.started()?;
                // An inexact number is `nothing` (R-BLT-13); `-0` is `0`.
                Ok(Number::parse(number).map(Value::Number))
            }
            Type::Date {} => {
                let Some(text) = r.string() else { return Ok(None) };
                self.started()?;
                Ok(velme_builtins::Date::parse(&text).ok().map(Value::Date))
            }
            Type::Text {} => {
                let Some(text) = r.string() else { return Ok(None) };
                self.started()?;
                Ok(Some(Value::Text(text.into())))
            }
            Type::Boolean {} => {
                let value = if r.keyword("true") {
                    true
                } else if r.keyword("false") {
                    false
                } else {
                    return Ok(None);
                };
                self.started()?;
                Ok(Some(Value::Boolean(value)))
            }
            Type::List { of } => {
                if !r.eat(b'[') {
                    return Ok(None);
                }
                self.started()?;
                self.decode_list(r, of)
            }
            Type::Record { name } => {
                if !r.eat(b'{') {
                    return Ok(None);
                }
                self.started()?;
                self.decode_record(r, name)
            }
        }
    }

    /// The items of a list whose `[` was just read, in a scratch frame of 64 bytes that grows 24 per item appended
    /// and pops when the list ends, failing or not (`runtime/30` R-RUN-39).
    fn decode_list(&mut self, r: &mut Reader<'_>, of: &'ir Type) -> Step<Value> {
        self.push_scratch(SCRATCH_FRAME_BYTES)?;
        let mut pushed = SCRATCH_FRAME_BYTES;
        r.list_frames += 1;
        let out = self.decode_items(r, of, &mut pushed);
        r.list_frames -= 1;
        self.pop_scratch(pushed);
        out
    }

    fn decode_items(&mut self, r: &mut Reader<'_>, of: &'ir Type, pushed: &mut u64) -> Step<Value> {
        let mut items = Vec::new();
        r.skip_space();
        if !r.eat(b']') {
            loop {
                let Some(item) = self.value(r, of)? else {
                    return Ok(None);
                };
                let count = u64::try_from(items.len()).unwrap_or(u64::MAX).saturating_add(1);
                if count > MAX_LIST_SIZE {
                    return Err(velme_builtins::Error::ListTooLong {
                        length: Number::from(count),
                    }
                    .into());
                }
                self.push_scratch(SCRATCH_ITEM_BYTES)?;
                *pushed += SCRATCH_ITEM_BYTES;
                items.push(item);
                r.skip_space();
                if r.eat(b',') {
                    continue;
                }
                if r.eat(b']') {
                    break;
                }
                return Ok(None);
            }
        }
        Ok(Some(Value::list_of(items, matches!(of, Type::Optional { .. }))))
    }

    /// The members of a record whose `{` was just read: every declared field exactly once, in any order, and any
    /// other member skipped (R-BLT-13).
    fn decode_record(&mut self, r: &mut Reader<'_>, name: &str) -> Step<Value> {
        let types = self.types;
        let declared = types.get(name).ok_or_else(internal)?;
        let mut found: Vec<Option<Value>> = vec![None; declared.fields.len()];
        r.skip_space();
        if !r.eat(b'}') {
            loop {
                r.skip_space();
                let Some(key) = r.string() else { return Ok(None) };
                r.skip_space();
                if !r.eat(b':') {
                    return Ok(None);
                }
                match declared.fields.iter().position(|f| f.effective_json_key() == key) {
                    Some(at) => {
                        let Some(field) = declared.fields.get(at) else {
                            return Err(internal());
                        };
                        if found.get(at).is_some_and(Option::is_some) {
                            return Ok(None);
                        }
                        let Some(value) = self.value(r, &field.ty)? else {
                            return Ok(None);
                        };
                        if let Some(slot) = found.get_mut(at) {
                            *slot = Some(value);
                        }
                    }
                    None => {
                        if self.skip(r)?.is_none() {
                            return Ok(None);
                        }
                    }
                }
                r.skip_space();
                if r.eat(b',') {
                    continue;
                }
                if r.eat(b'}') {
                    break;
                }
                return Ok(None);
            }
        }
        let mut fields = Vec::with_capacity(found.len());
        let mut optional = Vec::with_capacity(found.len());
        for (field, value) in declared.fields.iter().zip(found) {
            let value = match value {
                Some(value) => value,
                None if self.versions.ok_or_else(internal)?.api_json() && matches!(field.ty, Type::Optional { .. }) => {
                    self.started()?;
                    Value::Nothing
                }
                None => return Ok(None),
            };
            fields.push((field.name.clone(), value));
            optional.push(matches!(field.ty, Type::Optional { .. }));
        }
        Ok(Some(Value::record_of_keyed(
            name,
            fields,
            &optional,
            declared.json_keys(),
        )))
    }

    /// R-BLT-48. Keep ranges until the whole document is valid, including its trailing space.
    pub(super) fn pieces(&mut self, text: &str, key: Option<&str>, limit: u64) -> Eval {
        self.charge(blocks(text.len()))?;
        let mut r = Reader {
            text,
            at: 0,
            list_frames: 0,
        };
        r.skip_space();
        if !r.eat(if key.is_some() { b'{' } else { b'[' }) {
            return Ok(Value::Nothing);
        }
        self.started()?;
        let mut pushed = SCRATCH_FRAME_BYTES;
        self.push_scratch(pushed)?;
        let result = self.read_pieces(&mut r, key, limit, &mut pushed);
        self.pop_scratch(pushed);
        let Some(ranges) = result? else {
            return Ok(Value::Nothing);
        };
        r.skip_space();
        if r.peek().is_some() {
            return Ok(Value::Nothing);
        }
        let mut pieces = ranges.into_iter().map(|range| Value::text(&text[range]));
        let value = if key.is_some() {
            let Some(value) = pieces.next() else {
                return Ok(Value::Nothing);
            };
            value
        } else {
            Value::list(pieces.collect())
        };
        self.allocate_value(&value)?;
        Ok(value)
    }

    fn read_pieces(
        &mut self,
        r: &mut Reader<'_>,
        key: Option<&str>,
        limit: u64,
        pushed: &mut u64,
    ) -> Step<Vec<std::ops::Range<usize>>> {
        let mut ranges = Vec::new();
        let close = if key.is_some() {
            self.push_scratch(8)?;
            *pushed += 8;
            b'}'
        } else {
            b']'
        };
        r.skip_space();
        if r.eat(close) {
            return Ok(Some(ranges));
        }
        loop {
            let keep = if let Some(key) = key {
                r.skip_space();
                let Some(name) = r.string() else { return Ok(None) };
                let requested = name == key;
                if requested && !ranges.is_empty() {
                    return Ok(None);
                }
                r.skip_space();
                if !r.eat(b':') {
                    return Ok(None);
                }
                requested
            } else {
                true
            };
            r.skip_space();
            let start = r.at;
            if self.skip_value(r, pushed, usize::from(key.is_some()))?.is_none() {
                return Ok(None);
            }
            if key.is_none() {
                self.push_scratch(SCRATCH_ITEM_BYTES)?;
                *pushed += SCRATCH_ITEM_BYTES;
            }
            if keep {
                ranges.push(start..r.at)
            }
            r.skip_space();
            if r.eat(close) {
                return Ok(Some(ranges));
            }
            if !r.eat(b',') {
                return Ok(None);
            }
            if key.is_none() && ranges.len() as u64 >= limit {
                return Err(velme_builtins::Error::ListCountCapped { max: limit }.into());
            }
        }
    }

    /// Walks one JSON value the type doesn't ask for, validating it as it goes. What is open is a list of bytes on
    /// the heap, not a recursion, so a value nested as deep as the text is long takes no Rust stack (R-RUN-25).
    fn skip(&mut self, r: &mut Reader<'_>) -> Step<()> {
        let frame = if r.list_frames == 0 { SCRATCH_FRAME_BYTES } else { 0 };
        self.push_scratch(frame)?;
        let mut pushed = frame;
        let result = self.skip_value(r, &mut pushed, 0);
        self.pop_scratch(pushed);
        result
    }

    fn skip_value(&mut self, r: &mut Reader<'_>, pushed: &mut u64, depth: usize) -> Step<()> {
        let mut open: Vec<u8> = Vec::new();
        loop {
            // A value starts here.
            r.skip_space();
            let Some(first) = r.peek() else { return Ok(None) };
            // A value costs its fuel once it is known to start: not a stray `]`, not a malformed number.
            match first {
                b'[' | b'{' => {
                    r.at += 1;
                    self.started()?;
                    if (depth + open.len()).is_multiple_of(64) {
                        self.push_scratch(8)?;
                        *pushed += 8;
                    }
                    open.push(first);
                    r.skip_space();
                    let close = if first == b'[' { b']' } else { b'}' };
                    if r.eat(close) {
                        open.pop();
                        if (depth + open.len()).is_multiple_of(64) {
                            self.pop_scratch(8);
                            *pushed -= 8;
                        }
                    } else {
                        if first == b'{' && !member_key(r) {
                            return Ok(None);
                        }
                        continue;
                    }
                }
                b'"' => {
                    if r.string().is_none() {
                        return Ok(None);
                    }
                    self.started()?;
                }
                b'-' | b'0'..=b'9' => {
                    if r.number().is_none() {
                        return Ok(None);
                    }
                    self.started()?;
                }
                _ => {
                    if !(r.keyword("true") || r.keyword("false") || r.keyword("null")) {
                        return Ok(None);
                    }
                    self.started()?;
                }
            }
            // The value is whole: close what it ends, or go on to the next member or item.
            loop {
                let Some(&inside) = open.last() else {
                    return Ok(Some(()));
                };
                r.skip_space();
                if r.eat(b',') {
                    if inside == b'{' && !member_key(r) {
                        return Ok(None);
                    }
                    break;
                }
                let close = if inside == b'[' { b']' } else { b'}' };
                if !r.eat(close) {
                    return Ok(None);
                }
                open.pop();
                if (depth + open.len()).is_multiple_of(64) {
                    self.pop_scratch(8);
                    *pushed -= 8;
                }
            }
        }
    }
}

/// An object member's name and its `:`, which are no value.
fn member_key(r: &mut Reader<'_>) -> bool {
    r.skip_space();
    if r.string().is_none() {
        return false;
    }
    r.skip_space();
    r.eat(b':')
}

/// ⌈bytes / 64⌉, the size unit of text built-ins (D-52).
fn blocks(bytes: usize) -> u64 {
    u64::try_from(bytes).unwrap_or(u64::MAX).div_ceil(TEXT_BLOCK_BYTES)
}
