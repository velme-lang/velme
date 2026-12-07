//! Text, CSV, list indexing and decimal formatting builtins (R-BLT-23–30).

use std::fmt::Write as _;

use crate::limits::MAX_LIST_SIZE;
use crate::memory::{HEADER_BYTES, list_bytes, text_bytes};
use crate::{Error, Function, Number, Output, Value};

fn blocks(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX).div_ceil(64)
}
fn count(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// Failure and the full fuel charged up to the failing stage.
pub(crate) struct Stopped {
    pub error: Error,
    pub fuel: u64,
}

struct Meter<'a> {
    spent: u64,
    fuel: u64,
    memory: u64,
    before_write: &'a mut dyn FnMut(u64, u64) -> bool,
}
impl Meter<'_> {
    fn charge(&mut self, amount: u64) -> Result<(), Stopped> {
        self.spent = self.spent.saturating_add(amount);
        if self.spent > self.fuel {
            return Err(Stopped {
                error: Error::OutOfFuel,
                fuel: self.spent,
            });
        }
        Ok(())
    }
    fn fail(&self, error: Error) -> Stopped {
        Stopped {
            error,
            fuel: self.spent,
        }
    }
    fn finish(&mut self, output: u64, bytes: u64) -> Result<(), Stopped> {
        self.finish_sized(output, || bytes).map(drop)
    }
    fn finish_sized(&mut self, output: u64, measure: impl FnOnce() -> u64) -> Result<u64, Stopped> {
        self.charge(output)?;
        let bytes = measure();
        if bytes > self.memory {
            return Err(self.fail(Error::OutOfMemory));
        }
        if !(self.before_write)(output, bytes) {
            return Err(self.fail(Error::Internal));
        }
        Ok(bytes)
    }
    fn result(&self, value: Value, bytes: u64) -> Output {
        Output {
            value,
            fuel: self.spent,
            bytes,
        }
    }
}

/// Whether this invocation uses the Text/CSV metering order.
pub(crate) fn is_new(f: Function, args: &[Value]) -> bool {
    use Function::*;
    matches!(
        f,
        ParseDate
            | FormatDate
            | Trim
            | Lower
            | Upper
            | Replace
            | StartsWith
            | EndsWith
            | Join
            | SplitCsv
            | ParseNumber
            | At
            | Slice
            | ToFixed
    ) || matches!(
        (f, args),
        (Contains, [Value::Text(_), Value::Text(_)])
            | (ToText, [Value::Text(_) | Value::Date(_)])
            | (Round, [_, _, ..])
    )
}

/// Entry fuel, available before the caller starts the scan.
pub(crate) fn entry(f: Function, args: &[Value]) -> u64 {
    use Function::*;
    use Value::{List, Text};
    match (f, args) {
        (Trim | Lower | Upper | SplitCsv | ParseNumber, [Text(s)]) => 1 + blocks(s.len()),
        (Replace, [Text(s), Text(old), Text(_)]) | (Contains, [Text(s), Text(old)]) => {
            1 + blocks(s.len().saturating_mul(old.len().max(1)))
        }
        (StartsWith | EndsWith, [Text(_), Text(s)]) => 1 + blocks(s.len()),
        (Join, [List(xs), Text(_)]) => 1 + count(xs.len()),
        (ParseDate, [Text(s)]) => 1 + blocks(s.len()),
        (ParseDate, [Text(s), Text(pattern)]) => 1 + blocks(s.len()) + blocks(pattern.len()),
        (FormatDate, [Value::Date(_), Text(pattern)]) => 1 + blocks(pattern.len()),
        (ToText, [Text(s)]) => 1 + blocks(s.len()),
        _ => 1,
    }
}

/// Performs the call, charging entry and output before allocating the result.
pub(crate) fn call(
    f: Function,
    args: &[Value],
    fuel: u64,
    memory: u64,
    before_write: &mut dyn FnMut(u64, u64) -> bool,
) -> Result<Output, Stopped> {
    use Function::*;
    use Value::{Boolean, List, Text};
    let mut m = Meter {
        spent: 0,
        fuel,
        memory,
        before_write,
    };
    let entry = entry(f, args);
    m.charge(entry)?;
    match (f, args) {
        (ParseDate, [Text(s)] | [Text(s), Text(_)]) => {
            let input = s.trim_matches(crate::text_whitespace);
            let date = match args.get(1) {
                Some(Text(pattern)) => crate::DatePattern::new(pattern, true)
                    .ok_or_else(|| m.fail(Error::Internal))?
                    .parse_date(input),
                _ => crate::Date::parse(input).ok(),
            };
            let value = date.map_or(Value::Nothing, Value::Date);
            let bytes = crate::memory::charged_bytes(&value);
            m.finish(0, bytes)?;
            Ok(m.result(value, bytes))
        }
        (FormatDate, [Value::Date(date), Text(pattern)]) => {
            let pattern = crate::DatePattern::new(pattern, false).ok_or_else(|| m.fail(Error::Internal))?;
            let len = pattern.format_len(*date);
            let bytes = text_bytes(len);
            m.finish(blocks(len), bytes)?;
            Ok(m.result(Text(pattern.format_date(*date, len).into()), bytes))
        }
        (ToText, [Value::Date(date)]) => {
            let bytes = text_bytes(10);
            m.finish(1, bytes)?;
            Ok(m.result(Text(date.to_string().into()), bytes))
        }
        (Trim | Lower | Upper, [Text(s)]) => {
            let input = if f == Trim {
                s.trim_matches(crate::text_whitespace)
            } else {
                s.as_ref()
            };
            let bytes = text_bytes(input.len());
            m.finish(0, bytes)?;
            let result = match f {
                Lower => input.to_ascii_lowercase(),
                Upper => input.to_ascii_uppercase(),
                _ => input.to_owned(),
            };
            Ok(m.result(Value::text(&result), bytes))
        }
        (Replace, [Text(s), Text(old), Text(new)]) => {
            if old.is_empty() {
                return Err(m.fail(Error::arithmetic("replace an empty text".to_owned())));
            }
            let matches = s.match_indices(old.as_ref()).count();
            let len = s
                .len()
                .saturating_sub(matches.saturating_mul(old.len()))
                .saturating_add(matches.saturating_mul(new.len()));
            let bytes = text_bytes(len);
            m.finish(blocks(len), bytes)?;
            Ok(m.result(Value::text(&s.replace(old.as_ref(), new.as_ref())), bytes))
        }
        (StartsWith | EndsWith | Contains, [Text(s), Text(needle)]) => {
            let result = match f {
                StartsWith => s.starts_with(needle.as_ref()),
                EndsWith => s.ends_with(needle.as_ref()),
                _ => s.contains(needle.as_ref()),
            };
            Ok(m.result(Boolean(result), 0))
        }
        (ToText, [Text(s)]) => Ok(m.result(Text(s.clone()), 0)),
        (Join, [List(xs), Text(sep)]) => {
            let mut len = sep.len().saturating_mul(xs.len().saturating_sub(1));
            for x in xs.iter() {
                let Text(s) = x else {
                    return Err(m.fail(Error::Internal));
                };
                len = len.saturating_add(s.len());
            }
            let bytes = text_bytes(len);
            m.finish(blocks(len), bytes)?;
            let mut result = String::with_capacity(len);
            for (i, x) in xs.iter().enumerate() {
                if i != 0 {
                    result.push_str(sep);
                }
                if let Text(s) = x {
                    result.push_str(s);
                }
            }
            Ok(m.result(Value::text(&result), bytes))
        }
        (SplitCsv, [Text(s)]) => {
            let mut n = 0u64;
            let mut bytes = HEADER_BYTES;
            csv(s, |len| {
                n = n.saturating_add(1);
                bytes = bytes.saturating_add(text_bytes(len));
                n <= MAX_LIST_SIZE
            });
            if n > MAX_LIST_SIZE {
                return Err(m.fail(Error::ListCountCapped));
            }
            m.finish(n, bytes)?;
            let mut fields = Vec::with_capacity(usize::try_from(n).unwrap_or(0));
            csv_write(s, |field| fields.push(Value::text(&field)));
            Ok(m.result(Value::list(fields), bytes))
        }
        (ParseNumber, [Text(s)]) => Ok(m.result(Number::parse_lenient(s).map_or(Value::Nothing, Value::Number), 0)),
        (At, [List(xs), Value::Number(index)]) => {
            if !index.is_integer() {
                return Err(m.fail(Error::arithmetic("a list index must be a whole number".to_owned())));
            }
            let n = i64::try_from(xs.len()).unwrap_or(i64::MAX);
            let i = index
                .to_i64()
                .and_then(|i| if i < 0 { i.checked_add(n) } else { Some(i) })
                .and_then(|i| usize::try_from(i).ok());
            let Some(item) = i.and_then(|i| xs.get(i)) else {
                return Err(m.fail(Error::arithmetic(format!(
                    "list index {index} is out of range for a list of {} items",
                    xs.len()
                ))));
            };
            Ok(m.result(item.clone(), 0))
        }
        (Slice, [List(xs), Value::Number(start)]) | (Slice, [List(xs), Value::Number(start), Value::Number(_)]) => {
            let end = match args.get(2) {
                Some(Value::Number(n)) => Some(*n),
                _ => None,
            };
            if !start.is_integer() || end.is_some_and(|n| !n.is_integer()) {
                return Err(m.fail(Error::arithmetic(
                    "slice a list with a bound that is not a whole number".to_owned(),
                )));
            }
            let bound = |i: Number| -> usize {
                let n = i64::try_from(xs.len()).unwrap_or(i64::MAX);
                let i = i.to_i64().unwrap_or(if i < Number::ZERO { i64::MIN } else { i64::MAX });
                usize::try_from(if i < 0 { i.saturating_add(n).max(0) } else { i.min(n) }).unwrap_or(0)
            };
            let a = bound(*start);
            let b = end.map_or(xs.len(), bound).max(a);
            let part = xs.get(a..b).ok_or_else(|| m.fail(Error::Internal))?;
            let length = count(part.len());
            if length > MAX_LIST_SIZE {
                return Err(m.fail(Error::ListTooLong {
                    length: Number::from(length),
                }));
            }
            let size = m.finish_sized(length, || list_bytes(part, xs.optional_items()))?;
            Ok(m.result(Value::list_of(part.to_vec(), xs.optional_items()), size))
        }
        (Round | ToFixed, [Value::Number(x), Value::Number(places)])
        | (Round, [Value::Number(x), Value::Number(places), Text(_)]) => {
            let p = places
                .to_i64()
                .filter(|p| (0..=28).contains(p))
                .ok_or_else(|| m.fail(Error::arithmetic(format!("round {x} to {places} places"))))?
                as u32;
            let mode = match args.get(2) {
                Some(Text(s)) => s.as_ref(),
                _ => "half_up",
            };
            let n = x.round_places(p, mode).map_err(|error| m.fail(error))?;
            if f == Round {
                return Ok(m.result(Value::Number(n), 0));
            }
            let mut rendered = FixedBuffer::default();
            write!(&mut rendered, "{n}").map_err(|_| m.fail(Error::Internal))?;
            let raw = rendered.as_str();
            let current = raw.split_once('.').map_or(0, |(_, frac)| frac.len());
            let dot = usize::from(p > 0 && current == 0);
            let zeros = p as usize - current;
            let len = raw.len() + dot + zeros;
            let size = text_bytes(len);
            m.finish(blocks(len), size)?;
            let mut text = String::with_capacity(len);
            text.push_str(raw);
            if dot != 0 {
                text.push('.');
            }
            text.extend(std::iter::repeat_n('0', zeros));
            Ok(m.result(Value::text(&text), size))
        }
        _ => Err(m.fail(Error::Internal)),
    }
}

// The same scanner makes a sizing pass and then a writing pass.
fn scan(s: &str, mut ch: impl FnMut(char), mut end: impl FnMut() -> bool) {
    let s = s
        .strip_suffix("\r\n")
        .or_else(|| s.strip_suffix('\n'))
        .or_else(|| s.strip_suffix('\r'))
        .unwrap_or(s);
    let mut state = 0;
    for c in s.chars() {
        match (state, c) {
            (0, ',') | (1, ',') | (3, ',') => {
                if !end() {
                    return;
                }
                state = 0;
            }
            (0, '"') => state = 2,
            (2, '"') => state = 3,
            (3, '"') => {
                ch('"');
                state = 2;
            }
            (2, c) => ch(c),
            (_, c) => {
                ch(c);
                state = 1;
            }
        }
    }
    end();
}
fn csv(s: &str, mut end: impl FnMut(usize) -> bool) {
    let length = std::cell::Cell::new(0usize);
    scan(
        s,
        |c| length.set(length.get().saturating_add(c.len_utf8())),
        || {
            let more = end(length.get());
            length.set(0);
            more
        },
    );
}
fn csv_write(s: &str, mut end: impl FnMut(String)) {
    let field = std::cell::RefCell::new(String::new());
    scan(
        s,
        |c| field.borrow_mut().push(c),
        || {
            end(std::mem::take(&mut *field.borrow_mut()));
            true
        },
    );
}

// Number's plain rendering is at most 31 bytes; this scratch buffer is bounded and never allocates.
struct FixedBuffer {
    bytes: [u8; 64],
    len: usize,
}
impl Default for FixedBuffer {
    fn default() -> Self {
        Self { bytes: [0; 64], len: 0 }
    }
}
impl FixedBuffer {
    fn as_str(&self) -> &str {
        self.bytes
            .get(..self.len)
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .unwrap_or_default()
    }
}
impl std::fmt::Write for FixedBuffer {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        let end = self.len.checked_add(s.len()).ok_or(std::fmt::Error)?;
        self.bytes
            .get_mut(self.len..end)
            .ok_or(std::fmt::Error)?
            .copy_from_slice(s.as_bytes());
        self.len = end;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::LIST_BYTE_VISITS;

    #[test]
    fn slice_output_fuel_failure_skips_the_size_walk() {
        let xs = Value::list(vec![Value::text("text"); 10_000]);
        for end in [None, Some(10_000_u64)] {
            let mut args = vec![xs.clone(), Value::Number(Number::ZERO)];
            if let Some(end) = end {
                args.push(Value::Number(end.into()));
            }
            LIST_BYTE_VISITS.set(0);
            assert_eq!(
                Function::Slice.call_text_order(&args, 10_000, 0),
                Some(Err((Error::OutOfFuel, 10_001)))
            );
            assert_eq!(LIST_BYTE_VISITS.get(), 0);
            assert_eq!(
                Function::Slice.call_text_order(&args, 10_001, 0),
                Some(Err((Error::OutOfMemory, 10_001))),
            );
            assert_eq!(LIST_BYTE_VISITS.get(), 10_000);
        }
    }
}
