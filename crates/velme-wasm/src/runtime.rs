//! The functions every module carries besides its goal's body: the fuel and memory meters, the bump allocator, and
//! the built-ins that walk a `List` or a `Text`, which are emitted code, not host imports (`runtime/31` R-SBX-05,
//! R-SBX-08, D-112). Each mirrors the `velme-builtins` code the interpreter runs and charges the same units in the
//! same order (D-88).

use velme_builtins::TEXT_BLOCK_BYTES;
use velme_builtins::memory::{HEADER_BYTES, NUMBER_BYTES, SLOT_BYTES};
use wasm_encoder::BlockType::Empty;
use wasm_encoder::Instruction as I;

use crate::abi::{
    AREA_ITEM_BYTES, BASE_FRAME_BYTES, BASE_OPEN, BASE_TOP, FRAME_AREA, FRAME_LINK, FRAME_VISITING, Import, LIST_ITEMS,
    LIST_PREFIX, MARSHAL_BYTES, Reason, STACK_BYTES, sort_order, sort_spare,
};
use crate::code::{Assembly, Func, G_FUEL, G_HEAP, G_MEMORY, G_REASON, PAGE_BYTES, V, mem};

pub(crate) mod dates;
pub(crate) mod json;
mod maps;
mod text;

/// A runtime function, in function-index order after the imports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rt {
    /// `(reason: i32)`: sets `velme_reason` and traps.
    Fail,
    /// `()`: charges one fuel unit.
    Tick,
    /// `(fuel: i64)`: charges fuel.
    ChargeFuel,
    /// `(bytes: i64)`: charges memory.
    ChargeMemory,
    /// `(bytes: i64, fuel: i64)`: charges both, or neither.
    Afford,
    /// `(size: i64) -> i32`: fresh memory, 8-aligned.
    Bump,
    /// `(i64, i64) -> i64`: a saturating sum of sizes.
    SatAdd,
    /// `(len: i64) -> i64`: the logical size of a text.
    TextBytes,
    /// `(len: i64) -> i64`: the fuel blocks of a text.
    Blocks,
    /// `(lo, hi, lo, hi) -> (lo, hi)`: `velme.num_add`, its common case inline.
    NumAdd,
    /// `(lo, hi, lo, hi) -> (lo, hi)`: `velme.num_sub`, its common case inline.
    NumSub,
    /// `(lo, hi, lo, hi) -> i32`: `velme.num_cmp`, its common case inline.
    NumCmp,
    /// `(ptr, len, ptr, len) -> i32`: whether two texts are equal.
    TextEq,
    /// `(ptr, len) -> i32`: the characters of a text.
    TextChars,
    /// `(ptr, len, ptr, len) -> (ptr, len)`: `concat`.
    Concat,
    /// `(lo, hi, marshal: i32) -> (ptr, len)`: `to_text`.
    ToText,
    /// `(ptr, len) -> (tag, lo, hi)`: `to_number`, with exact decimal parsing.
    ToNumber,
    /// `(lo, hi, lo, hi) -> (lo, hi)`: `pow`.
    Pow,
    /// `(lo, hi) -> (ptr, len)`: `range`.
    Range,
    /// `(ptr, len) -> (lo, hi)`: `sum`.
    Sum,
    /// `(ptr, len, want: i32) -> (tag, lo, hi)`: `maximum` for `want` 1, `minimum` for -1.
    Extreme,
    /// `(area: i32, n: i32, descending: i32)`: sorts the order of `sort_by` by the keys in a frame's item area.
    Sort,
    /// `(n: i32) -> i32`: pushes the scratch-stack frame of a collection node over `n` items, and gives its address.
    Push,
    /// `(frame: i32)`: pops the top frame, at `frame`.
    Pop,
    /// `(p, end) -> p`: past JSON whitespace.
    Space,
    /// `(p, end, word: i64, len) -> i32`: whether the word `true`, `false` or `null` is next.
    Word,
    /// `(p, end, out, compare) -> (p, len, ok)`: a JSON string, measured, written or compared.
    JsonString,
    /// `(p, end) -> (p, status, lo, hi)`: a JSON number, read exactly.
    JsonNumber,
    /// `(p, end) -> (p, ok)`: a skipped JSON value, validated and charged (D-197).
    Skip,
    /// `(p, end) -> (p, items)`: where a validated JSON value ends, and the items of a list.
    Extent,
    /// `(bytes: i32)`: grows the top frame, within the scratch stack's budget.
    Grow,
    /// `(bytes: i32)`: shrinks the top frame.
    Shrink,
    /// `(count: i64, capped: i32)`: traps with a list past `max_list_size` (D-198, D-233).
    TooLong,
    /// `(ptr, len, out) -> i64`: a text escaped as JSON, measured or written.
    Escape,
    /// `(ptr, len, ptr, len) -> (ptr, len)`: `split`.
    Split,
    /// `(at, n, slot)`: a list's items, read onto `decode`'s stack, put in order.
    Reverse,
    /// `(size: i32) -> i32`: the export `velme_alloc`.
    Alloc,
    /// `(n, row_width) -> frame`: map builder's 64 + (row_width + 8) × n bytes.
    PushMap,
    /// `(a, b, text) -> ordering`: internal canonical-key order, no numeric collation.
    MapCmp,
    /// `(area, n, row_width, text)`: stable merge sort of positions, entirely in the frame.
    MapSort,
    /// `(map, key, stride, text) -> position`: binary search, or -1 when absent.
    MapFind,
    /// (text, length, pattern, length) -> first byte offset, or -1: shared constant-space Two-Way search.
    Search,
    /// (text, length) -> trimmed view: the fixed Text/CSV whitespace set.
    TrimBounds,
    /// Metered trim, charging the result before returning its immutable view.
    Trim,
    /// Metered ASCII lowercase copy.
    Lower,
    /// Metered ASCII uppercase copy.
    Upper,
    /// Metered non-overlapping replacement, counting before output fuel and memory.
    Replace,
    /// Metered byte prefix predicate.
    StartsWith,
    /// Metered byte suffix predicate.
    EndsWith,
    /// Metered Text containment through Search.
    TextContains,
    /// to_text(Text): entry fuel, no allocation.
    TextIdentity,
    /// Metered join of text slots.
    Join,
    /// Shared count/write CSV state machine.
    CsvScan,
    /// Metered CSV scanner, checking list size before output fuel and memory.
    SplitCsv,
    /// Exact decimal parser with the lenient Text/CSV grammar.
    LenientNumber,
    /// Trim and parse a Number without charging result memory.
    ParseNumber,
    /// Clamp an integer list bound, interpreting negatives from the back.
    Bound,
    /// Validate a list index and return its offset, marshalling errors before trapping.
    Index,
    /// Validate and clamp both slice bounds.
    SliceBounds,
    /// Divide a 96-bit magnitude by ten, returning quotient and remainder.
    DivTen,
    /// Round a Number to places with one of the seven literal modes.
    RoundPlaces,
    /// Round half up and pad the plain decimal rendering, metering before writing.
    ToFixed,
    DateInteger,
    DateNumber,
    DateCivil,
    DateDay,
    DateMonthLength,
    DateCheckedDay,
    DateReadDigits,
    DateReadIso,
    DateWriteDigits,
    DateWriteIso,
    DateConstruct,
    DateAddDays,
    DateAddMonths,
    DateAddYears,
    DateMonthsBetween,
}

impl Rt {
    pub(crate) const ALL: [Rt; 77] = [
        Rt::Fail,
        Rt::Tick,
        Rt::ChargeFuel,
        Rt::ChargeMemory,
        Rt::Afford,
        Rt::Bump,
        Rt::SatAdd,
        Rt::TextBytes,
        Rt::Blocks,
        Rt::NumAdd,
        Rt::NumSub,
        Rt::NumCmp,
        Rt::TextEq,
        Rt::TextChars,
        Rt::Concat,
        Rt::ToText,
        Rt::ToNumber,
        Rt::Pow,
        Rt::Range,
        Rt::Sum,
        Rt::Extreme,
        Rt::Sort,
        Rt::Push,
        Rt::Pop,
        Rt::Space,
        Rt::Word,
        Rt::JsonString,
        Rt::JsonNumber,
        Rt::Skip,
        Rt::Extent,
        Rt::Grow,
        Rt::Shrink,
        Rt::TooLong,
        Rt::Escape,
        Rt::Split,
        Rt::Reverse,
        Rt::Alloc,
        Rt::PushMap,
        Rt::MapCmp,
        Rt::MapSort,
        Rt::MapFind,
        Rt::Search,
        Rt::TrimBounds,
        Rt::Trim,
        Rt::Lower,
        Rt::Upper,
        Rt::Replace,
        Rt::StartsWith,
        Rt::EndsWith,
        Rt::TextContains,
        Rt::TextIdentity,
        Rt::Join,
        Rt::CsvScan,
        Rt::SplitCsv,
        Rt::LenientNumber,
        Rt::ParseNumber,
        Rt::Bound,
        Rt::Index,
        Rt::SliceBounds,
        Rt::DivTen,
        Rt::RoundPlaces,
        Rt::ToFixed,
        Rt::DateInteger,
        Rt::DateNumber,
        Rt::DateCivil,
        Rt::DateDay,
        Rt::DateMonthLength,
        Rt::DateCheckedDay,
        Rt::DateReadDigits,
        Rt::DateReadIso,
        Rt::DateWriteDigits,
        Rt::DateWriteIso,
        Rt::DateConstruct,
        Rt::DateAddDays,
        Rt::DateAddMonths,
        Rt::DateAddYears,
        Rt::DateMonthsBetween,
    ];

    /// Its function index.
    pub(crate) fn index(self) -> u32 {
        Import::ALL.len() as u32 + self as u32
    }

    /// The instructions of its body ([`Func::instructions`]).
    #[cfg(test)]
    pub(crate) fn instructions(self) -> u64 {
        self.build().instructions()
    }

    fn build(self) -> Func {
        match self {
            Rt::Fail => fail(),
            Rt::Tick => tick(),
            Rt::ChargeFuel => charge(G_FUEL, Reason::OutOfFuel),
            Rt::ChargeMemory => charge(G_MEMORY, Reason::OutOfMemory),
            Rt::Afford => afford(),
            Rt::Bump => bump(),
            Rt::SatAdd => sat_add(),
            Rt::TextBytes => text_bytes(),
            Rt::Blocks => blocks(),
            Rt::NumAdd => num_sum(Import::NumAdd),
            Rt::NumSub => num_sum(Import::NumSub),
            Rt::NumCmp => num_cmp(),
            Rt::TextEq => text_eq(),
            Rt::TextChars => text_chars(),
            Rt::Concat => concat(),
            Rt::ToText => to_text(),
            Rt::ToNumber => to_number(),
            Rt::Pow => pow(),
            Rt::Range => range(),
            Rt::Sum => sum(),
            Rt::Extreme => extreme(),
            Rt::Sort => maps::sort(false),
            Rt::Push => push(false),
            Rt::PushMap => push(true),
            Rt::MapCmp => maps::compare(),
            Rt::MapSort => maps::sort(true),
            Rt::MapFind => maps::find(),
            Rt::Pop => pop(),
            Rt::Space => json::space(),
            Rt::Word => json::word(),
            Rt::JsonString => json::string(),
            Rt::JsonNumber => json::number(false),
            Rt::Skip => json::skip(),
            Rt::Extent => json::extent(),
            Rt::Grow => json::grow(),
            Rt::Shrink => json::shrink(),
            Rt::TooLong => json::too_long(),
            Rt::Escape => json::escape(),
            Rt::Split => json::split(),
            Rt::Reverse => json::reverse(),
            Rt::Alloc => alloc(),
            Rt::Search => json::search(),
            Rt::TrimBounds => text::trim_bounds(),
            Rt::Trim => text::transform(0),
            Rt::Lower => text::transform(1),
            Rt::Upper => text::transform(2),
            Rt::Replace => text::replace(),
            Rt::StartsWith => text::predicate(0),
            Rt::EndsWith => text::predicate(1),
            Rt::TextContains => text::predicate(2),
            Rt::TextIdentity => text::identity(),
            Rt::Join => text::join(),
            Rt::CsvScan => text::csv_scan(),
            Rt::SplitCsv => text::split_csv(),
            Rt::LenientNumber => json::number(true),
            Rt::ParseNumber => text::parse_number(),
            Rt::Bound => text::bound(),
            Rt::Index => text::index(),
            Rt::SliceBounds => text::slice_bounds(),
            Rt::DivTen => text::div_ten(),
            Rt::RoundPlaces => text::round_places(),
            Rt::ToFixed => text::to_fixed(),
            Rt::DateInteger => dates::integer(),
            Rt::DateNumber => dates::number(),
            Rt::DateCivil => dates::civil(),
            Rt::DateDay => dates::day_number(),
            Rt::DateMonthLength => dates::month_length(),
            Rt::DateCheckedDay => dates::checked_day(),
            Rt::DateReadDigits => dates::read_digits(),
            Rt::DateReadIso => dates::read_iso(),
            Rt::DateWriteDigits => dates::write_digits(),
            Rt::DateWriteIso => dates::write_iso(),
            Rt::DateConstruct => dates::construct(),
            Rt::DateAddDays => dates::shift(dates::Shift::Days),
            Rt::DateAddMonths => dates::shift(dates::Shift::Months),
            Rt::DateAddYears => dates::shift(dates::Shift::Years),
            Rt::DateMonthsBetween => dates::months_between(),
        }
    }
}

/// Defines every runtime function, in index order.
pub(crate) fn define(assembly: &mut Assembly) {
    for rt in Rt::ALL {
        let index = assembly.push(rt.build());
        debug_assert_eq!(index, rt.index());
    }
}

const I32: V = V::I32;
const I64: V = V::I64;

/// An `i64` constant of a size or count.
fn size(n: u64) -> I<'static> {
    I::I64Const(n.cast_signed())
}

/// Traps with `reason`.
fn trap(f: &mut Func, reason: Reason) {
    f.ops([I::I32Const(reason.code()), I::Call(Rt::Fail.index())]);
}

fn fail() -> Func {
    let mut f = Func::new(&[I32], &[]);
    f.ops([I::LocalGet(0), I::GlobalSet(G_REASON), I::Unreachable]);
    f
}

/// Leaves the meter `global` at 0 and traps with `reason`: what was spent is then the limit itself, as the
/// interpreter's `Evaluator::spent` clamps it.
fn exhausted(f: &mut Func, global: u32, reason: Reason) {
    f.ops([I::I64Const(0), I::GlobalSet(global)]);
    trap(f, reason);
}

/// `Evaluator::charge(1)`.
fn tick() -> Func {
    let mut f = Func::new(&[], &[]);
    f.ops([I::GlobalGet(G_FUEL), I::I64Eqz, I::If(Empty)]);
    exhausted(&mut f, G_FUEL, Reason::OutOfFuel);
    f.ops([
        I::End,
        I::GlobalGet(G_FUEL),
        I::I64Const(1),
        I::I64Sub,
        I::GlobalSet(G_FUEL),
    ]);
    f
}

/// `Evaluator::charge` and `Evaluator::allocate`: spending more than is left is the failure, and the meter counts
/// down, so nothing saturates or wraps: a total that would pass `u64::MAX` fails, as the interpreter's does.
fn charge(global: u32, reason: Reason) -> Func {
    let mut f = Func::new(&[I64], &[]);
    f.ops([I::LocalGet(0), I::GlobalGet(global), I::I64GtU, I::If(Empty)]);
    exhausted(&mut f, global, reason);
    f.ops([
        I::End,
        I::GlobalGet(global),
        I::LocalGet(0),
        I::I64Sub,
        I::GlobalSet(global),
    ]);
    f
}

/// The `afford` of `Function::call`: the result's bytes are checked first, then the fuel, and only a call that can
/// pay for both is charged either (D-88).
fn afford() -> Func {
    let mut f = Func::new(&[I64, I64], &[]);
    f.ops([I::LocalGet(0), I::GlobalGet(G_MEMORY), I::I64GtU, I::If(Empty)]);
    exhausted(&mut f, G_MEMORY, Reason::OutOfMemory);
    f.ops([I::End, I::LocalGet(1), I::GlobalGet(G_FUEL), I::I64GtU, I::If(Empty)]);
    exhausted(&mut f, G_FUEL, Reason::OutOfFuel);
    f.ops([
        I::End,
        I::GlobalGet(G_MEMORY),
        I::LocalGet(0),
        I::I64Sub,
        I::GlobalSet(G_MEMORY),
    ]);
    f.ops([I::GlobalGet(G_FUEL), I::LocalGet(1), I::I64Sub, I::GlobalSet(G_FUEL)]);
    f
}

/// The bump allocator (R-SBX-03): nothing is freed, and fresh memory is zero. It grows the memory as it goes, and a
/// refusal is the host's backstop (R-SBX-12).
fn bump() -> Func {
    let mut f = Func::new(&[I64], &[I32]);
    let end = f.local(I64);
    // Nothing a run may allocate is near 4 GiB; refusing here keeps the sums below from wrapping.
    f.ops([
        I::LocalGet(0),
        I::I64Const(i64::from(u32::MAX)),
        I::I64GtU,
        I::If(Empty),
    ]);
    trap(&mut f, Reason::GrowRefused);
    f.op(I::End);
    f.ops([I::GlobalGet(G_HEAP), I::I64ExtendI32U]);
    f.ops([I::LocalGet(0), I::I64Const(7), I::I64Add, I::I64Const(-8), I::I64And]);
    f.ops([I::I64Add, I::LocalSet(end)]);
    let pages = PAGE_BYTES.cast_signed();
    f.ops([
        I::LocalGet(end),
        I::MemorySize(0),
        I::I64ExtendI32U,
        I::I64Const(pages),
        I::I64Mul,
    ]);
    f.ops([I::I64GtU, I::If(Empty)]);
    f.ops([
        I::LocalGet(end),
        I::MemorySize(0),
        I::I64ExtendI32U,
        I::I64Const(pages),
        I::I64Mul,
    ]);
    f.ops([
        I::I64Sub,
        I::I64Const(pages - 1),
        I::I64Add,
        I::I64Const(pages),
        I::I64DivU,
    ]);
    f.ops([I::I32WrapI64, I::MemoryGrow(0), I::I32Const(-1), I::I32Eq, I::If(Empty)]);
    trap(&mut f, Reason::GrowRefused);
    f.ops([I::End, I::End]);
    f.ops([
        I::GlobalGet(G_HEAP),
        I::LocalGet(end),
        I::I32WrapI64,
        I::GlobalSet(G_HEAP),
    ]);
    f
}

/// `u64::saturating_add`, as `velme_builtins::memory` sums sizes.
fn sat_add() -> Func {
    let mut f = Func::new(&[I64, I64], &[I64]);
    let total = f.local(I64);
    f.ops([I::LocalGet(0), I::LocalGet(1), I::I64Add, I::LocalSet(total)]);
    f.ops([I::I64Const(-1), I::LocalGet(total)]);
    f.ops([I::LocalGet(total), I::LocalGet(0), I::I64LtU, I::Select]);
    f
}

/// The bits of a `Number` slot's `hi` that are neither its sign nor its scale: magnitude bits 64..95, and bits
/// 40..62, which a canonical slot leaves 0 (D-113). Either set leaves the common case.
const NOT_SIGN_OR_SCALE: i64 = !(i64::MIN | SCALE);

/// The bits of a `Number` slot's `hi` that hold the scale (D-113).
const SCALE: i64 = 0xFF << 32;

/// Pushes whether the two numbers `(0, 1)` and `(2, 3)` are the common case of [`num_sum`] and [`num_cmp`]: one
/// scale, and magnitudes below `2^bits`, so each is its signed `lo` exactly (D-113, D-126).
fn common_case(f: &mut Func, bits: i64) {
    f.ops([
        I::LocalGet(1),
        I::LocalGet(3),
        I::I64Or,
        I::I64Const(NOT_SIGN_OR_SCALE),
        I::I64And,
    ]);
    f.ops([
        I::LocalGet(1),
        I::LocalGet(3),
        I::I64Xor,
        I::I64Const(SCALE),
        I::I64And,
        I::I64Or,
    ]);
    f.ops([
        I::LocalGet(0),
        I::LocalGet(2),
        I::I64Or,
        I::I64Const(bits),
        I::I64ShrU,
        I::I64Or,
        I::I64Eqz,
    ]);
}

/// Pushes the coefficient of the number `(lo, hi)` of the common case as an `i64`, negated if `negate`.
fn coefficient(f: &mut Func, lo: u32, hi: u32, negate: bool) {
    f.ops([I::I64Const(0), I::LocalGet(lo), I::I64Sub, I::LocalGet(lo)]);
    f.ops([I::LocalGet(hi), I::I64Const(0), I::I64LtS]);
    if negate {
        f.op(I::I32Eqz);
    }
    f.op(I::Select);
}

/// `velme.num_add` or `velme.num_sub` (`import`), with the common case here (D-126): one scale and magnitudes
/// below 2^62, so the exact sum is an `i64` below 2^63 in magnitude, which fits and needs no rounding (R-TYP-04).
/// Only a sum at a scale above 0 that ends in a zero would need normalizing (D-113), and it goes to the import,
/// as everything else does. The import runs the interpreter's `velme-builtins` code, so either way the bits are the
/// interpreter's, and only the import can fail (R-SBX-06).
fn num_sum(import: Import) -> Func {
    let mut f = Func::new(&[I64, I64, I64, I64], &[I64, I64]);
    let (sum, sign, magnitude, scale) = (f.local(I64), f.local(I64), f.local(I64), f.local(I64));
    common_case(&mut f, 62);
    f.op(I::If(Empty));
    coefficient(&mut f, 0, 1, false);
    coefficient(&mut f, 2, 3, import == Import::NumSub);
    f.ops([
        I::I64Add,
        I::LocalTee(sum),
        I::I64Const(63),
        I::I64ShrS,
        I::LocalSet(sign),
    ]);
    f.ops([
        I::LocalGet(sum),
        I::LocalGet(sign),
        I::I64Xor,
        I::LocalGet(sign),
        I::I64Sub,
        I::LocalSet(magnitude),
    ]);
    f.ops([
        I::LocalGet(1),
        I::I64Const(SCALE),
        I::I64And,
        I::LocalTee(scale),
        I::I64Eqz,
    ]);
    f.ops([
        I::LocalGet(magnitude),
        I::I64Const(10),
        I::I64RemU,
        I::I64Const(0),
        I::I64Ne,
        I::I32Or,
    ]);
    f.ops([I::If(Empty), I::LocalGet(magnitude), I::LocalGet(scale)]);
    // The sign bit of `hi` is the sum's own, and 0 has none (R-TYP-06).
    f.ops([I::LocalGet(sum), I::I64Const(i64::MIN), I::I64And, I::I64Or, I::Return]);
    f.ops([I::End, I::End]);
    f.ops([
        I::LocalGet(0),
        I::LocalGet(1),
        I::LocalGet(2),
        I::LocalGet(3),
        I::Call(import.index()),
    ]);
    f
}

/// `velme.num_cmp`, exactly -1, 0 or 1 (D-119), with the common case here (D-126): one scale and magnitudes below
/// 2^63, where a value's one canonical form (D-113) makes the order that of the signed coefficients.
fn num_cmp() -> Func {
    let mut f = Func::new(&[I64, I64, I64, I64], &[I32]);
    let (a, b) = (f.local(I64), f.local(I64));
    common_case(&mut f, 63);
    f.op(I::If(Empty));
    coefficient(&mut f, 0, 1, false);
    f.op(I::LocalSet(a));
    coefficient(&mut f, 2, 3, false);
    f.op(I::LocalSet(b));
    f.ops([
        I::LocalGet(a),
        I::LocalGet(b),
        I::I64GtS,
        I::LocalGet(a),
        I::LocalGet(b),
        I::I64LtS,
        I::I32Sub,
    ]);
    f.ops([I::Return, I::End]);
    f.ops([
        I::LocalGet(0),
        I::LocalGet(1),
        I::LocalGet(2),
        I::LocalGet(3),
        I::Call(Import::NumCmp.index()),
    ]);
    f
}

/// `velme_builtins::memory::text_bytes`.
fn text_bytes() -> Func {
    let mut f = Func::new(&[I64], &[I64]);
    f.ops([
        I::LocalGet(0),
        size(SLOT_BYTES - 1),
        I::I64Add,
        size(SLOT_BYTES),
        I::I64DivU,
    ]);
    f.ops([size(SLOT_BYTES), I::I64Mul, size(HEADER_BYTES), I::I64Add]);
    f
}

/// The `blocks` of `velme_builtins`: ⌈bytes/64⌉ (D-52).
fn blocks() -> Func {
    let mut f = Func::new(&[I64], &[I64]);
    f.ops([
        I::LocalGet(0),
        size(TEXT_BLOCK_BYTES - 1),
        I::I64Add,
        size(TEXT_BLOCK_BYTES),
        I::I64DivU,
    ]);
    f
}

/// Opens `block { loop {` and leaves when `i >= n`: inside, `br 0` is the next turn and `br 1` the way out.
pub(super) fn open_loop(f: &mut Func, i: u32, n: u32) {
    f.ops([I::Block(Empty), I::Loop(Empty)]);
    f.ops([I::LocalGet(i), I::LocalGet(n), I::I32GeU, I::BrIf(1)]);
}

/// Adds 1 to `i` and closes what [`open_loop`] opened.
pub(super) fn close_loop(f: &mut Func, i: u32) {
    f.ops([I::LocalGet(i), I::I32Const(1), I::I32Add, I::LocalSet(i)]);
    f.ops([I::Br(0), I::End, I::End]);
}

/// The text arm of `equal` in `velme_builtins`: texts of different lengths differ before any byte is compared, and
/// equal lengths cost their blocks before the bytes are (D-83).
fn text_eq() -> Func {
    let mut f = Func::new(&[I32, I32, I32, I32], &[I32]);
    let i = f.local(I32);
    f.ops([
        I::LocalGet(1),
        I::LocalGet(3),
        I::I32Ne,
        I::If(Empty),
        I::I32Const(0),
        I::Return,
        I::End,
    ]);
    f.ops([I::LocalGet(1), I::I64ExtendI32U, I::Call(Rt::Blocks.index())]);
    f.ops([I::Call(Rt::ChargeFuel.index()), I::I32Const(0), I::LocalSet(i)]);
    open_loop(&mut f, i, 1);
    f.ops([I::LocalGet(0), I::LocalGet(i), I::I32Add, I::I32Load8U(mem(0, 0))]);
    f.ops([I::LocalGet(2), I::LocalGet(i), I::I32Add, I::I32Load8U(mem(0, 0))]);
    f.ops([I::I32Ne, I::If(Empty), I::I32Const(0), I::Return, I::End]);
    close_loop(&mut f, i);
    f.op(I::I32Const(1));
    f
}

/// `str::chars().count()`: every byte of valid UTF-8 that isn't a continuation byte starts a character.
fn text_chars() -> Func {
    let mut f = Func::new(&[I32, I32], &[I32]);
    let (i, count) = (f.local(I32), f.local(I32));
    f.ops([I::I32Const(0), I::LocalSet(i), I::I32Const(0), I::LocalSet(count)]);
    open_loop(&mut f, i, 1);
    f.ops([I::LocalGet(0), I::LocalGet(i), I::I32Add, I::I32Load8U(mem(0, 0))]);
    f.ops([I::I32Const(0xC0), I::I32And, I::I32Const(0x80), I::I32Ne]);
    f.ops([I::LocalGet(count), I::I32Add, I::LocalSet(count)]);
    close_loop(&mut f, i);
    f.op(I::LocalGet(count));
    f
}

/// `Function::Concat`.
fn concat() -> Func {
    let mut f = Func::new(&[I32, I32, I32, I32], &[I32, I32]);
    let (total, at) = (f.local(I64), f.local(I32));
    f.ops([
        I::LocalGet(1),
        I::I64ExtendI32U,
        I::LocalGet(3),
        I::I64ExtendI32U,
        I::I64Add,
    ]);
    f.op(I::LocalSet(total));
    f.ops([I::LocalGet(total), I::Call(Rt::TextBytes.index())]);
    f.ops([
        I::LocalGet(total),
        I::Call(Rt::Blocks.index()),
        I::Call(Rt::Afford.index()),
    ]);
    f.ops([I::LocalGet(total), I::Call(Rt::Bump.index()), I::LocalSet(at)]);
    f.ops([I::LocalGet(at), I::LocalGet(0), I::LocalGet(1), COPY]);
    f.ops([
        I::LocalGet(at),
        I::LocalGet(1),
        I::I32Add,
        I::LocalGet(2),
        I::LocalGet(3),
        COPY,
    ]);
    f.ops([I::LocalGet(at), I::LocalGet(total), I::I32WrapI64]);
    f
}

/// `memory.copy` within the one memory (bulk memory, R-SBX-07).
pub(crate) const COPY: I<'static> = I::MemoryCopy { src_mem: 0, dst_mem: 0 };

/// `Function::ToNumber`: validate the text, trim fractional zeros, then accumulate three 32-bit limbs exactly.
fn to_number() -> Func {
    let mut f = Func::new(&[I32, I32], &[I32, I64, I64]);
    let (i, start, frac, end, dot, negative, c) = (
        f.local(I32),
        f.local(I32),
        f.local(I32),
        f.local(I32),
        f.local(I32),
        f.local(I32),
        f.local(I32),
    );
    let (a, b, high, carry, lo, hi) = (
        f.local(I64),
        f.local(I64),
        f.local(I64),
        f.local(I64),
        f.local(I64),
        f.local(I64),
    );
    f.ops([
        I::LocalGet(1),
        I::I64ExtendI32U,
        I::Call(Rt::Blocks.index()),
        I::Call(Rt::ChargeFuel.index()),
    ]);
    f.ops([I::LocalGet(1), I::I32Eqz, I::If(Empty)]);
    invalid_number(&mut f);
    f.op(I::End);
    f.ops([
        I::LocalGet(0),
        I::I32Load8U(mem(0, 0)),
        I::I32Const(45),
        I::I32Eq,
        I::LocalTee(negative),
        I::LocalSet(start),
    ]);
    f.ops([I::LocalGet(start), I::LocalSet(i), I::LocalGet(1), I::LocalSet(frac)]);
    f.ops([I::LocalGet(start), I::LocalGet(1), I::I32Eq, I::If(Empty)]);
    invalid_number(&mut f);
    f.op(I::End);
    f.ops([
        I::Block(Empty),
        I::Loop(Empty),
        I::LocalGet(i),
        I::LocalGet(1),
        I::I32GeU,
        I::BrIf(1),
    ]);
    f.ops([
        I::LocalGet(0),
        I::LocalGet(i),
        I::I32Add,
        I::I32Load8U(mem(0, 0)),
        I::LocalTee(c),
        I::I32Const(46),
        I::I32Eq,
        I::If(Empty),
    ]);
    f.ops([
        I::LocalGet(dot),
        I::LocalGet(i),
        I::LocalGet(start),
        I::I32Eq,
        I::I32Or,
        I::LocalGet(i),
        I::I32Const(1),
        I::I32Add,
        I::LocalGet(1),
        I::I32Eq,
        I::I32Or,
        I::If(Empty),
    ]);
    invalid_number(&mut f);
    f.ops([
        I::End,
        I::I32Const(1),
        I::LocalSet(dot),
        I::LocalGet(i),
        I::I32Const(1),
        I::I32Add,
        I::LocalSet(frac),
        I::Else,
    ]);
    f.ops([
        I::LocalGet(c),
        I::I32Const(48),
        I::I32Sub,
        I::I32Const(9),
        I::I32GtU,
        I::If(Empty),
    ]);
    invalid_number(&mut f);
    f.ops([
        I::End,
        I::End,
        I::LocalGet(i),
        I::I32Const(1),
        I::I32Add,
        I::LocalSet(i),
        I::Br(0),
        I::End,
        I::End,
    ]);
    f.ops([
        I::LocalGet(1),
        I::LocalGet(frac),
        I::I32Sub,
        I::I32Const(28),
        I::I32GtU,
        I::If(Empty),
    ]);
    invalid_number(&mut f);
    f.ops([I::End, I::LocalGet(1), I::LocalSet(end)]);
    f.ops([
        I::Block(Empty),
        I::Loop(Empty),
        I::LocalGet(end),
        I::LocalGet(frac),
        I::I32LeU,
        I::BrIf(1),
    ]);
    f.ops([
        I::LocalGet(0),
        I::LocalGet(end),
        I::I32Add,
        I::I32Const(1),
        I::I32Sub,
        I::I32Load8U(mem(0, 0)),
        I::I32Const(48),
        I::I32Ne,
        I::BrIf(1),
    ]);
    f.ops([
        I::LocalGet(end),
        I::I32Const(1),
        I::I32Sub,
        I::LocalSet(end),
        I::Br(0),
        I::End,
        I::End,
    ]);
    f.ops([
        I::LocalGet(start),
        I::LocalSet(i),
        I::Block(Empty),
        I::Loop(Empty),
        I::LocalGet(i),
        I::LocalGet(end),
        I::I32GeU,
        I::BrIf(1),
    ]);
    f.ops([
        I::LocalGet(0),
        I::LocalGet(i),
        I::I32Add,
        I::I32Load8U(mem(0, 0)),
        I::LocalTee(c),
        I::I32Const(46),
        I::I32Ne,
        I::If(Empty),
    ]);
    f.ops([
        I::LocalGet(a),
        I::I64Const(10),
        I::I64Mul,
        I::LocalGet(c),
        I::I32Const(48),
        I::I32Sub,
        I::I64ExtendI32U,
        I::I64Add,
        I::LocalTee(carry),
        I::I64Const(0xffff_ffff),
        I::I64And,
        I::LocalSet(a),
    ]);
    f.ops([
        I::LocalGet(b),
        I::I64Const(10),
        I::I64Mul,
        I::LocalGet(carry),
        I::I64Const(32),
        I::I64ShrU,
        I::I64Add,
        I::LocalTee(carry),
        I::I64Const(0xffff_ffff),
        I::I64And,
        I::LocalSet(b),
    ]);
    f.ops([
        I::LocalGet(high),
        I::I64Const(10),
        I::I64Mul,
        I::LocalGet(carry),
        I::I64Const(32),
        I::I64ShrU,
        I::I64Add,
        I::LocalTee(high),
        I::I64Const(32),
        I::I64ShrU,
        I::I64Eqz,
        I::I32Eqz,
        I::If(Empty),
    ]);
    invalid_number(&mut f);
    f.ops([
        I::End,
        I::End,
        I::LocalGet(i),
        I::I32Const(1),
        I::I32Add,
        I::LocalSet(i),
        I::Br(0),
        I::End,
        I::End,
    ]);
    f.ops([
        I::LocalGet(a),
        I::LocalGet(b),
        I::I64Const(32),
        I::I64Shl,
        I::I64Or,
        I::LocalSet(lo),
    ]);
    f.ops([
        I::LocalGet(high),
        I::LocalGet(end),
        I::LocalGet(frac),
        I::I32Sub,
        I::I64ExtendI32U,
        I::I64Const(32),
        I::I64Shl,
        I::I64Or,
        I::LocalSet(hi),
    ]);
    f.ops([
        I::LocalGet(negative),
        I::LocalGet(lo),
        I::LocalGet(high),
        I::I64Or,
        I::I64Eqz,
        I::I32Eqz,
        I::I32And,
        I::If(Empty),
        I::LocalGet(hi),
        I::I64Const(i64::MIN),
        I::I64Or,
        I::LocalSet(hi),
        I::End,
    ]);
    f.ops([I::I32Const(1), I::LocalGet(lo), I::LocalGet(hi)]);
    f
}

fn invalid_number(f: &mut Func) {
    f.ops([I::I32Const(0), I::I64Const(0), I::I64Const(0), I::Return]);
}

/// `Function::ToText`: the host writes the text; its memory is charged, then its fuel, as `Evaluator::settle` does.
fn to_text() -> Func {
    let mut f = Func::new(&[I64, I64, I32], &[I32, I32]);
    let (len, at) = (f.local(I32), f.local(I32));
    f.ops([
        I::LocalGet(0),
        I::LocalGet(1),
        I::LocalGet(2),
        I::Call(Import::ToText.index()),
    ]);
    f.ops([
        I::LocalTee(len),
        I::I32Const(MARSHAL_BYTES.cast_signed()),
        I::I32GtU,
        I::If(Empty),
    ]);
    trap(&mut f, Reason::Internal);
    f.op(I::End);
    f.ops([I::LocalGet(len), I::I64ExtendI32U, I::Call(Rt::TextBytes.index())]);
    f.op(I::Call(Rt::ChargeMemory.index()));
    f.ops([I::LocalGet(len), I::I64ExtendI32U, I::Call(Rt::Blocks.index())]);
    f.op(I::Call(Rt::ChargeFuel.index()));
    f.ops([
        I::LocalGet(len),
        I::I64ExtendI32U,
        I::Call(Rt::Bump.index()),
        I::LocalSet(at),
    ]);
    f.ops([I::LocalGet(at), I::LocalGet(2), I::LocalGet(len), COPY]);
    f.ops([I::LocalGet(at), I::LocalGet(len)]);
    f
}

/// `Function::Pow`: the host computes `x^n`; variable fuel (bit length of |n|) is charged after, matching interpreter (D-168).
fn pow() -> Func {
    let mut f = Func::new(&[I64, I64, I64, I64], &[I64, I64]);
    let (r_lo, r_hi) = (f.local(I64), f.local(I64));
    f.ops([
        I::LocalGet(0),
        I::LocalGet(1),
        I::LocalGet(2),
        I::LocalGet(3),
        I::Call(Import::Pow.index()),
    ]);
    f.ops([I::LocalSet(r_hi), I::LocalSet(r_lo)]);
    // Extra fuel beyond the 1 unit already charged for the node: bit length of |lo_n|.
    // For |n| <= 1000, |n| is in lo_n; 64 - clz(lo_n) is 0 for 0, 1 for 1, 10 for 1000.
    f.ops([
        I::I64Const(64),
        I::LocalGet(2),
        I::I64Clz,
        I::I64Sub,
        I::Call(Rt::ChargeFuel.index()),
    ]);
    f.ops([I::LocalGet(r_lo), I::LocalGet(r_hi)]);
    f
}

/// `Function::Range`: the host checks the count, which may fail (R-RUN-04: a size error wins), and the list is
/// filled here.
fn range() -> Func {
    let mut f = Func::new(&[I64, I64], &[I32, I32]);
    let (len, at, i, bytes) = (f.local(I32), f.local(I32), f.local(I32), f.local(I64));
    f.ops([I::LocalGet(0), I::LocalGet(1), I::Call(Import::RangeLen.index())]);
    f.ops([
        I::LocalTee(len),
        I::I32Const(LIST_ITEMS.cast_signed()),
        I::I32GtU,
        I::If(Empty),
    ]);
    trap(&mut f, Reason::Internal);
    f.op(I::End);
    // `number_list_bytes`.
    f.ops([I::LocalGet(len), I::I64ExtendI32U, size(NUMBER_BYTES), I::I64Mul]);
    f.ops([size(HEADER_BYTES), I::I64Add, I::LocalSet(bytes)]);
    f.ops([
        I::LocalGet(bytes),
        I::LocalGet(len),
        I::I64ExtendI32U,
        I::Call(Rt::Afford.index()),
    ]);
    f.ops([I::LocalGet(len), I::I64ExtendI32U, I::I64Const(16), I::I64Mul]);
    f.ops([
        size(u64::from(LIST_PREFIX)),
        I::I64Add,
        I::Call(Rt::Bump.index()),
        I::LocalSet(at),
    ]);
    f.ops([I::LocalGet(at), I::LocalGet(bytes), I::I64Store(mem(0, 3))]);
    f.ops([
        I::LocalGet(at),
        I::I32Const(LIST_PREFIX.cast_signed()),
        I::I32Add,
        I::LocalSet(at),
    ]);
    f.ops([I::I32Const(0), I::LocalSet(i)]);
    open_loop(&mut f, i, len);
    // An integer below 2^64 is its own `lo`, with `hi` 0 (D-113).
    f.ops([I::LocalGet(at), I::LocalGet(i), I::I32Const(16), I::I32Mul, I::I32Add]);
    f.ops([I::LocalGet(i), I::I64ExtendI32U, I::I64Store(mem(0, 3))]);
    f.ops([I::LocalGet(at), I::LocalGet(i), I::I32Const(16), I::I32Mul, I::I32Add]);
    f.ops([I::I64Const(0), I::I64Store(mem(8, 3))]);
    close_loop(&mut f, i);
    f.ops([I::LocalGet(at), I::LocalGet(len)]);
    f
}

/// Pushes the `Number` in the slot at `at + 16 * i`.
fn number_at(f: &mut Func, at: u32, i: u32) {
    for offset in [0, 8] {
        f.ops([I::LocalGet(at), I::LocalGet(i), I::I32Const(16), I::I32Mul, I::I32Add]);
        f.op(I::I64Load(mem(offset, 3)));
    }
}

/// `Function::Sum`: left to right from 0, and an overflow wins over the fuel, which is charged after.
fn sum() -> Func {
    let mut f = Func::new(&[I32, I32], &[I64, I64]);
    let (i, lo, hi) = (f.local(I32), f.local(I64), f.local(I64));
    f.ops([
        I::I32Const(0),
        I::LocalSet(i),
        I::I64Const(0),
        I::LocalSet(lo),
        I::I64Const(0),
        I::LocalSet(hi),
    ]);
    open_loop(&mut f, i, 1);
    f.ops([I::LocalGet(lo), I::LocalGet(hi)]);
    number_at(&mut f, 0, i);
    f.ops([I::Call(Rt::NumAdd.index()), I::LocalSet(hi), I::LocalSet(lo)]);
    close_loop(&mut f, i);
    f.ops([I::LocalGet(1), I::I64ExtendI32U, I::Call(Rt::ChargeFuel.index())]);
    f.ops([I::LocalGet(lo), I::LocalGet(hi)]);
    f
}

/// `Function::Maximum` and `Function::Minimum`: nothing can fail, so the fuel is charged before the work it pays for.
/// `want` is what `num_cmp` gives for an item that replaces the best so far: exactly 1 or -1 (D-119).
fn extreme() -> Func {
    let mut f = Func::new(&[I32, I32, I32], &[I32, I64, I64]);
    let (i, lo, hi) = (f.local(I32), f.local(I64), f.local(I64));
    f.ops([I::LocalGet(1), I::I64ExtendI32U, I::Call(Rt::ChargeFuel.index())]);
    f.ops([I::LocalGet(1), I::I32Eqz, I::If(Empty)]);
    f.ops([I::I32Const(0), I::I64Const(0), I::I64Const(0), I::Return, I::End]);
    f.ops([I::I32Const(0), I::LocalSet(i)]);
    number_at(&mut f, 0, i);
    f.ops([I::LocalSet(hi), I::LocalSet(lo), I::I32Const(1), I::LocalSet(i)]);
    open_loop(&mut f, i, 1);
    number_at(&mut f, 0, i);
    f.ops([I::LocalGet(lo), I::LocalGet(hi), I::Call(Rt::NumCmp.index())]);
    f.ops([I::LocalGet(2), I::I32Eq, I::If(Empty)]);
    number_at(&mut f, 0, i);
    f.ops([I::LocalSet(hi), I::LocalSet(lo), I::End]);
    close_loop(&mut f, i);
    f.ops([I::I32Const(1), I::LocalGet(lo), I::LocalGet(hi)]);
    f
}

/// The order of `velme_builtins::sort_order`: a stable bottom-up merge sort of the indexes `0..n` by their keys,
/// which are at the start of the collection area. It compares at most `n·⌈log2 n⌉` times, within what `sort_by`
/// has paid (D-52). Equal keys keep their input order, `descending` too (R-BLT-11, D-59).
/// `Scratch::push` of `Scratch::frame(n)` (`runtime/30` R-RUN-39, R-SBX-19): past `SCRATCH_STACK_BYTES` it traps
/// with [`Reason::ScratchFull`] and pushes nothing. Otherwise the frame starts where the open frames end, its visiting
/// index 0 and its link the top frame, and becomes the top frame.
fn push(map: bool) -> Func {
    let n = 0;
    let mut f = Func::new(if map { &[I32, I32] } else { &[I32] }, &[I32]);
    let (open, end, frame) = (f.local(I32), f.local(I64), f.local(I32));
    f.ops([I::I32Const(0), I::I32Load(mem(BASE_OPEN, 2)), I::LocalTee(open)]);
    f.ops([I::I64ExtendI32U, I::LocalGet(n), I::I64ExtendI32U]);
    if map {
        f.ops([I::LocalGet(1), I::I64ExtendI32U, I::I64Const(8), I::I64Add]);
    } else {
        f.op(size(u64::from(AREA_ITEM_BYTES)));
    }
    f.ops([I::I64Mul, I::I64Add]);
    f.ops([size(u64::from(FRAME_AREA)), I::I64Add, I::LocalTee(end)]);
    f.ops([size(u64::from(STACK_BYTES)), I::I64GtU, I::If(Empty)]);
    trap(&mut f, Reason::ScratchFull);
    f.op(I::End);
    f.ops([
        I::LocalGet(open),
        I::I32Const(BASE_FRAME_BYTES.cast_signed()),
        I::I32Add,
        I::LocalSet(frame),
    ]);
    f.ops([I::LocalGet(frame), I::I32Const(0), I::I32Store(mem(FRAME_VISITING, 2))]);
    f.ops([
        I::LocalGet(frame),
        I::I32Const(0),
        I::I32Load(mem(BASE_TOP, 2)),
        I::I32Store(mem(FRAME_LINK, 2)),
    ]);
    f.ops([I::I32Const(0), I::LocalGet(frame), I::I32Store(mem(BASE_TOP, 2))]);
    f.ops([
        I::I32Const(0),
        I::LocalGet(end),
        I::I32WrapI64,
        I::I32Store(mem(BASE_OPEN, 2)),
    ]);
    f.op(I::LocalGet(frame));
    f
}

/// `Scratch::pop` of the top frame, at `frame`: the open frames end where it started, and the one below is the top.
fn pop() -> Func {
    let frame = 0;
    let mut f = Func::new(&[I32], &[]);
    f.ops([
        I::I32Const(0),
        I::LocalGet(frame),
        I::I32Const(BASE_FRAME_BYTES.cast_signed()),
        I::I32Sub,
    ]);
    f.op(I::I32Store(mem(BASE_OPEN, 2)));
    f.ops([
        I::I32Const(0),
        I::LocalGet(frame),
        I::I32Load(mem(FRAME_LINK, 2)),
        I::I32Store(mem(BASE_TOP, 2)),
    ]);
    f
}

/// `velme_alloc` (R-SBX-03): uncharged, since the inputs are the caller's (D-53).
fn alloc() -> Func {
    let mut f = Func::new(&[I32], &[I32]);
    f.ops([I::LocalGet(0), I::I64ExtendI32U, I::Call(Rt::Bump.index())]);
    f
}
