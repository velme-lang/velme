//! The value built-ins of `language/14` §2 in pure Rust, with their fuel costs (D-52), shared by the interpreter and
//! the WASM backend's host imports (D-36), and the ordering half of `sort_by` (§4, D-59).

use std::ops::Range;
use velme_diagnostics::Code;

use crate::limits::MAX_LIST_SIZE;
use crate::memory::{charged_bytes, number_list_bytes, text_bytes};
use crate::{Number, Value};

/// Why an operation has no value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// `VL0602 ArithmeticError`: division by zero, overflow, or an argument outside what a built-in accepts
    /// (R-TYP-05, R-BLT-05). `op` names the operation and its operands, completing "tried to …" (`reference/90`).
    Arithmetic {
        /// What was attempted: `divide 1 by 0`.
        op: ArithmeticOp,
    },
    /// `VL0606 SizeLimitExceeded`: a list longer than `max_list_size` (R-TYP-24).
    ListTooLong {
        /// The length asked for.
        length: Number,
    },
    /// `VL0606`: `split`, `split_csv` or `json_items` stopped counting at the first item past the cap (D-233,
    /// R-BLT-48).
    ListCountCapped {
        /// The most items allowed.
        max: u64,
    },
    /// `VL0604 MemoryLimitExceeded`: the call's result would take more memory than the invocation has left, so it
    /// stopped before allocating it (`runtime/30` R-RUN-04, §7.1, D-88).
    OutOfMemory,
    /// `VL0607 InternalError`: arguments that don't match the built-in's signature, which the validator rules out.
    Internal,
    /// `VL0601 BudgetExceeded`: the call would cost more than the fuel it was given, so it stopped before finishing
    /// the work (`runtime/30` R-RUN-04, D-83). Only a call that can't otherwise fail stops early, so a failure while
    /// computing still wins over fuel.
    OutOfFuel,
}

/// An arithmetic operation with the positions of its operand values in the diagnostic text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArithmeticOp {
    text: String,
    operands: Vec<Range<usize>>,
}

impl ArithmeticOp {
    /// Describe the rounding operation, with its two operands.
    pub fn round(value: impl ToString, places: impl ToString) -> Self {
        Self::with_operands([("round ", value.to_string()), (" to ", places.to_string())], " places")
    }

    /// Describe a list index and length for an out-of-range access.
    pub fn list_index(index: Number, length: impl ToString) -> Self {
        Self::with_operands(
            [
                ("list index ", index.to_string()),
                (" is out of range for a list of ", length.to_string()),
            ],
            " items",
        )
    }

    /// Build the operation from the fixed text before each operand and the fixed suffix.
    pub fn with_operands<const N: usize>(parts: [(&str, String); N], suffix: &str) -> Self {
        let mut text = String::new();
        let mut operands = Vec::with_capacity(N);
        for (prefix, operand) in parts {
            text.push_str(prefix);
            let start = text.len();
            text.push_str(&operand);
            operands.push(start..text.len());
        }
        text.push_str(suffix);
        Self { text, operands }
    }

    /// The original wording, including any operands.
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// Operand ranges, in display order.
    pub fn operands(&self) -> &[Range<usize>] {
        &self.operands
    }
}

impl From<String> for ArithmeticOp {
    fn from(text: String) -> Self {
        Self {
            text,
            operands: Vec::new(),
        }
    }
}

impl From<&str> for ArithmeticOp {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

impl std::fmt::Display for ArithmeticOp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

impl Error {
    pub(crate) fn arithmetic(op: impl Into<ArithmeticOp>) -> Error {
        Error::Arithmetic { op: op.into() }
    }

    /// `split` by an empty separator: the one failure the WASM host words for emitted `split` too (D-198).
    pub fn empty_separator() -> Error {
        Error::arithmetic("split text by an empty separator".to_owned())
    }

    /// The diagnostic code this error is reported with.
    pub fn code(&self) -> Code {
        match self {
            Error::Arithmetic { .. } => Code::ArithmeticError,
            Error::ListTooLong { .. } | Error::ListCountCapped { .. } => Code::SizeLimitExceeded,
            Error::Internal => Code::InternalError,
            Error::OutOfFuel => Code::BudgetExceeded,
            Error::OutOfMemory => Code::MemoryLimitExceeded,
        }
    }
}

/// A value built-in's result and what the call costs in Velme fuel: the catalog cost, which already counts the call
/// node's own unit but not its argument nodes (`runtime/30` R-RUN-04, D-52), and the bytes its result allocates
/// (§7.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    /// The result.
    pub value: Value,
    /// The fuel the call costs.
    pub fuel: u64,
    /// The bytes the result takes.
    pub bytes: u64,
}

/// A value built-in (`language/14` §2); collection primitives (§4) take lambdas, so the backend drives them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Function {
    /// `length`
    Length,
    /// `is_empty`
    IsEmpty,
    /// `maximum`
    Maximum,
    /// `minimum`
    Minimum,
    /// `sum`
    Sum,
    /// `contains`
    Contains,
    /// Map `get`, with or without a default.
    Get,
    /// Map `keys`.
    Keys,
    /// Map `values`.
    Values,
    /// Map `entries`.
    Entries,
    /// `abs`
    Abs,
    /// `floor`
    Floor,
    /// `ceil`
    Ceil,
    /// `round`
    Round,
    /// `clamp`
    Clamp,
    /// `pow`
    Pow,
    /// `concat`
    Concat,
    /// `to_text`
    ToText,
    /// Fixed-whitespace trim.
    Trim,
    /// ASCII lowercase.
    Lower,
    /// ASCII uppercase.
    Upper,
    /// Nonoverlapping text replacement.
    Replace,
    /// Text prefix predicate.
    StartsWith,
    /// Text suffix predicate.
    EndsWith,
    /// Join a list of texts.
    Join,
    /// Parse a CSV record.
    SplitCsv,
    /// Parse a lenient decimal.
    ParseNumber,
    /// Index a list.
    At,
    /// Slice a list.
    Slice,
    /// Format a fixed decimal.
    ToFixed,
    /// `range`
    Range,
    /// `random`
    Random,
    /// `split`
    Split,
    /// `to_number`
    ToNumber,
    /// `header`
    Header,
    /// Construct a calendar day.
    Date,
    /// Parse a date, with an optional pattern.
    ParseDate,
    /// Format a date with a pattern.
    FormatDate,
    /// Shift by whole days.
    AddDays,
    /// Shift by whole calendar months.
    AddMonths,
    /// Shift by whole calendar years.
    AddYears,
    /// Count signed days.
    DaysBetween,
    /// Count signed whole calendar months.
    MonthsBetween,
    /// Count signed whole calendar years.
    YearsBetween,
    /// Monday-based weekday.
    Weekday,
    /// Last day of the month.
    EndOfMonth,
    /// `encode_json`: its rendering is the canonical encoder's, which lives with the IR's JSON (`velme-ir`), so a back
    /// end calls that and [`Function::call`] never sees this one.
    EncodeJson,
    /// Array elements as exact JSON text (R-BLT-48).
    JsonItems,
    /// One object field as exact JSON text (R-BLT-48).
    JsonField,
}

impl Function {
    /// Whether this call needs a literal pattern and must name each field once (R-BLT-39).
    pub fn date_pattern(self, arity: usize) -> Option<bool> {
        match (self, arity) {
            (Self::ParseDate, 2) => Some(true),
            (Self::FormatDate, 2) => Some(false),
            _ => None,
        }
    }

    /// Calls a Text/CSV overload using its staged fuel order, returning the fuel reached on failure.
    pub fn call_text_order(self, args: &[Value], fuel: u64, memory: u64) -> Option<Result<Output, (Error, u64)>> {
        self.call_text_order_before_write(args, fuel, memory, &mut |_, _| true)
    }
    /// As `call_text_order`, settling output fuel and memory before constructing an allocated result.
    pub fn call_text_order_before_write(
        self,
        args: &[Value],
        fuel: u64,
        memory: u64,
        before_write: &mut dyn FnMut(u64, u64) -> bool,
    ) -> Option<Result<Output, (Error, u64)>> {
        crate::text::is_new(self, args).then(|| {
            crate::text::call(self, args, fuel, memory, before_write).map_err(|stopped| (stopped.error, stopped.fuel))
        })
    }
    /// Entry charge for calls using the Text/CSV order, before their scan begins.
    pub fn text_entry_fuel(self, args: &[Value]) -> Option<u64> {
        crate::text::is_new(self, args).then(|| crate::text::entry(self, args))
    }
    /// Calls the built-in on `args`, which the validator has checked against its signature, with at most `fuel` fuel
    /// to spend, its own unit included, and `memory` bytes to allocate. A call whose cost follows from its arguments'
    /// sizes alone (`length` of a text, `contains`, `concat`, `range`) stops before doing work it can't pay for: with
    /// [`Error::OutOfMemory`] if its result would take more than `memory`, else with [`Error::OutOfFuel`] if its
    /// fuel would pass `fuel` (D-88); a failure it can raise still wins over both. Any other returns its cost and
    /// the bytes of its result, which may pass either budget, for the caller to charge.
    pub fn call(self, args: &[Value], fuel: u64, memory: u64) -> Result<Output, Error> {
        self.call_value(args, fuel, memory, &mut 1)
    }

    /// Calls the builtin and reports fuel spent before a non-exhaustion error for shared replay metering (R-CLI-35).
    #[cold]
    #[inline(never)]
    pub fn call_measured(self, args: &[Value], fuel: u64, memory: u64) -> Result<Output, (Error, u64)> {
        let mut spent = 1;
        self.call_value(args, fuel, memory, &mut spent)
            .map_err(|error| (error, spent))
    }

    fn call_value(self, args: &[Value], fuel: u64, memory: u64, spent: &mut u64) -> Result<Output, Error> {
        if let Some(result) = self.call_text_order(args, fuel, memory) {
            return result.map_err(|(error, fuel)| {
                *spent = fuel;
                error
            });
        }
        use Value::{Boolean, List, Nothing, Text};
        let n = |len: usize| u64::try_from(len).unwrap_or(u64::MAX);
        // Allocating the result is part of computing it, so memory is checked before the rest of the fuel.
        let afford = |bytes: u64, cost: u64| {
            if bytes > memory {
                Err(Error::OutOfMemory)
            } else if cost > fuel {
                Err(Error::OutOfFuel)
            } else {
                Ok(cost)
            }
        };
        let (value, cost) = match (self, args) {
            (Function::Length, [Value::Map(map)]) => (Number::from(n(map.entries().len())).into(), 1),
            (Function::Contains, [Value::Map(map), key]) => {
                let cost = afford(0, map_lookup_fuel(map.entries().len(), key)?)?;
                *spent = cost;
                (Boolean(map.get(key)?.is_some()), cost)
            }
            (Function::Get, [Value::Map(map), key]) | (Function::Get, [Value::Map(map), key, _]) => {
                let cost = afford(0, map_lookup_fuel(map.entries().len(), key)?)?;
                *spent = cost;
                let value = map
                    .get(key)?
                    .cloned()
                    .unwrap_or_else(|| args.get(2).cloned().unwrap_or(Nothing));
                // A lookup shares its result, so it allocates and charges no memory (R-BLT-18).
                return Ok(Output {
                    value,
                    fuel: cost,
                    bytes: 0,
                });
            }
            (Function::Keys | Function::Values | Function::Entries, [Value::Map(map)]) => {
                let entries = map.entries();
                let bytes = entries.iter().fold(crate::memory::HEADER_BYTES, |bytes, entry| {
                    bytes.saturating_add(match self {
                        Function::Keys => crate::memory::slot_bytes(&entry.key, false),
                        Function::Values => crate::memory::slot_bytes(&entry.value, map.optional_values()),
                        _ => entry.bytes(),
                    })
                });
                *spent = 1 + n(entries.len());
                let cost = afford(bytes, *spent)?;
                let items = entries
                    .iter()
                    .map(|entry| match self {
                        Function::Keys => entry.key.clone(),
                        Function::Values => entry.value.clone(),
                        _ => Value::Entry(entry.clone()),
                    })
                    .collect();
                (
                    Value::list_of(items, self == Function::Values && map.optional_values()),
                    cost,
                )
            }
            (Function::Length, [List(items)]) => (Number::from(n(items.len())).into(), 1),
            (Function::Length, [Text(text)]) => {
                let cost = afford(0, 1 + blocks(text.len()))?;
                (Number::from(n(text.chars().count())).into(), cost)
            }
            (Function::IsEmpty, [value]) => {
                let empty = match value {
                    Nothing => true,
                    List(items) => items.is_empty(),
                    Text(text) => text.is_empty(),
                    _ => false,
                };
                (Boolean(empty), 1)
            }
            (Function::Maximum | Function::Minimum, [List(items)]) if matches!(items.first(), Some(Value::Date(_))) => {
                let dates = items.iter().map(|item| match item {
                    Value::Date(date) => Ok(*date),
                    _ => Err(Error::Internal),
                });
                let value = dates
                    .reduce(|a, b| {
                        let (a, b) = (a?, b?);
                        Ok(if self == Function::Minimum { a.min(b) } else { a.max(b) })
                    })
                    .transpose()
                    .inspect_err(|_| *spent = 1 + n(items.len()))?
                    .map_or(Nothing, Value::Date);
                (value, 1 + n(items.len()))
            }
            (Function::Maximum, [List(items)]) => {
                (optional(numbers(items, spent)?.into_iter().max()), 1 + n(items.len()))
            }
            (Function::Minimum, [List(items)]) => {
                (optional(numbers(items, spent)?.into_iter().min()), 1 + n(items.len()))
            }
            (Function::Sum, [List(items)]) => {
                // Strictly left to right from 0, so a rounding step lands where the program says (R-TYP-04).
                let total = numbers(items, spent)?
                    .into_iter()
                    .try_fold(Number::ZERO, Number::checked_add)
                    // The numeric list has already been scanned, even if an early addition fails.
                    .inspect_err(|_| *spent = 1 + n(items.len()))?;
                (total.into(), 1 + n(items.len()))
            }
            // Each item scanned costs what `item == wanted` would: its unit, and the pairs it visits (D-83).
            (Function::Contains, [List(items), wanted]) => {
                let mut meter = Meter { spent: 0, budget: fuel };
                meter.charge(1)?;
                let mut found = false;
                for item in items.iter() {
                    meter.charge(1)?;
                    if equal(item, wanted, composite(item) || composite(wanted), &mut meter)? {
                        found = true;
                        break;
                    }
                }
                (Boolean(found), meter.spent)
            }
            (Function::Abs, [Value::Number(x)]) => (x.abs().into(), 1),
            (Function::Floor, [Value::Number(x)]) => (x.floor().into(), 1),
            (Function::Ceil, [Value::Number(x)]) => (x.ceil().into(), 1),
            (Function::Round, [Value::Number(x)]) => (x.round().into(), 1),
            (Function::Clamp, [Value::Number(x), Value::Number(low), Value::Number(high)]) => {
                if low > high {
                    return Err(Error::arithmetic(ArithmeticOp::with_operands(
                        [
                            ("clamp ", x.to_string()),
                            (" between ", low.to_string()),
                            (" and ", high.to_string()),
                        ],
                        "",
                    )));
                }
                ((*x).clamp(*low, *high).into(), 1)
            }
            (Function::Pow, [Value::Number(x), Value::Number(n)]) => {
                let result = x.pow_measured(*n, spent)?;
                (result.into(), Number::pow_fuel(*n))
            }
            (Function::Concat, [Text(a), Text(b)]) => {
                let length = a.len().saturating_add(b.len());
                let cost = afford(text_bytes(length), 1 + blocks(length))?;
                (Text(format!("{a}{b}").into()), cost)
            }
            (Function::Date, [Value::Number(y), Value::Number(m), Value::Number(d)]) => {
                (Value::Date(crate::date::construct(*y, *m, *d)?), 1)
            }
            (Function::AddDays | Function::AddMonths | Function::AddYears, [Value::Date(date), Value::Number(n)]) => {
                (Value::Date(crate::date::shift(self, *date, *n)?), 1)
            }
            (
                Function::DaysBetween | Function::MonthsBetween | Function::YearsBetween,
                [Value::Date(a), Value::Date(b)],
            ) => (Value::Number(crate::date::between(self, *a, *b)), 1),
            (Function::Weekday, [Value::Date(date)]) => {
                (Number::from(i64::from((date.day_number() + 3).rem_euclid(7))).into(), 1)
            }
            (Function::EndOfMonth, [Value::Date(date)]) => (Value::Date(date.end_of_month()), 1),
            (Function::ToText, [Value::Number(x)]) => {
                let text = x.to_string();
                let cost = 1 + blocks(text.len());
                (Text(text.into()), cost)
            }
            // The count is checked first, so a size error wins over memory and fuel (R-RUN-04).
            (Function::Range, [Value::Number(count)]) => {
                let length = range_length(*count)?;
                let cost = afford(number_list_bytes(length), 1u64.saturating_add(length))?;
                (Value::list((0..length).map(|i| Number::from(i).into()).collect()), cost)
            }
            (Function::Random, [Value::Number(seed), Value::Number(index)]) => (random(*seed, *index)?.into(), 1),
            (Function::Split, [Text(text), Text(sep)]) => {
                if sep.is_empty() {
                    return Err(Error::empty_separator());
                }
                let (count, scanned) = text
                    .match_indices(sep.as_ref())
                    .take(usize::try_from(MAX_LIST_SIZE).unwrap_or(usize::MAX))
                    .enumerate()
                    .last()
                    .map_or((1, 0), |(index, (start, _))| (2 + n(index), start + sep.len()));
                let scan_cost = |bytes: usize| {
                    1u64.saturating_add(blocks(bytes.saturating_mul(sep.len().max(1))))
                        .saturating_add(count)
                };
                if count > MAX_LIST_SIZE {
                    *spent = scan_cost(scanned);
                    return Err(Error::ListCountCapped { max: MAX_LIST_SIZE });
                }
                let cost = scan_cost(text.len());
                let bytes = text
                    .split(sep.as_ref())
                    .fold(16u64, |total, part| total.saturating_add(text_bytes(part.len())));
                *spent = cost;
                afford(bytes, cost)?;
                let items = text.split(sep.as_ref()).map(|part| Text(part.into())).collect();
                (Value::list(items), cost)
            }
            (Function::ToNumber, [Text(text)]) => {
                let raw = text.strip_prefix('-').unwrap_or(text);
                let (int, frac) = raw.split_once('.').map_or((raw, None), |(a, b)| (a, Some(b)));
                let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
                let result = if digits(int) && frac.is_none_or(|f| f.len() <= 28 && digits(f)) {
                    let int = int.trim_start_matches('0');
                    let int = if int.is_empty() { "0" } else { int };
                    let sign = if text.starts_with('-') { "-" } else { "" };
                    let normalized = frac.map_or_else(|| format!("{sign}{int}"), |f| format!("{sign}{int}.{f}"));
                    Number::parse(&normalized)
                } else {
                    None
                };
                (optional(result), 1 + blocks(text.len()))
            }
            // The first header named `name` lowercased (R-BLT-17). Each header scanned costs what comparing its name to
            // `name` costs (D-83): its unit, and the text blocks if the two have the same byte length.
            (Function::Header, [Value::Record(response), Text(name)]) => {
                let wanted = name.to_ascii_lowercase();
                let mut meter = Meter { spent: 0, budget: fuel };
                meter.charge(1 + blocks(name.len()))?;
                *spent = meter.spent;
                let Some(List(headers)) = response.get("headers") else {
                    return Err(Error::Internal);
                };
                let mut found = Value::Nothing;
                for header in headers.iter() {
                    let Value::Record(header) = header else {
                        return Err(Error::Internal);
                    };
                    let (Some(Text(have)), Some(value)) = (header.get("name"), header.get("value")) else {
                        return Err(Error::Internal);
                    };
                    meter.charge(1)?;
                    if have.len() == wanted.len() {
                        meter.charge(blocks(have.len()))?;
                    }
                    *spent = meter.spent;
                    if **have == *wanted {
                        found = value.clone();
                        break;
                    }
                }
                (found, meter.spent)
            }
            _ => return Err(Error::Internal),
        };
        let bytes = charged_bytes(&value);
        Ok(Output {
            value,
            fuel: cost,
            bytes,
        })
    }
}

/// The numbers of a `List<Number>`.
fn numbers(items: &[Value], spent: &mut u64) -> Result<Vec<Number>, Error> {
    items
        .iter()
        .enumerate()
        .map(|(index, item)| match item {
            Value::Number(x) => Ok(*x),
            _ => {
                *spent = u64::try_from(index).unwrap_or(u64::MAX).saturating_add(2);
                Err(Error::Internal)
            }
        })
        .collect()
}

fn optional(x: Option<Number>) -> Value {
    x.map_or(Value::Nothing, Value::Number)
}

/// The bytes of text one fuel unit pays for (D-52).
pub const TEXT_BLOCK_BYTES: u64 = 64;

/// ⌈bytes / 64⌉, the size unit of text built-ins (D-52). `concat`'s inputs together are exactly its output.
fn blocks(bytes: usize) -> u64 {
    u64::try_from(bytes).unwrap_or(u64::MAX).div_ceil(TEXT_BLOCK_BYTES)
}

/// The length of `range(count)`: `count` integer-valued and `≥ 0`, else `VL0602`; above `max_list_size`, `VL0606`.
/// The WASM host's `velme.range_len` is this check (`runtime/31` §5).
pub fn range_length(count: Number) -> Result<u64, Error> {
    if !count.is_integer() || count < Number::ZERO {
        return Err(Error::arithmetic(ArithmeticOp::with_operands(
            [("make a list of ", count.to_string())],
            " numbers with range",
        )));
    }
    count
        .to_i64()
        .map(i64::unsigned_abs)
        .filter(|n| *n <= MAX_LIST_SIZE)
        .ok_or(Error::ListTooLong { length: count })
}

/// What `a == b` costs beyond its node's own unit, as the output's fuel, and whether they are equal (`runtime/30`
/// R-RUN-04, D-83): when either side is a `List` or `Record`, 1 per pair of values visited, lists and records
/// included, up to the first difference (lists of different lengths differ once their pair is visited); and
/// ⌈bytes/64⌉ per pair of texts of the same byte length compared, at the top or inside, so two empty texts cost
/// nothing more. Every pair visited is paid for, so the work never outgrows the fuel: values share their parts, and a
/// comparison can visit far more pairs than the values take bytes. It stops with [`Error::OutOfFuel`] once its cost
/// passes `budget` instead of finishing.
pub fn equals(a: &Value, b: &Value, budget: u64) -> Result<Output, Error> {
    let mut meter = Meter { spent: 0, budget };
    let equal = equal(a, b, composite(a) || composite(b), &mut meter)?;
    Ok(Output {
        value: Value::Boolean(equal),
        fuel: meter.spent,
        bytes: 0,
    })
}

/// Weight of a map key for lookup and builder fuel (D-214).
pub fn map_key_weight(key: &Value) -> Result<u64, Error> {
    match key {
        Value::Number(_) | Value::Date(_) => Ok(1),
        Value::Text(text) => Ok(1 + blocks(text.len())),
        _ => Err(Error::Internal),
    }
}

/// L(n) = ceil(log2(n + 1)), used by map readers and builders (D-214).
pub fn map_levels(len: usize) -> u64 {
    u64::from(usize::BITS - len.leading_zeros())
}

fn map_lookup_fuel(len: usize, key: &Value) -> Result<u64, Error> {
    let weight = map_key_weight(key)?;
    Ok(1 + map_levels(len) * weight)
}

/// Fuel spent so far against a budget.
struct Meter {
    spent: u64,
    budget: u64,
}

impl Meter {
    fn charge(&mut self, fuel: u64) -> Result<(), Error> {
        self.spent = self.spent.saturating_add(fuel);
        if self.spent > self.budget {
            return Err(Error::OutOfFuel);
        }
        Ok(())
    }
}

fn composite(value: &Value) -> bool {
    matches!(value, Value::List(_) | Value::Record(_) | Value::Entry(_))
}

/// Structural equality (R-TYP-20, D-61), charging `meter` 1 for each pair of values visited if `pairs`.
fn equal(a: &Value, b: &Value, pairs: bool, meter: &mut Meter) -> Result<bool, Error> {
    if pairs {
        meter.charge(1)?;
    }
    match (a, b) {
        (Value::List(a), Value::List(b)) => {
            if a.len() != b.len() {
                return Ok(false);
            }
            for (a, b) in a.iter().zip(b.iter()) {
                if !equal(a, b, true, meter)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        (Value::Entry(a), Value::Entry(b)) => {
            Ok(equal(&a.key, &b.key, true, meter)? && equal(&a.value, &b.value, true, meter)?)
        }
        (Value::Record(a), Value::Record(b)) => {
            if a.name != b.name || a.fields.len() != b.fields.len() {
                return Ok(false);
            }
            for ((_, a), (_, b)) in a.fields.iter().zip(&b.fields) {
                if !equal(a, b, true, meter)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        _ => {
            // Texts of different byte lengths differ before any byte is compared.
            if let (Value::Text(x), Value::Text(y)) = (a, b)
                && x.len() == y.len()
            {
                meter.charge(blocks(x.len()))?;
            }
            Ok(a == b)
        }
    }
}

/// SplitMix64's increment (R-BLT-04).
const GOLDEN: u64 = 0x9E37_79B9_7F4A_7C15;

/// SplitMix64's output function (R-BLT-04).
fn mix(z: u64) -> u64 {
    let z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    let z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// `random(seed, index)`: the `(index + 1)`-th SplitMix64 output for `seed`, as an exact number in `[0, 1)` with 18
/// decimal places (R-BLT-04, D-22). A pure function of its arguments: no clock or entropy (INV-4).
fn random(seed: Number, index: Number) -> Result<Number, Error> {
    let s = seed.to_i64().ok_or_else(|| {
        Error::arithmetic(ArithmeticOp::with_operands(
            [("use ", seed.to_string())],
            " as a random seed (a whole number from -2^63 to 2^63 - 1)",
        ))
    })?;
    let i = index.to_i64().filter(|i| *i >= 0).ok_or_else(|| {
        Error::arithmetic(ArithmeticOp::with_operands(
            [("use ", index.to_string())],
            " as a random index (a whole number from 0 to 2^63 - 1)",
        ))
    })?;
    let z = s
        .cast_unsigned()
        .wrapping_add(i.cast_unsigned().wrapping_add(1).wrapping_mul(GOLDEN));
    let r = (u128::from(mix(z)) * 1_000_000_000_000_000_000) >> 64;
    // r < 10^18, so r × 10^-18 is exact.
    Number::from_scaled(r, 18).ok_or(Error::Internal)
}

/// The order `sort_by` puts elements in, given their keys in list order: stable, and `descending` keeps equal keys
/// in input order too (R-BLT-11, D-59). Returns element indexes.
pub fn sort_order(keys: &[Number], descending: bool) -> Vec<usize> {
    let mut order: Vec<usize> = (0..keys.len()).collect();
    order.sort_by(|&a, &b| {
        let (a, b) = (keys.get(a), keys.get(b));
        if descending { b.cmp(&a) } else { a.cmp(&b) }
    });
    order
}

/// What `sort_by` over `n` elements costs apart from its key lambda's body: `1 + n·⌈log2(n+1)⌉`, plus 1 per key
/// evaluation (`language/14` §4, D-52). A fixed formula, never counted comparisons.
pub fn sort_by_fuel(n: u64) -> u64 {
    let log = u64::from(u64::BITS - n.leading_zeros());
    1u64.saturating_add(n.saturating_mul(log)).saturating_add(n)
}

#[cfg(test)]
mod tests {
    use super::mix;

    #[test]
    fn ac_blt_01_mix_matches_the_reference_vectors() {
        // (seed, index, mix(z)) from R-BLT-06; `random` itself is checked in `tests/builtins.rs`.
        for (seed, index, want) in [
            (0i64, 0u64, 0xe220_a839_7b1d_cdaf_u64),
            (0, 1, 0x6e78_9e6a_a1b9_65f4),
            (42, 0, 0xbdd7_3226_2feb_6e95),
            (42, 7, 0xccf6_35ee_9e9e_2fa4),
            (-1, 0, 0xe4d9_7177_1b65_2c20),
        ] {
            let z = seed
                .cast_unsigned()
                .wrapping_add((index + 1).wrapping_mul(super::GOLDEN));
            assert_eq!(mix(z), want, "random({seed}, {index})");
        }
    }
}
