//! The runtime functions that read and write JSON text and split text (`runtime/31` R-SBX-08, D-184, D-197, D-198):
//! emitted code with internal scan metering only. Each mirrors `velme-interp`'s `eval/decode.rs` or
//! `velme-builtins`' `Function::call`, byte for byte, and charges what it does in the same order.

use velme_builtins::memory::HEADER_BYTES;
use wasm_encoder::BlockType::{self, Empty};
use wasm_encoder::{Instruction as I, ValType};

use super::{COPY, I32, I64, Rt, size, trap};
use crate::abi::{
    BASE_FRAME_BYTES, BASE_OPEN, BASE_TOP, FRAME_MARSHAL, Import, LIST_ITEMS, LIST_PREFIX, Reason, STACK_BYTES,
};
use crate::code::{Func, mem};

const ONE_I32: BlockType = BlockType::Result(ValType::I32);

/// Pushes the byte at `p`, or 256 at `end`, so no load reads past the text.
fn peek(f: &mut Func, p: u32, end: u32) {
    f.ops([I::LocalGet(p), I::LocalGet(end), I::I32LtU, I::If(ONE_I32)]);
    f.ops([
        I::LocalGet(p),
        I::I32Load8U(mem(0, 0)),
        I::Else,
        I::I32Const(256),
        I::End,
    ]);
}

/// `local += n`.
fn add(f: &mut Func, local: u32, n: i32) {
    f.ops([I::LocalGet(local), I::I32Const(n), I::I32Add, I::LocalSet(local)]);
}

/// Pushes whether the `i32` in `c` is an ASCII digit.
fn is_digit(f: &mut Func, c: u32) {
    f.ops([I::LocalGet(c), I::I32Const(48), I::I32Sub, I::I32Const(10), I::I32LtU]);
}

/// Moves `p` past the digits there.
fn digits(f: &mut Func, p: u32, end: u32, c: u32) {
    f.ops([I::Block(Empty), I::Loop(Empty)]);
    peek(f, p, end);
    f.op(I::LocalSet(c));
    is_digit(f, c);
    f.ops([I::I32Eqz, I::BrIf(1)]);
    add(f, p, 1);
    f.ops([I::Br(0), I::End, I::End]);
}

/// `Reader::skip_space`: `(p, end) -> p` past spaces, tabs, newlines and carriage returns.
pub(super) fn space() -> Func {
    let (p, end) = (0, 1);
    let mut f = Func::new(&[I32, I32], &[I32]);
    let c = f.local(I32);
    f.ops([I::Block(Empty), I::Loop(Empty)]);
    peek(&mut f, p, end);
    f.op(I::LocalSet(c));
    f.ops([
        I::LocalGet(c),
        I::I32Const(32),
        I::I32Eq,
        I::LocalGet(c),
        I::I32Const(9),
        I::I32Eq,
        I::I32Or,
    ]);
    f.ops([I::LocalGet(c), I::I32Const(10), I::I32Eq, I::I32Or]);
    f.ops([
        I::LocalGet(c),
        I::I32Const(13),
        I::I32Eq,
        I::I32Or,
        I::I32Eqz,
        I::BrIf(1),
    ]);
    add(&mut f, p, 1);
    f.ops([I::Br(0), I::End, I::End, I::LocalGet(p)]);
    f
}

/// The words of `Reader::keyword`, as the bytes [`word`] takes.
pub(crate) const TRUE: (i64, i32) = (i64::from_le_bytes(*b"true\0\0\0\0"), 4);
pub(crate) const FALSE: (i64, i32) = (i64::from_le_bytes(*b"false\0\0\0"), 5);
pub(crate) const NULL: (i64, i32) = (i64::from_le_bytes(*b"null\0\0\0\0"), 4);

/// `Reader::keyword`: `(p, end, word, len) -> i32`, whether the `len` bytes of `word`, low byte first, are next.
pub(super) fn word() -> Func {
    let (p, end, word, len) = (0, 1, 2, 3);
    let mut f = Func::new(&[I32, I32, I64, I32], &[I32]);
    let j = f.local(I32);
    f.ops([I::LocalGet(end), I::LocalGet(p), I::I32Sub, I::LocalGet(len), I::I32LtU]);
    f.ops([I::If(Empty), I::I32Const(0), I::Return, I::End]);
    f.ops([I::I32Const(0), I::LocalSet(j), I::Block(Empty), I::Loop(Empty)]);
    f.ops([I::LocalGet(j), I::LocalGet(len), I::I32GeU, I::BrIf(1)]);
    f.ops([I::LocalGet(p), I::LocalGet(j), I::I32Add, I::I32Load8U(mem(0, 0))]);
    f.ops([
        I::LocalGet(word),
        I::LocalGet(j),
        I::I64ExtendI32U,
        I::I64Const(8),
        I::I64Mul,
        I::I64ShrU,
    ]);
    f.ops([I::I32WrapI64, I::I32Const(255), I::I32And, I::I32Ne]);
    f.ops([I::If(Empty), I::I32Const(0), I::Return, I::End]);
    add(&mut f, j, 1);
    f.ops([I::Br(0), I::End, I::End, I::I32Const(1)]);
    f
}

/// The four hex digits of a `\u` escape at `p` into `target`, `p` past them (`Reader::hex4`); `fail` otherwise.
fn hex4(f: &mut Func, (p, end): (u32, u32), (target, c, v, j): (u32, u32, u32, u32), fail: fn(&mut Func)) {
    f.ops([
        I::LocalGet(end),
        I::LocalGet(p),
        I::I32Sub,
        I::I32Const(4),
        I::I32LtU,
        I::If(Empty),
    ]);
    fail(f);
    f.op(I::End);
    f.ops([I::I32Const(0), I::LocalSet(target), I::I32Const(0), I::LocalSet(j)]);
    f.ops([
        I::Block(Empty),
        I::Loop(Empty),
        I::LocalGet(j),
        I::I32Const(4),
        I::I32GeU,
        I::BrIf(1),
    ]);
    f.ops([
        I::LocalGet(p),
        I::LocalGet(j),
        I::I32Add,
        I::I32Load8U(mem(0, 0)),
        I::LocalSet(c),
    ]);
    f.ops([
        I::LocalGet(c),
        I::I32Const(48),
        I::I32Sub,
        I::LocalTee(v),
        I::I32Const(9),
        I::I32GtU,
    ]);
    f.ops([
        I::If(Empty),
        I::LocalGet(c),
        I::I32Const(32),
        I::I32Or,
        I::I32Const(97),
        I::I32Sub,
    ]);
    f.ops([I::LocalTee(v), I::I32Const(5), I::I32GtU, I::If(Empty)]);
    fail(f);
    f.ops([
        I::End,
        I::LocalGet(v),
        I::I32Const(10),
        I::I32Add,
        I::LocalSet(v),
        I::End,
    ]);
    f.ops([
        I::LocalGet(target),
        I::I32Const(4),
        I::I32Shl,
        I::LocalGet(v),
        I::I32Or,
        I::LocalSet(target),
    ]);
    add(f, j, 1);
    f.ops([I::Br(0), I::End, I::End]);
    add(f, p, 4);
}

/// Pushes the UTF-8 continuation byte of `cp >> shift`, moved to byte `at` of a packed `i32`.
fn continuation(f: &mut Func, cp: u32, shift: i32, at: i32) {
    f.ops([
        I::LocalGet(cp),
        I::I32Const(shift),
        I::I32ShrU,
        I::I32Const(0x3F),
        I::I32And,
    ]);
    f.ops([I::I32Const(0x80), I::I32Or, I::I32Const(8 * at), I::I32Shl]);
}

/// The UTF-8 bytes of the code point `cp`: `n` of them in `packed`, the first in its low byte.
fn utf8(f: &mut Func, cp: u32, n: u32, packed: u32) {
    let lead = |f: &mut Func, mark: i32, shift: i32| {
        f.ops([
            I::LocalGet(cp),
            I::I32Const(shift),
            I::I32ShrU,
            I::I32Const(mark),
            I::I32Or,
        ]);
    };
    f.ops([I::LocalGet(cp), I::I32Const(0x80), I::I32LtU, I::If(Empty)]);
    f.ops([
        I::I32Const(1),
        I::LocalSet(n),
        I::LocalGet(cp),
        I::LocalSet(packed),
        I::Else,
    ]);
    f.ops([
        I::LocalGet(cp),
        I::I32Const(0x800),
        I::I32LtU,
        I::If(Empty),
        I::I32Const(2),
        I::LocalSet(n),
    ]);
    lead(f, 0xC0, 6);
    continuation(f, cp, 0, 1);
    f.ops([I::I32Or, I::LocalSet(packed), I::Else]);
    f.ops([
        I::LocalGet(cp),
        I::I32Const(0x1_0000),
        I::I32LtU,
        I::If(Empty),
        I::I32Const(3),
        I::LocalSet(n),
    ]);
    lead(f, 0xE0, 12);
    continuation(f, cp, 6, 1);
    f.op(I::I32Or);
    continuation(f, cp, 0, 2);
    f.ops([I::I32Or, I::LocalSet(packed), I::Else, I::I32Const(4), I::LocalSet(n)]);
    lead(f, 0xF0, 18);
    continuation(f, cp, 12, 1);
    f.op(I::I32Or);
    continuation(f, cp, 6, 2);
    f.op(I::I32Or);
    continuation(f, cp, 0, 3);
    f.ops([I::I32Or, I::LocalSet(packed), I::End, I::End, I::End]);
}

/// The FNV-1a offset basis and prime, 32-bit: the hash [`Rt::JsonString`] gives of a string's bytes in mode
/// [`HASH`], which `decode` dispatches a member name on (`fnv1a` is the emitter's).
pub(crate) const FNV_BASIS: u32 = 0x811C_9DC5;
pub(crate) const FNV_PRIME: u32 = 0x0100_0193;

/// [`Rt::JsonString`]'s modes: the string's bytes written at `out`, or only measured when `out` is 0; compared with
/// those at `out`; or hashed.
pub(crate) const WRITE: i32 = 0;
pub(crate) const COMPARE: i32 = 1;
pub(crate) const HASH: i32 = 2;

/// The FNV-1a hash of `bytes`, as [`Rt::JsonString`] computes it in mode [`HASH`].
pub(crate) fn fnv1a(bytes: &[u8]) -> i32 {
    let hash = bytes
        .iter()
        .fold(FNV_BASIS, |h, b| (h ^ u32::from(*b)).wrapping_mul(FNV_PRIME));
    hash.cast_signed()
}

/// `Reader::string`: `(p, end, out, mode) -> (p, len, ok, hash)`. Reads the JSON string at `p`, its escapes read,
/// and gives where it ends and its length; `ok` is 0 for an unterminated string, a raw control character, a bad
/// escape or a lone surrogate (`language/11` §10). In mode [`WRITE`] it writes the string's bytes at `out` unless
/// `out` is 0; in [`COMPARE`] it compares them with those at `out`, and `ok` is 0 at the first that differs; in
/// [`HASH`] `hash` is their [`fnv1a`], and 0 otherwise. A run of bytes that are neither a quote, a backslash nor a
/// control character is passed over in a tight loop, then copied or compared at once.
pub(super) fn string() -> Func {
    let (p, end, out, mode) = (0, 1, 2, 3);
    let mut f = Func::new(&[I32, I32, I32, I32], &[I32, I32, I32, I32]);
    let [c, k, cp, low, n, packed, j, v] = [(); 8].map(|()| f.local(I32));
    let [start, hash] = [(); 2].map(|()| f.local(I32));
    fn fail(f: &mut Func) {
        f.ops([
            I::LocalGet(0),
            I::I32Const(0),
            I::I32Const(0),
            I::I32Const(0),
            I::Return,
        ]);
    }
    let mix = |f: &mut Func, byte: u32| {
        f.ops([I::LocalGet(hash), I::LocalGet(byte), I::I32Xor]);
        f.ops([I::I32Const(FNV_PRIME.cast_signed()), I::I32Mul, I::LocalSet(hash)]);
    };
    peek(&mut f, p, end);
    f.ops([I::I32Const(34), I::I32Ne, I::If(Empty)]);
    fail(&mut f);
    f.op(I::End);
    add(&mut f, p, 1);
    f.ops([I::I32Const(FNV_BASIS.cast_signed()), I::LocalSet(hash)]);
    f.ops([I::I32Const(0), I::LocalSet(k), I::Loop(Empty)]);
    // The run of plain bytes from here, if one starts here, one loop per mode so a byte costs only its own.
    peek(&mut f, p, end);
    f.ops([I::LocalTee(c), I::I32Const(32), I::I32Sub, I::I32Const(224), I::I32LtU]);
    f.ops([
        I::LocalGet(c),
        I::I32Const(34),
        I::I32Ne,
        I::I32And,
        I::LocalGet(c),
        I::I32Const(92),
    ]);
    f.ops([I::I32Ne, I::I32And, I::If(Empty)]);
    f.ops([I::LocalGet(p), I::LocalSet(start)]);
    for hashing in [true, false] {
        if hashing {
            f.ops([I::LocalGet(mode), I::I32Const(HASH), I::I32Eq, I::If(Empty)]);
        } else {
            f.op(I::Else);
        }
        f.ops([I::Block(Empty), I::Loop(Empty)]);
        f.ops([I::LocalGet(p), I::LocalGet(end), I::I32GeU, I::BrIf(1)]);
        f.ops([I::LocalGet(p), I::I32Load8U(mem(0, 0)), I::LocalTee(c), I::I32Const(34)]);
        f.ops([I::I32Eq, I::LocalGet(c), I::I32Const(92), I::I32Eq, I::I32Or]);
        f.ops([I::LocalGet(c), I::I32Const(32), I::I32LtU, I::I32Or, I::BrIf(1)]);
        if hashing {
            mix(&mut f, c);
        }
        add(&mut f, p, 1);
        f.ops([I::Br(0), I::End, I::End]);
    }
    f.op(I::End);
    f.ops([I::LocalGet(p), I::LocalGet(start), I::I32Sub, I::LocalSet(n)]);
    f.ops([I::LocalGet(n), I::If(Empty)]);
    f.ops([I::LocalGet(mode), I::I32Const(COMPARE), I::I32Eq, I::If(Empty)]);
    f.ops([I::I32Const(0), I::LocalSet(j), I::Block(Empty), I::Loop(Empty)]);
    f.ops([I::LocalGet(j), I::LocalGet(n), I::I32GeU, I::BrIf(1)]);
    f.ops([I::LocalGet(out), I::LocalGet(k), I::I32Add, I::LocalGet(j), I::I32Add]);
    f.ops([I::I32Load8U(mem(0, 0)), I::LocalGet(start), I::LocalGet(j), I::I32Add]);
    f.ops([I::I32Load8U(mem(0, 0)), I::I32Ne, I::If(Empty)]);
    fail(&mut f);
    f.op(I::End);
    add(&mut f, j, 1);
    f.ops([I::Br(0), I::End, I::End, I::Else]);
    f.ops([
        I::LocalGet(mode),
        I::I32Eqz,
        I::LocalGet(out),
        I::I32Const(0),
        I::I32Ne,
        I::I32And,
        I::If(Empty),
    ]);
    f.ops([
        I::LocalGet(out),
        I::LocalGet(k),
        I::I32Add,
        I::LocalGet(start),
        I::LocalGet(n),
        COPY,
    ]);
    f.ops([I::End, I::End]);
    f.ops([
        I::LocalGet(k),
        I::LocalGet(n),
        I::I32Add,
        I::LocalSet(k),
        I::End,
        I::End,
    ]);
    peek(&mut f, p, end);
    f.ops([I::LocalTee(c), I::I32Const(34), I::I32Eq, I::If(Empty)]);
    add(&mut f, p, 1);
    f.ops([I::LocalGet(p), I::LocalGet(k), I::I32Const(1), I::LocalGet(hash)]);
    f.ops([
        I::LocalGet(mode),
        I::I32Const(HASH),
        I::I32Eq,
        I::I32Mul,
        I::Return,
        I::End,
    ]);
    f.ops([I::LocalGet(c), I::I32Const(92), I::I32Eq, I::If(Empty)]);
    add(&mut f, p, 1);
    peek(&mut f, p, end);
    f.ops([I::LocalTee(c), I::I32Const(256), I::I32Eq, I::If(Empty)]);
    fail(&mut f);
    f.op(I::End);
    add(&mut f, p, 1);
    f.ops([I::LocalGet(c), I::I32Const(117), I::I32Eq, I::If(Empty)]);
    hex4(&mut f, (p, end), (cp, c, v, j), fail);
    // A high surrogate needs its low one; a low one alone is no character (`Reader::unicode`).
    f.ops([
        I::LocalGet(cp),
        I::I32Const(0xFC00),
        I::I32And,
        I::I32Const(0xD800),
        I::I32Eq,
        I::If(Empty),
    ]);
    for byte in [92, 117] {
        peek(&mut f, p, end);
        f.ops([I::I32Const(byte), I::I32Ne, I::If(Empty)]);
        fail(&mut f);
        f.op(I::End);
        add(&mut f, p, 1);
    }
    hex4(&mut f, (p, end), (low, c, v, j), fail);
    f.ops([
        I::LocalGet(low),
        I::I32Const(0xFC00),
        I::I32And,
        I::I32Const(0xDC00),
        I::I32Ne,
        I::If(Empty),
    ]);
    fail(&mut f);
    f.op(I::End);
    f.ops([
        I::LocalGet(cp),
        I::I32Const(0xD800),
        I::I32Sub,
        I::I32Const(10),
        I::I32Shl,
    ]);
    f.ops([
        I::LocalGet(low),
        I::I32Const(0xDC00),
        I::I32Sub,
        I::I32Add,
        I::I32Const(0x1_0000),
        I::I32Add,
    ]);
    f.ops([I::LocalSet(cp), I::Else]);
    f.ops([
        I::LocalGet(cp),
        I::I32Const(0xF800),
        I::I32And,
        I::I32Const(0xD800),
        I::I32Eq,
        I::If(Empty),
    ]);
    fail(&mut f);
    f.ops([I::End, I::End]);
    utf8(&mut f, cp, n, packed);
    f.op(I::Else);
    // `b`, `f`, `n`, `r` and `t` are at even distances from `b`: what they stand for is 4 bits each of one constant,
    // and 0 is no escape.
    let letters: i64 = 8 | 12 << 8 | 10 << 24 | 13 << 32 | 9 << 36;
    f.ops([
        I::LocalGet(c),
        I::I32Const(98),
        I::I32Sub,
        I::LocalTee(v),
        I::I32Const(18),
        I::I32LeU,
    ]);
    f.ops([
        I::LocalGet(v),
        I::I32Const(1),
        I::I32And,
        I::I32Eqz,
        I::I32And,
        I::If(ONE_I32),
    ]);
    f.ops([
        I::I64Const(letters),
        I::LocalGet(v),
        I::I32Const(1),
        I::I32ShrU,
        I::I32Const(2),
        I::I32Shl,
    ]);
    f.ops([I::I64ExtendI32U, I::I64ShrU, I::I32WrapI64, I::I32Const(15), I::I32And]);
    f.ops([I::Else, I::I32Const(0), I::End, I::LocalSet(packed)]);
    // `"`, `\\` and `/` stand for themselves.
    f.ops([
        I::LocalGet(c),
        I::I32Const(34),
        I::I32Eq,
        I::LocalGet(c),
        I::I32Const(92),
        I::I32Eq,
        I::I32Or,
    ]);
    f.ops([I::LocalGet(c), I::I32Const(47), I::I32Eq, I::I32Or, I::If(Empty)]);
    f.ops([I::LocalGet(c), I::LocalSet(packed), I::End]);
    f.ops([I::LocalGet(packed), I::I32Eqz, I::If(Empty)]);
    fail(&mut f);
    f.ops([I::End, I::I32Const(1), I::LocalSet(n), I::End, I::Else]);
    // A raw byte: not a control character, and not the end of the text (256).
    f.ops([
        I::LocalGet(c),
        I::I32Const(32),
        I::I32Sub,
        I::I32Const(224),
        I::I32GeU,
        I::If(Empty),
    ]);
    fail(&mut f);
    f.ops([
        I::End,
        I::I32Const(1),
        I::LocalSet(n),
        I::LocalGet(c),
        I::LocalSet(packed),
    ]);
    add(&mut f, p, 1);
    f.op(I::End);
    // The `n` bytes of `packed`, written, compared or hashed: one byte at once, the common case.
    let byte = |f: &mut Func| {
        f.ops([I::LocalGet(mode), I::I32Const(HASH), I::I32Eq, I::If(Empty)]);
        mix(f, v);
        f.ops([I::Else, I::LocalGet(mode), I::If(Empty)]);
        f.ops([
            I::LocalGet(out),
            I::LocalGet(k),
            I::I32Add,
            I::I32Load8U(mem(0, 0)),
            I::LocalGet(v),
            I::I32Ne,
        ]);
        f.op(I::If(Empty));
        fail(f);
        f.op(I::End);
        f.ops([
            I::Else,
            I::LocalGet(out),
            I::If(Empty),
            I::LocalGet(out),
            I::LocalGet(k),
            I::I32Add,
        ]);
        f.ops([I::LocalGet(v), I::I32Store8(mem(0, 0)), I::End, I::End, I::End]);
        add(f, k, 1);
    };
    f.ops([I::LocalGet(n), I::I32Const(1), I::I32Eq, I::If(Empty)]);
    f.ops([I::LocalGet(packed), I::LocalSet(v)]);
    byte(&mut f);
    f.op(I::Else);
    f.ops([I::I32Const(0), I::LocalSet(j), I::Block(Empty), I::Loop(Empty)]);
    f.ops([I::LocalGet(j), I::LocalGet(n), I::I32GeU, I::BrIf(1)]);
    f.ops([
        I::LocalGet(packed),
        I::LocalGet(j),
        I::I32Const(8),
        I::I32Mul,
        I::I32ShrU,
    ]);
    f.ops([I::I32Const(255), I::I32And, I::LocalSet(v)]);
    byte(&mut f);
    add(&mut f, j, 1);
    f.ops([I::Br(0), I::End, I::End, I::End, I::Br(0), I::End, I::Unreachable]);
    f
}

/// `Reader::number` and `Number::parse` together: `(p, end) -> (p, status, lo, hi)`. `status` is 0 if no JSON
/// number starts at `p` (RFC 8259 §6: no leading zeros, digits on both sides of `.`), 2 if it is one that no
/// `Number` holds exactly, and 1 with the number's canonical slot (D-113) otherwise; `-0` is `0`.
pub(super) fn number(lenient: bool) -> Func {
    let (p, end) = (0, 1);
    let mut f = Func::new(&[I32, I32], &[I32, I32, I64, I64]);
    let [
        c,
        negative,
        start,
        int_end,
        frac_start,
        frac_end,
        fraction,
        exp_negative,
        big,
        q,
        first,
        last,
    ] = [(); 12].map(|()| f.local(I32));
    let [exponent, power, l0, l1, l2, carry, scale] = [(); 7].map(|()| f.local(I64));
    let status = |f: &mut Func, status: i32| {
        f.ops([
            I::LocalGet(0),
            I::I32Const(status),
            I::I64Const(0),
            I::I64Const(0),
            I::Return,
        ]);
    };
    peek(&mut f, p, end);
    f.ops([I::I32Const(45), I::I32Eq, I::LocalTee(negative), I::If(Empty)]);
    add(&mut f, p, 1);
    f.ops([I::End, I::LocalGet(p), I::LocalSet(start)]);
    if lenient {
        peek(&mut f, p, end);
        f.ops([
            I::I32Const(43),
            I::I32Eq,
            I::LocalGet(negative),
            I::I32Eqz,
            I::I32And,
            I::If(Empty),
        ]);
        add(&mut f, p, 1);
        f.op(I::End);
        f.ops([I::LocalGet(p), I::LocalSet(start)]);
        digits(&mut f, p, end, c);
    } else {
        peek(&mut f, p, end);
        f.ops([I::I32Const(48), I::I32Eq, I::If(Empty)]);
        add(&mut f, p, 1);
        peek(&mut f, p, end);
        f.op(I::LocalSet(c));
        is_digit(&mut f, c);
        f.op(I::If(Empty));
        status(&mut f, 0);
        f.ops([I::End, I::Else]);
        digits(&mut f, p, end, c);
        f.ops([I::LocalGet(p), I::LocalGet(start), I::I32Eq, I::If(Empty)]);
        status(&mut f, 0);
        f.ops([I::End, I::End]);
    }
    f.ops([
        I::LocalGet(p),
        I::LocalTee(int_end),
        I::LocalTee(frac_start),
        I::LocalSet(frac_end),
    ]);
    peek(&mut f, p, end);
    f.ops([I::I32Const(46), I::I32Eq, I::LocalTee(fraction), I::If(Empty)]);
    add(&mut f, p, 1);
    f.ops([I::LocalGet(p), I::LocalSet(frac_start)]);
    digits(&mut f, p, end, c);
    f.ops([I::LocalGet(p), I::LocalSet(frac_end)]);
    if !lenient {
        f.ops([I::LocalGet(p), I::LocalGet(frac_start), I::I32Eq, I::If(Empty)]);
        status(&mut f, 0);
        f.op(I::End);
    }
    f.op(I::End);
    if lenient {
        f.ops([
            I::LocalGet(int_end),
            I::LocalGet(start),
            I::I32Eq,
            I::LocalGet(frac_end),
            I::LocalGet(frac_start),
            I::I32Eq,
            I::I32And,
            I::If(Empty),
        ]);
        status(&mut f, 0);
        f.op(I::End);
    }
    f.ops([
        I::I64Const(0),
        I::LocalSet(exponent),
        I::I32Const(0),
        I::LocalSet(exp_negative),
    ]);
    f.ops([I::I32Const(0), I::LocalSet(big)]);
    peek(&mut f, p, end);
    f.ops([I::I32Const(32), I::I32Or, I::I32Const(101), I::I32Eq, I::If(Empty)]);
    add(&mut f, p, 1);
    peek(&mut f, p, end);
    f.ops([I::LocalTee(c), I::I32Const(43), I::I32Eq, I::If(Empty)]);
    add(&mut f, p, 1);
    f.ops([I::Else, I::LocalGet(c), I::I32Const(45), I::I32Eq, I::If(Empty)]);
    add(&mut f, p, 1);
    f.ops([I::I32Const(1), I::LocalSet(exp_negative), I::End, I::End]);
    // The exponent's digits; past 2^40 no `Number` holds the value, whatever else the text says.
    f.ops([I::LocalGet(p), I::LocalSet(q), I::Block(Empty), I::Loop(Empty)]);
    peek(&mut f, p, end);
    f.ops([
        I::I32Const(48),
        I::I32Sub,
        I::LocalTee(c),
        I::I32Const(10),
        I::I32GeU,
        I::BrIf(1),
    ]);
    f.ops([I::LocalGet(exponent), I::I64Const(1 << 40), I::I64GtU, I::If(Empty)]);
    f.ops([
        I::I32Const(1),
        I::LocalSet(big),
        I::Else,
        I::LocalGet(exponent),
        I::I64Const(10),
        I::I64Mul,
    ]);
    f.ops([
        I::LocalGet(c),
        I::I64ExtendI32U,
        I::I64Add,
        I::LocalSet(exponent),
        I::End,
    ]);
    add(&mut f, p, 1);
    f.ops([I::Br(0), I::End, I::End]);
    f.ops([I::LocalGet(p), I::LocalGet(q), I::I32Eq, I::If(Empty)]);
    status(&mut f, 0);
    f.op(I::End);
    if lenient {
        f.ops([
            I::LocalGet(p),
            I::LocalGet(q),
            I::I32Sub,
            I::I32Const(4),
            I::I32GtU,
            I::If(Empty),
        ]);
        status(&mut f, 0);
        f.op(I::End);
    }
    f.op(I::End);
    if lenient {
        f.ops([I::LocalGet(p), I::LocalGet(end), I::I32Ne, I::If(Empty)]);
        status(&mut f, 0);
        f.op(I::End);
    }
    // A number by the grammar. Its significant digits run from the first non-zero digit to the last.
    f.ops([I::I32Const(-1), I::LocalSet(first), I::LocalGet(start), I::LocalSet(q)]);
    f.ops([
        I::Block(Empty),
        I::Loop(Empty),
        I::LocalGet(q),
        I::LocalGet(frac_end),
        I::I32GeU,
        I::BrIf(1),
    ]);
    f.ops([
        I::LocalGet(q),
        I::I32Load8U(mem(0, 0)),
        I::LocalTee(c),
        I::I32Const(48),
        I::I32Ne,
    ]);
    f.ops([I::LocalGet(c), I::I32Const(46), I::I32Ne, I::I32And, I::If(Empty)]);
    f.ops([
        I::LocalGet(first),
        I::I32Const(-1),
        I::I32Eq,
        I::If(Empty),
        I::LocalGet(q),
        I::LocalSet(first),
    ]);
    f.ops([I::End, I::LocalGet(q), I::LocalSet(last), I::End]);
    add(&mut f, q, 1);
    f.ops([I::Br(0), I::End, I::End]);
    // Zero in any spelling, `-0` and any exponent included, is `0` (R-TYP-06).
    f.ops([I::LocalGet(first), I::I32Const(-1), I::I32Eq, I::If(Empty)]);
    status(&mut f, 1);
    f.op(I::End);
    // The digits between them, the `.` at `int_end` not counted: more than 29 are at least 10^29 > 2^96.
    f.ops([
        I::LocalGet(last),
        I::LocalGet(first),
        I::I32Sub,
        I::I32Const(1),
        I::I32Add,
    ]);
    f.ops([
        I::LocalGet(fraction),
        I::LocalGet(first),
        I::LocalGet(int_end),
        I::I32LtU,
        I::I32And,
    ]);
    f.ops([I::LocalGet(last), I::LocalGet(int_end), I::I32GtU, I::I32And, I::I32Sub]);
    f.ops([I::I32Const(29), I::I32GtU, I::LocalGet(big), I::I32Or, I::If(Empty)]);
    status(&mut f, 2);
    f.op(I::End);
    // power = exponent - fractional digits + zeros after the last significant digit.
    f.ops([
        I::I64Const(0),
        I::LocalGet(exponent),
        I::I64Sub,
        I::LocalGet(exponent),
        I::LocalGet(exp_negative),
    ]);
    f.ops([
        I::Select,
        I::LocalGet(frac_end),
        I::LocalGet(frac_start),
        I::I32Sub,
        I::I64ExtendI32U,
        I::I64Sub,
    ]);
    f.ops([
        I::LocalGet(frac_end),
        I::LocalGet(last),
        I::I32Sub,
        I::I32Const(1),
        I::I32Sub,
    ]);
    f.ops([
        I::LocalGet(fraction),
        I::LocalGet(last),
        I::LocalGet(int_end),
        I::I32LtU,
        I::I32And,
        I::I32Sub,
    ]);
    f.ops([I::I64ExtendI32U, I::I64Add, I::LocalSet(power)]);
    // The coefficient in three 32-bit limbs.
    let times_ten_plus = |f: &mut Func, digit: &[I<'static>]| {
        f.ops([I::LocalGet(l0), I::I64Const(10), I::I64Mul]);
        for op in digit {
            f.op(op.clone());
        }
        f.ops([
            I::I64Add,
            I::LocalTee(carry),
            I::I64Const(0xffff_ffff),
            I::I64And,
            I::LocalSet(l0),
        ]);
        f.ops([
            I::LocalGet(l1),
            I::I64Const(10),
            I::I64Mul,
            I::LocalGet(carry),
            I::I64Const(32),
            I::I64ShrU,
        ]);
        f.ops([
            I::I64Add,
            I::LocalTee(carry),
            I::I64Const(0xffff_ffff),
            I::I64And,
            I::LocalSet(l1),
        ]);
        f.ops([
            I::LocalGet(l2),
            I::I64Const(10),
            I::I64Mul,
            I::LocalGet(carry),
            I::I64Const(32),
            I::I64ShrU,
        ]);
        f.ops([I::I64Add, I::LocalSet(l2)]);
    };
    f.ops([
        I::I64Const(0),
        I::LocalSet(l0),
        I::I64Const(0),
        I::LocalSet(l1),
        I::I64Const(0),
        I::LocalSet(l2),
    ]);
    f.ops([I::LocalGet(first), I::LocalSet(q), I::Block(Empty), I::Loop(Empty)]);
    f.ops([I::LocalGet(q), I::LocalGet(last), I::I32GtU, I::BrIf(1)]);
    f.ops([
        I::LocalGet(q),
        I::I32Load8U(mem(0, 0)),
        I::LocalTee(c),
        I::I32Const(46),
        I::I32Ne,
        I::If(Empty),
    ]);
    times_ten_plus(&mut f, &[I::LocalGet(c), I::I32Const(48), I::I32Sub, I::I64ExtendI32U]);
    f.op(I::End);
    add(&mut f, q, 1);
    f.ops([I::Br(0), I::End, I::End]);
    let over = |f: &mut Func| {
        f.ops([
            I::LocalGet(l2),
            I::I64Const(32),
            I::I64ShrU,
            I::I64Const(0),
            I::I64Ne,
            I::If(Empty),
        ]);
        status(f, 2);
        f.op(I::End);
    };
    over(&mut f);
    f.ops([
        I::I64Const(0),
        I::LocalSet(scale),
        I::LocalGet(power),
        I::I64Const(0),
        I::I64GeS,
        I::If(Empty),
    ]);
    f.ops([I::LocalGet(power), I::I64Const(28), I::I64GtS, I::If(Empty)]);
    status(&mut f, 2);
    f.ops([
        I::End,
        I::Block(Empty),
        I::Loop(Empty),
        I::LocalGet(power),
        I::I64Eqz,
        I::BrIf(1),
    ]);
    times_ten_plus(&mut f, &[I::I64Const(0)]);
    over(&mut f);
    f.ops([
        I::LocalGet(power),
        I::I64Const(1),
        I::I64Sub,
        I::LocalSet(power),
        I::Br(0),
        I::End,
        I::End,
    ]);
    f.ops([
        I::Else,
        I::I64Const(0),
        I::LocalGet(power),
        I::I64Sub,
        I::LocalTee(scale),
        I::I64Const(28),
    ]);
    f.ops([I::I64GtU, I::If(Empty)]);
    status(&mut f, 2);
    f.ops([I::End, I::End]);
    f.ops([
        I::LocalGet(p),
        I::I32Const(1),
        I::LocalGet(l0),
        I::LocalGet(l1),
        I::I64Const(32),
        I::I64Shl,
    ]);
    f.ops([
        I::I64Or,
        I::LocalGet(l2),
        I::LocalGet(scale),
        I::I64Const(32),
        I::I64Shl,
        I::I64Or,
    ]);
    f.ops([
        I::I64Const(i64::MIN),
        I::I64Const(0),
        I::LocalGet(negative),
        I::Select,
        I::I64Or,
    ]);
    f
}

/// Calls [`Rt::JsonString`] measuring the string at `p` and moves `p` past it; `fail` if it is not one.
fn member_string(f: &mut Func, (p, end, ok): (u32, u32, u32), fail: fn(&mut Func)) {
    f.ops([I::LocalGet(p), I::LocalGet(end), I::I32Const(0), I::I32Const(0)]);
    f.ops([
        I::Call(Rt::JsonString.index()),
        I::Drop,
        I::LocalSet(ok),
        I::Drop,
        I::LocalSet(p),
    ]);
    f.ops([I::LocalGet(ok), I::I32Eqz, I::If(Empty)]);
    fail(f);
    f.op(I::End);
}

/// `p = space(p, end)`.
fn skip_space(f: &mut Func, p: u32, end: u32) {
    f.ops([
        I::LocalGet(p),
        I::LocalGet(end),
        I::Call(Rt::Space.index()),
        I::LocalSet(p),
    ]);
}

/// `member_key` of `eval/decode.rs`: an object member's name and its `:`.
fn member_key(f: &mut Func, (p, end, ok): (u32, u32, u32), fail: fn(&mut Func)) {
    skip_space(f, p, end);
    member_string(f, (p, end, ok), fail);
    skip_space(f, p, end);
    peek(f, p, end);
    f.ops([I::I32Const(58), I::I32Ne, I::If(Empty)]);
    fail(f);
    f.op(I::End);
    add(f, p, 1);
}

/// `Evaluator::skip`'s walk, `skip_value`: `(p, end) -> (p, ok)`, one JSON value the type doesn't ask for, validated
/// and charged 1 fuel a value as it starts (D-183). What is open is one bit a level, 1 for an object, in the bytes
/// where the open frames end: entering each group of 64 levels grows the frames 8 bytes with the budget check, and
/// closing it shrinks them again (D-197). The caller has pushed the frame they grow, unless a list of the `decode`
/// is open, whose frame is the top one. On `ok` 0 the open bytes are as they were.
pub(super) fn skip() -> Func {
    // json_field already owns level one and its first eight bytes.
    let (p, end, outer) = (0, 1, 2);
    let mut f = Func::new(&[I32, I32, I32], &[I32, I32]);
    let [open, base, depth, c, ok, inside] = [(); 6].map(|()| f.local(I32));
    fn fail(f: &mut Func) {
        // `open` is the function's first local.
        f.ops([I::I32Const(0), I::LocalGet(3), I::I32Store(mem(BASE_OPEN, 2))]);
        f.ops([I::LocalGet(0), I::I32Const(0), I::Return]);
    }
    debug_assert_eq!(open, 3);
    f.ops([I::I32Const(0), I::I32Load(mem(BASE_OPEN, 2)), I::LocalTee(open)]);
    f.ops([
        I::I32Const(BASE_FRAME_BYTES.cast_signed()),
        I::I32Add,
        I::LocalGet(outer),
        I::I32Const(8),
        I::I32Mul,
        I::I32Sub,
        I::LocalSet(base),
    ]);
    f.ops([I::LocalGet(outer), I::LocalSet(depth), I::Loop(Empty)]);
    skip_space(&mut f, p, end);
    peek(&mut f, p, end);
    f.ops([
        I::LocalTee(c),
        I::I32Const(91),
        I::I32Eq,
        I::LocalGet(c),
        I::I32Const(123),
        I::I32Eq,
        I::I32Or,
    ]);
    f.op(I::If(Empty));
    add(&mut f, p, 1);
    f.op(I::Call(Rt::Tick.index()));
    f.ops([I::LocalGet(depth), I::I32Const(63), I::I32And, I::I32Eqz, I::If(Empty)]);
    f.ops([I::I32Const(8), I::Call(Rt::Grow.index()), I::End]);
    // The level's bit: set for an object, clear for a list.
    f.ops([
        I::LocalGet(base),
        I::LocalGet(depth),
        I::I32Const(3),
        I::I32ShrU,
        I::I32Add,
    ]);
    f.ops([
        I::LocalGet(base),
        I::LocalGet(depth),
        I::I32Const(3),
        I::I32ShrU,
        I::I32Add,
        I::I32Load8U(mem(0, 0)),
    ]);
    f.ops([
        I::I32Const(1),
        I::LocalGet(depth),
        I::I32Const(7),
        I::I32And,
        I::I32Shl,
        I::LocalTee(inside),
    ]);
    f.ops([
        I::I32Const(-1),
        I::I32Xor,
        I::I32And,
        I::LocalTee(ok),
        I::LocalGet(inside),
        I::I32Or,
    ]);
    f.ops([I::LocalGet(ok), I::LocalGet(c), I::I32Const(123), I::I32Eq, I::Select]);
    f.op(I::I32Store8(mem(0, 0)));
    add(&mut f, depth, 1);
    skip_space(&mut f, p, end);
    // `]` is `[` + 2 and `}` is `{` + 2: an empty one is whole at once.
    peek(&mut f, p, end);
    f.ops([I::LocalGet(c), I::I32Const(2), I::I32Add, I::I32Eq, I::If(Empty)]);
    add(&mut f, p, 1);
    add(&mut f, depth, -1);
    f.ops([I::LocalGet(depth), I::I32Const(63), I::I32And, I::I32Eqz, I::If(Empty)]);
    f.ops([I::I32Const(8), I::Call(Rt::Shrink.index()), I::End, I::Else]);
    f.ops([I::LocalGet(c), I::I32Const(123), I::I32Eq, I::If(Empty)]);
    member_key(&mut f, (p, end, ok), fail);
    f.ops([I::End, I::Br(2), I::End, I::Else]);
    f.ops([I::LocalGet(c), I::I32Const(34), I::I32Eq, I::If(Empty)]);
    member_string(&mut f, (p, end, ok), fail);
    f.ops([I::Else, I::LocalGet(c), I::I32Const(45), I::I32Eq]);
    is_digit(&mut f, c);
    f.ops([
        I::I32Or,
        I::If(Empty),
        I::LocalGet(p),
        I::LocalGet(end),
        I::Call(Rt::JsonNumber.index()),
    ]);
    f.ops([
        I::Drop,
        I::Drop,
        I::LocalSet(ok),
        I::LocalSet(p),
        I::LocalGet(ok),
        I::I32Eqz,
        I::If(Empty),
    ]);
    fail(&mut f);
    f.ops([I::End, I::Else]);
    for (word, len) in [TRUE, FALSE, NULL] {
        f.ops([I::LocalGet(p), I::LocalGet(end), I::I64Const(word), I::I32Const(len)]);
        f.ops([I::Call(Rt::Word.index()), I::If(Empty)]);
        add(&mut f, p, len);
        f.op(I::Else);
    }
    fail(&mut f);
    f.ops([I::End, I::End, I::End, I::End, I::End]);
    f.ops([I::Call(Rt::Tick.index()), I::End]);
    // The value is whole: close what it ends, or go on to the next member or item.
    f.op(I::Loop(Empty));
    f.ops([
        I::LocalGet(depth),
        I::LocalGet(outer),
        I::I32Eq,
        I::If(Empty),
        I::LocalGet(p),
        I::I32Const(1),
        I::Return,
        I::End,
    ]);
    f.ops([
        I::LocalGet(base),
        I::LocalGet(depth),
        I::I32Const(1),
        I::I32Sub,
        I::LocalTee(inside),
    ]);
    f.ops([
        I::I32Const(3),
        I::I32ShrU,
        I::I32Add,
        I::I32Load8U(mem(0, 0)),
        I::LocalGet(inside),
    ]);
    f.ops([
        I::I32Const(7),
        I::I32And,
        I::I32ShrU,
        I::I32Const(1),
        I::I32And,
        I::LocalSet(inside),
    ]);
    skip_space(&mut f, p, end);
    peek(&mut f, p, end);
    f.ops([I::LocalTee(c), I::I32Const(44), I::I32Eq, I::If(Empty)]);
    add(&mut f, p, 1);
    f.ops([I::LocalGet(inside), I::If(Empty)]);
    member_key(&mut f, (p, end, ok), fail);
    f.ops([I::End, I::Br(2), I::End]);
    f.ops([
        I::LocalGet(c),
        I::I32Const(125),
        I::I32Const(93),
        I::LocalGet(inside),
        I::Select,
        I::I32Ne,
    ]);
    f.op(I::If(Empty));
    fail(&mut f);
    f.op(I::End);
    add(&mut f, p, 1);
    add(&mut f, depth, -1);
    f.ops([I::LocalGet(depth), I::I32Const(63), I::I32And, I::I32Eqz, I::If(Empty)]);
    f.ops([I::I32Const(8), I::Call(Rt::Shrink.index()), I::End]);
    f.ops([I::Br(0), I::End, I::End, I::Unreachable]);
    f
}

/// Moves `p`, just inside a JSON string, past its closing quote; the text is known to be valid.
fn raw_string(f: &mut Func, p: u32, end: u32, c: u32) {
    f.ops([
        I::Block(Empty),
        I::Loop(Empty),
        I::LocalGet(p),
        I::LocalGet(end),
        I::I32GeU,
        I::BrIf(1),
    ]);
    f.ops([I::LocalGet(p), I::I32Load8U(mem(0, 0)), I::LocalSet(c)]);
    add(f, p, 1);
    f.ops([I::LocalGet(c), I::I32Const(34), I::I32Eq, I::BrIf(1)]);
    f.ops([I::LocalGet(c), I::I32Const(92), I::I32Eq, I::If(Empty)]);
    add(f, p, 1);
    f.ops([I::End, I::Br(0), I::End, I::End]);
}

/// `(p, end) -> (p, items)`: where the JSON value at `p` ends and, for a list, how many items it holds, in a text a
/// `decode` has already validated, so it needs neither fuel nor the scratch stack: the second pass of `decode`
/// passes over skipped members with it, and sizes a list before it reads the list's items into it.
pub(super) fn extent() -> Func {
    let (p, end) = (0, 1);
    let mut f = Func::new(&[I32, I32], &[I32, I32]);
    let [c, depth, commas, nonempty] = [(); 4].map(|()| f.local(I32));
    peek(&mut f, p, end);
    f.op(I::LocalSet(c));
    add(&mut f, p, 1);
    f.ops([I::LocalGet(c), I::I32Const(34), I::I32Eq, I::If(Empty)]);
    raw_string(&mut f, p, end, c);
    f.ops([I::LocalGet(p), I::I32Const(0), I::Return, I::End]);
    // A number or a word ends where a separator, a bracket, a space or the text does.
    f.ops([
        I::LocalGet(c),
        I::I32Const(91),
        I::I32Ne,
        I::LocalGet(c),
        I::I32Const(123),
        I::I32Ne,
        I::I32And,
    ]);
    f.ops([I::If(Empty), I::Block(Empty), I::Loop(Empty)]);
    peek(&mut f, p, end);
    f.ops([
        I::LocalTee(c),
        I::I32Const(32),
        I::I32LeU,
        I::LocalGet(c),
        I::I32Const(44),
        I::I32Eq,
        I::I32Or,
    ]);
    f.ops([
        I::LocalGet(c),
        I::I32Const(93),
        I::I32Eq,
        I::I32Or,
        I::LocalGet(c),
        I::I32Const(125),
        I::I32Eq,
    ]);
    f.ops([
        I::I32Or,
        I::LocalGet(c),
        I::I32Const(256),
        I::I32Eq,
        I::I32Or,
        I::BrIf(1),
    ]);
    add(&mut f, p, 1);
    f.ops([
        I::Br(0),
        I::End,
        I::End,
        I::LocalGet(p),
        I::I32Const(0),
        I::Return,
        I::End,
    ]);
    f.ops([I::I32Const(1), I::LocalSet(depth), I::I32Const(0), I::LocalSet(commas)]);
    f.ops([I::I32Const(0), I::LocalSet(nonempty), I::Loop(Empty)]);
    f.ops([
        I::LocalGet(p),
        I::LocalGet(end),
        I::I32GeU,
        I::If(Empty),
        I::LocalGet(p),
        I::I32Const(0),
    ]);
    f.ops([
        I::Return,
        I::End,
        I::LocalGet(p),
        I::I32Load8U(mem(0, 0)),
        I::LocalSet(c),
    ]);
    add(&mut f, p, 1);
    // Anything but a space, a `,` or a close at the top level starts an item.
    f.ops([
        I::LocalGet(depth),
        I::I32Const(1),
        I::I32Eq,
        I::LocalGet(c),
        I::I32Const(32),
        I::I32GtU,
        I::I32And,
    ]);
    f.ops([
        I::LocalGet(c),
        I::I32Const(44),
        I::I32Ne,
        I::I32And,
        I::LocalGet(c),
        I::I32Const(93),
        I::I32Ne,
    ]);
    f.ops([I::I32And, I::LocalGet(c), I::I32Const(125), I::I32Ne, I::I32And]);
    f.ops([I::LocalGet(nonempty), I::I32Or, I::LocalSet(nonempty)]);
    f.ops([I::LocalGet(c), I::I32Const(34), I::I32Eq, I::If(Empty)]);
    raw_string(&mut f, p, end, c);
    f.ops([I::Br(1), I::End]);
    f.ops([
        I::LocalGet(c),
        I::I32Const(91),
        I::I32Eq,
        I::LocalGet(c),
        I::I32Const(123),
        I::I32Eq,
        I::I32Or,
    ]);
    f.ops([I::If(Empty)]);
    add(&mut f, depth, 1);
    f.ops([I::Br(1), I::End]);
    f.ops([
        I::LocalGet(c),
        I::I32Const(93),
        I::I32Eq,
        I::LocalGet(c),
        I::I32Const(125),
        I::I32Eq,
        I::I32Or,
    ]);
    f.ops([I::If(Empty)]);
    add(&mut f, depth, -1);
    f.ops([
        I::LocalGet(depth),
        I::I32Eqz,
        I::If(Empty),
        I::LocalGet(p),
        I::LocalGet(commas),
        I::I32Const(1),
    ]);
    f.ops([
        I::I32Add,
        I::I32Const(0),
        I::LocalGet(nonempty),
        I::Select,
        I::Return,
        I::End,
        I::Br(1),
        I::End,
    ]);
    f.ops([
        I::LocalGet(c),
        I::I32Const(44),
        I::I32Eq,
        I::LocalGet(depth),
        I::I32Const(1),
        I::I32Eq,
        I::I32And,
    ]);
    f.ops([
        I::LocalGet(commas),
        I::I32Add,
        I::LocalSet(commas),
        I::Br(0),
        I::End,
        I::Unreachable,
    ]);
    f
}

/// `Scratch::push` of `bytes` onto the top frame, which grows: past the budget it traps with
/// [`Reason::ScratchFull`] and nothing is pushed (`runtime/30` R-RUN-39, D-184).
pub(super) fn grow() -> Func {
    let mut f = Func::new(&[I32], &[]);
    let open = f.local(I64);
    f.ops([
        I::I32Const(0),
        I::I32Load(mem(BASE_OPEN, 2)),
        I::I64ExtendI32U,
        I::LocalGet(0),
    ]);
    f.ops([
        I::I64ExtendI32U,
        I::I64Add,
        I::LocalTee(open),
        size(u64::from(STACK_BYTES)),
        I::I64GtU,
    ]);
    f.op(I::If(Empty));
    trap(&mut f, Reason::ScratchFull);
    f.ops([
        I::End,
        I::I32Const(0),
        I::LocalGet(open),
        I::I32WrapI64,
        I::I32Store(mem(BASE_OPEN, 2)),
    ]);
    f
}

/// `Scratch::pop` of `bytes` that [`grow`] pushed.
pub(super) fn shrink() -> Func {
    let mut f = Func::new(&[I32], &[]);
    f.ops([
        I::I32Const(0),
        I::I32Const(0),
        I::I32Load(mem(BASE_OPEN, 2)),
        I::LocalGet(0),
        I::I32Sub,
    ]);
    f.op(I::I32Store(mem(BASE_OPEN, 2)));
    f
}

/// `(count: i64, capped: i32)`: a list past `max_list_size`. The count and whether counting stopped at cap + 1
/// go into the top frame's marshalling
/// bytes, where the host reads it to word the interpreter's `VL0606`, and the module traps with
/// [`Reason::ListTooLong`] (D-198, D-233).
pub(super) fn too_long() -> Func {
    let mut f = Func::new(&[I64, I32], &[]);
    f.ops([I::I32Const(0), I::I32Load(mem(BASE_TOP, 2)), I::LocalGet(0)]);
    f.op(I::I64Store(mem(FRAME_MARSHAL, 3)));
    f.ops([
        I::I32Const(0),
        I::I32Load(mem(BASE_TOP, 2)),
        I::LocalGet(1),
        I::I64ExtendI32U,
        I::I64Store(mem(FRAME_MARSHAL + 8, 3)),
    ]);
    trap(&mut f, Reason::ListTooLong);
    f
}

/// `write_string` of `velme-ir` without its quotes: `(ptr, len, out) -> i64`, the bytes the text takes escaped as
/// canonical JSON (R-IR-21), written at `out` unless `out` is 0. A run of bytes that need no escape is copied at
/// once.
pub(super) fn escape() -> Func {
    let (ptr, len, out) = (0, 1, 2);
    let mut f = Func::new(&[I32, I32, I32], &[I64]);
    let [i, c, e, n, j] = [(); 5].map(|()| f.local(I32));
    let [k, packed] = [(); 2].map(|()| f.local(I64));
    f.ops([
        I::I64Const(0),
        I::LocalSet(k),
        I::I32Const(0),
        I::LocalSet(i),
        I::Block(Empty),
        I::Loop(Empty),
    ]);
    f.ops([I::LocalGet(i), I::LocalGet(len), I::I32GeU, I::BrIf(1)]);
    // A run of bytes that stand for themselves, if one starts here, measured in a tight loop, then copied at once.
    let plain = |f: &mut Func| {
        f.ops([
            I::LocalGet(ptr),
            I::LocalGet(i),
            I::I32Add,
            I::I32Load8U(mem(0, 0)),
            I::LocalTee(c),
        ]);
        f.ops([
            I::I32Const(32),
            I::I32Sub,
            I::I32Const(224),
            I::I32LtU,
            I::LocalGet(c),
            I::I32Const(34),
        ]);
        f.ops([
            I::I32Ne,
            I::I32And,
            I::LocalGet(c),
            I::I32Const(92),
            I::I32Ne,
            I::I32And,
        ]);
    };
    plain(&mut f);
    f.op(I::If(Empty));
    f.ops([I::LocalGet(i), I::LocalSet(j), I::Block(Empty), I::Loop(Empty)]);
    f.ops([I::LocalGet(i), I::LocalGet(len), I::I32GeU, I::BrIf(1)]);
    plain(&mut f);
    f.ops([I::I32Eqz, I::BrIf(1)]);
    add(&mut f, i, 1);
    f.ops([I::Br(0), I::End, I::End]);
    f.ops([I::LocalGet(i), I::LocalGet(j), I::I32Sub, I::LocalSet(n)]);
    f.ops([
        I::LocalGet(out),
        I::If(Empty),
        I::LocalGet(out),
        I::LocalGet(k),
        I::I32WrapI64,
        I::I32Add,
    ]);
    f.ops([
        I::LocalGet(ptr),
        I::LocalGet(j),
        I::I32Add,
        I::LocalGet(n),
        COPY,
        I::End,
    ]);
    f.ops([
        I::LocalGet(k),
        I::LocalGet(n),
        I::I64ExtendI32U,
        I::I64Add,
        I::LocalSet(k),
    ]);
    f.ops([I::LocalGet(i), I::LocalGet(len), I::I32GeU, I::BrIf(2), I::End]);
    f.ops([
        I::LocalGet(ptr),
        I::LocalGet(i),
        I::I32Add,
        I::I32Load8U(mem(0, 0)),
        I::LocalTee(c),
    ]);
    f.ops([I::I64ExtendI32U, I::LocalSet(packed), I::I32Const(1), I::LocalSet(n)]);
    // `"` and `\` after a backslash; the five short escapes, of 8 to 13 but 11, a byte each of one constant; any other
    // control character as `\u00xx`.
    let letters = i64::from_le_bytes(*b"btn\0fr\0\0");
    f.ops([
        I::LocalGet(c),
        I::I32Const(8),
        I::I32Sub,
        I::LocalTee(e),
        I::I32Const(6),
        I::I32LtU,
    ]);
    f.ops([
        I::If(ONE_I32),
        I::I64Const(letters),
        I::LocalGet(e),
        I::I32Const(3),
        I::I32Shl,
    ]);
    f.ops([I::I64ExtendI32U, I::I64ShrU, I::I32WrapI64, I::I32Const(255), I::I32And]);
    f.ops([I::Else, I::I32Const(0), I::End, I::LocalSet(e)]);
    f.ops([
        I::LocalGet(c),
        I::I32Const(34),
        I::I32Eq,
        I::LocalGet(c),
        I::I32Const(92),
        I::I32Eq,
    ]);
    f.ops([I::I32Or, I::If(Empty), I::LocalGet(c), I::LocalSet(e), I::End]);
    f.ops([
        I::LocalGet(e),
        I::If(Empty),
        I::I32Const(2),
        I::LocalSet(n),
        I::LocalGet(e),
        I::I64ExtendI32U,
    ]);
    f.ops([
        I::I64Const(8),
        I::I64Shl,
        I::I64Const(92),
        I::I64Or,
        I::LocalSet(packed),
        I::Else,
    ]);
    f.ops([
        I::LocalGet(c),
        I::I32Const(32),
        I::I32LtU,
        I::If(Empty),
        I::I32Const(6),
        I::LocalSet(n),
    ]);
    let hex = |f: &mut Func, shift: i32, mask: i32| {
        f.ops([
            I::LocalGet(c),
            I::I32Const(shift),
            I::I32ShrU,
            I::I32Const(mask),
            I::I32And,
            I::LocalTee(e),
        ]);
        f.ops([
            I::I32Const(48),
            I::I32Add,
            I::LocalGet(e),
            I::I32Const(87),
            I::I32Add,
            I::LocalGet(e),
        ]);
        f.ops([I::I32Const(10), I::I32LtU, I::Select, I::I64ExtendI32U]);
    };
    f.op(I::I64Const(i64::from_le_bytes(*b"\\u00\0\0\0\0")));
    hex(&mut f, 4, 1);
    f.ops([I::I64Const(32), I::I64Shl, I::I64Or]);
    hex(&mut f, 0, 15);
    f.ops([
        I::I64Const(40),
        I::I64Shl,
        I::I64Or,
        I::LocalSet(packed),
        I::End,
        I::End,
    ]);
    f.ops([
        I::LocalGet(out),
        I::If(Empty),
        I::I32Const(0),
        I::LocalSet(j),
        I::Block(Empty),
        I::Loop(Empty),
    ]);
    f.ops([
        I::LocalGet(j),
        I::LocalGet(n),
        I::I32GeU,
        I::BrIf(1),
        I::LocalGet(out),
        I::LocalGet(k),
    ]);
    f.ops([
        I::I32WrapI64,
        I::I32Add,
        I::LocalGet(j),
        I::I32Add,
        I::LocalGet(packed),
        I::LocalGet(j),
    ]);
    f.ops([
        I::I64ExtendI32U,
        I::I64Const(8),
        I::I64Mul,
        I::I64ShrU,
        I::I64Store8(mem(0, 0)),
    ]);
    add(&mut f, j, 1);
    f.ops([I::Br(0), I::End, I::End, I::End]);
    f.ops([
        I::LocalGet(k),
        I::LocalGet(n),
        I::I64ExtendI32U,
        I::I64Add,
        I::LocalSet(k),
    ]);
    add(&mut f, i, 1);
    f.ops([I::Br(0), I::End, I::End, I::LocalGet(k)]);
    f
}

/// `maxSuf` of Crochemore and Perrin's Two-Way matching: the start, less one, of the maximal suffix of the separator
/// `(sp, m)` in the byte order, or in its reverse if `tilde`, in `ms`, and that suffix's period in `p`. Constant space:
/// `j`, `k`, `a` and `b` are the walk's.
fn max_suffix(f: &mut Func, (sp, m): (u32, u32), [ms, j, k, p, a, b]: [u32; 6], tilde: bool) {
    f.ops([I::I32Const(-1), I::LocalSet(ms), I::I32Const(0), I::LocalSet(j)]);
    f.ops([I::I32Const(1), I::LocalSet(k), I::I32Const(1), I::LocalSet(p)]);
    f.ops([I::Block(Empty), I::Loop(Empty)]);
    f.ops([
        I::LocalGet(j),
        I::LocalGet(k),
        I::I32Add,
        I::LocalGet(m),
        I::I32GeS,
        I::BrIf(1),
    ]);
    for (from, into) in [(j, a), (ms, b)] {
        f.ops([I::LocalGet(sp), I::LocalGet(from), I::I32Add, I::LocalGet(k), I::I32Add]);
        f.ops([I::I32Load8U(mem(0, 0)), I::LocalSet(into)]);
    }
    let below = if tilde { I::I32GtU } else { I::I32LtU };
    f.ops([I::LocalGet(a), I::LocalGet(b), below, I::If(Empty)]);
    // A smaller byte: the suffix so far is its own period.
    f.ops([
        I::LocalGet(j),
        I::LocalGet(k),
        I::I32Add,
        I::LocalTee(j),
        I::LocalGet(ms),
    ]);
    f.ops([I::I32Sub, I::LocalSet(p), I::I32Const(1), I::LocalSet(k)]);
    f.ops([I::Else, I::LocalGet(a), I::LocalGet(b), I::I32Eq, I::If(Empty)]);
    f.ops([I::LocalGet(k), I::LocalGet(p), I::I32Ne, I::If(Empty)]);
    add(f, k, 1);
    f.ops([I::Else, I::LocalGet(j), I::LocalGet(p), I::I32Add, I::LocalSet(j)]);
    f.ops([I::I32Const(1), I::LocalSet(k), I::End, I::Else]);
    // A larger byte: a new maximal suffix starts here.
    f.ops([
        I::LocalGet(j),
        I::LocalTee(ms),
        I::I32Const(1),
        I::I32Add,
        I::LocalSet(j),
    ]);
    f.ops([I::I32Const(1), I::LocalSet(k), I::I32Const(1), I::LocalSet(p)]);
    f.ops([I::End, I::End, I::Br(0), I::End, I::End]);
}

/// The critical factorization of the separator `(sp, m)`: `ell`, the last index of its left part, `per`, the shift
/// after a mismatch in its left part, and whether the separator is periodic, so a shift keeps what it matched.
fn factorize(f: &mut Func, (sp, m): (u32, u32), (ell, per, periodic): (u32, u32, u32), scratch: [u32; 6]) {
    let [ms, k, p, a, b] = [scratch[0], scratch[2], scratch[3], scratch[4], scratch[5]];
    max_suffix(f, (sp, m), scratch, false);
    f.ops([I::LocalGet(ms), I::LocalSet(ell), I::LocalGet(p), I::LocalSet(per)]);
    max_suffix(f, (sp, m), scratch, true);
    f.ops([I::LocalGet(ell), I::LocalGet(ms), I::I32LeS, I::If(Empty)]);
    f.ops([
        I::LocalGet(ms),
        I::LocalSet(ell),
        I::LocalGet(p),
        I::LocalSet(per),
        I::End,
    ]);
    // Periodic if the left part recurs `per` bytes on.
    f.ops([I::I32Const(1), I::LocalSet(periodic), I::I32Const(0), I::LocalSet(k)]);
    f.ops([I::Block(Empty), I::Loop(Empty)]);
    f.ops([I::LocalGet(k), I::LocalGet(ell), I::I32GtS, I::BrIf(1)]);
    f.ops([
        I::LocalGet(sp),
        I::LocalGet(k),
        I::I32Add,
        I::I32Load8U(mem(0, 0)),
        I::LocalSet(a),
    ]);
    f.ops([I::LocalGet(sp), I::LocalGet(per), I::I32Add, I::LocalGet(k), I::I32Add]);
    f.ops([I::I32Load8U(mem(0, 0)), I::LocalSet(b)]);
    f.ops([I::LocalGet(a), I::LocalGet(b), I::I32Ne, I::If(Empty)]);
    f.ops([I::I32Const(0), I::LocalSet(periodic), I::Br(2), I::End]);
    add(f, k, 1);
    f.ops([I::Br(0), I::End, I::End]);
    // Otherwise the shift is the longer part's length, plus one.
    f.ops([I::LocalGet(periodic), I::I32Eqz, I::If(Empty)]);
    f.ops([I::LocalGet(ell), I::I32Const(1), I::I32Add, I::LocalTee(a)]);
    f.ops([
        I::LocalGet(m),
        I::LocalGet(ell),
        I::I32Sub,
        I::I32Const(1),
        I::I32Sub,
        I::LocalTee(b),
    ]);
    f.ops([
        I::LocalGet(a),
        I::LocalGet(b),
        I::I32GtS,
        I::Select,
        I::I32Const(1),
        I::I32Add,
    ]);
    f.ops([I::LocalSet(per), I::End]);
}

/// One left-to-right pass over the non-overlapping matches of the separator `(sp, sl)` in the text `(tp, tl)`, as
/// `str::split` finds them, by Two-Way matching on the factorization `factors`: linear in the text and the
/// separator, in constant space (no table on the heap or the scratch stack). `matched` runs at each with `j` at the
/// match and `last` where its part starts, and `last` is then where the next part starts.
fn matches(
    f: &mut Func,
    (tp, tl, sp, sl): (u32, u32, u32, u32),
    (ell, per, periodic): (u32, u32, u32),
    (j, i, memory, last, first): (u32, u32, u32, u32, u32),
    matched: &dyn Fn(&mut Func),
) {
    let separator_at = |f: &mut Func| {
        f.ops([I::LocalGet(sp), I::LocalGet(i), I::I32Add, I::I32Load8U(mem(0, 0))]);
    };
    let text_at = |f: &mut Func| {
        f.ops([I::LocalGet(tp), I::LocalGet(i), I::I32Add, I::LocalGet(j), I::I32Add]);
        f.op(I::I32Load8U(mem(0, 0)));
    };
    f.ops([I::I32Const(0), I::LocalSet(j), I::I32Const(0), I::LocalSet(last)]);
    // The separator's first byte past its left part, which a fresh window is skipped along to.
    f.ops([I::LocalGet(sl), I::LocalGet(tl), I::I32LeU, I::If(Empty)]);
    f.ops([
        I::LocalGet(sp),
        I::LocalGet(ell),
        I::I32Add,
        I::I32Load8U(mem(1, 0)),
        I::LocalSet(first),
        I::End,
    ]);
    f.ops([I::I32Const(-1), I::LocalSet(memory), I::Block(Empty), I::Loop(Empty)]);
    f.ops([
        I::LocalGet(memory),
        I::I32Const(0),
        I::I32LtS,
        I::If(Empty),
        I::Block(Empty),
        I::Loop(Empty),
    ]);
    let past_the_end = |f: &mut Func, depth: u32| {
        f.ops([
            I::LocalGet(j),
            I::LocalGet(sl),
            I::I32Add,
            I::LocalGet(tl),
            I::I32GtU,
            I::BrIf(depth),
        ]);
    };
    past_the_end(f, 4);
    f.ops([I::LocalGet(tp), I::LocalGet(j), I::I32Add, I::LocalGet(ell), I::I32Add]);
    f.ops([I::I32Load8U(mem(1, 0)), I::LocalGet(first), I::I32Eq, I::BrIf(1)]);
    add(f, j, 1);
    f.ops([I::Br(0), I::End, I::End, I::End]);
    past_the_end(f, 1);
    // The right part, from past what is known to match.
    f.ops([
        I::LocalGet(ell),
        I::LocalGet(memory),
        I::LocalGet(ell),
        I::LocalGet(memory),
        I::I32GeS,
    ]);
    f.ops([I::Select, I::I32Const(1), I::I32Add, I::LocalSet(i)]);
    f.ops([I::Block(Empty), I::Loop(Empty)]);
    f.ops([I::LocalGet(i), I::LocalGet(sl), I::I32GeS, I::BrIf(1)]);
    separator_at(f);
    text_at(f);
    f.ops([I::I32Ne, I::BrIf(1)]);
    add(f, i, 1);
    f.ops([I::Br(0), I::End, I::End]);
    f.ops([I::LocalGet(i), I::LocalGet(sl), I::I32GeS, I::If(Empty)]);
    // The left part, right to left, down to what is known to match.
    f.ops([I::LocalGet(ell), I::LocalSet(i), I::Block(Empty), I::Loop(Empty)]);
    f.ops([I::LocalGet(i), I::LocalGet(memory), I::I32LeS, I::BrIf(1)]);
    separator_at(f);
    text_at(f);
    f.ops([I::I32Ne, I::BrIf(1)]);
    add(f, i, -1);
    f.ops([I::Br(0), I::End, I::End]);
    f.ops([I::LocalGet(i), I::LocalGet(memory), I::I32LeS, I::If(Empty)]);
    matched(f);
    // Matches don't overlap: the search starts afresh past this one.
    f.ops([
        I::LocalGet(j),
        I::LocalGet(sl),
        I::I32Add,
        I::LocalTee(j),
        I::LocalSet(last),
    ]);
    f.ops([I::I32Const(-1), I::LocalSet(memory), I::Else]);
    f.ops([I::LocalGet(j), I::LocalGet(per), I::I32Add, I::LocalSet(j)]);
    f.ops([I::LocalGet(sl), I::LocalGet(per), I::I32Sub, I::I32Const(1), I::I32Sub]);
    f.ops([
        I::I32Const(-1),
        I::LocalGet(periodic),
        I::Select,
        I::LocalSet(memory),
        I::End,
    ]);
    f.op(I::Else);
    f.ops([
        I::LocalGet(j),
        I::LocalGet(i),
        I::I32Add,
        I::LocalGet(ell),
        I::I32Sub,
        I::LocalSet(j),
    ]);
    f.ops([I::I32Const(-1), I::LocalSet(memory), I::End]);
    f.ops([I::Br(0), I::End, I::End]);
}

/// Short patterns fit in one word. Comparing a window at once keeps match-heavy, capped scans inside the fixed
/// allowance before output fuel is charged (D-233). Tail windows are read bytewise to stay inside the text.
fn short_matches(
    f: &mut Func,
    (tp, tl, sp, sl): (u32, u32, u32, u32),
    (j, last): (u32, u32),
    matched: &dyn Fn(&mut Func),
) {
    let [i, p] = [(); 2].map(|()| f.local(I32));
    let [needle, window, mask] = [(); 3].map(|()| f.local(I64));
    let word = |f: &mut Func, ptr: u32, dst: u32| {
        f.ops([
            I::I64Const(0),
            I::LocalSet(dst),
            I::I32Const(0),
            I::LocalSet(i),
            I::Block(Empty),
            I::Loop(Empty),
            I::LocalGet(i),
            I::LocalGet(sl),
            I::I32GeU,
            I::BrIf(1),
            I::LocalGet(dst),
            I::LocalGet(ptr),
            I::LocalGet(i),
            I::I32Add,
            I::I64Load8U(mem(0, 0)),
            I::LocalGet(i),
            I::I64ExtendI32U,
            I::I64Const(8),
            I::I64Mul,
            I::I64Shl,
            I::I64Or,
            I::LocalSet(dst),
        ]);
        add(f, i, 1);
        f.ops([I::Br(0), I::End, I::End]);
    };
    f.ops([
        I::I64Const(-1),
        I::I64Const(8),
        I::LocalGet(sl),
        I::I64ExtendI32U,
        I::I64Sub,
        I::I64Const(8),
        I::I64Mul,
        I::I64ShrU,
        I::LocalSet(mask),
    ]);
    word(f, sp, needle);
    f.ops([
        I::I32Const(0),
        I::LocalSet(j),
        I::I32Const(0),
        I::LocalSet(last),
        I::Block(Empty),
        I::Loop(Empty),
        I::LocalGet(j),
        I::LocalGet(sl),
        I::I32Add,
        I::LocalGet(tl),
        I::I32GtU,
        I::BrIf(1),
        I::LocalGet(tp),
        I::LocalGet(j),
        I::I32Add,
        I::LocalSet(p),
        I::LocalGet(j),
        I::I32Const(8),
        I::I32Add,
        I::LocalGet(tl),
        I::I32LeU,
        I::If(Empty),
        I::LocalGet(p),
        I::I64Load(mem(0, 0)),
        I::LocalGet(mask),
        I::I64And,
        I::LocalSet(window),
        I::Else,
    ]);
    word(f, p, window);
    f.ops([I::End, I::LocalGet(window), I::LocalGet(needle), I::I64Eq, I::If(Empty)]);
    matched(f);
    f.ops([
        I::LocalGet(j),
        I::LocalGet(sl),
        I::I32Add,
        I::LocalTee(j),
        I::LocalSet(last),
        I::Else,
    ]);
    add(f, j, 1);
    f.ops([I::End, I::Br(0), I::End, I::End]);
}

/// Preprocess a nonempty pattern once for the whole pass, including when it matches at every position. This avoids
/// repeating preprocessing in split's count pass before output fuel is charged (D-198).
pub(super) fn search_matches(
    f: &mut Func,
    (tp, tl, sp, sl): (u32, u32, u32, u32),
    (j, last): (u32, u32),
    matched: &dyn Fn(&mut Func),
) {
    let [ell, per, periodic, i, memory, first] = [(); 6].map(|()| f.local(I32));
    let scratch = [(); 6].map(|()| f.local(I32));
    let factors = (ell, per, periodic);
    f.ops([
        I::LocalGet(sl),
        I::I32Const(8),
        I::I32LeU,
        I::LocalGet(sl),
        I::LocalGet(tl),
        I::I32LeU,
        I::I32And,
        I::If(Empty),
    ]);
    short_matches(f, (tp, tl, sp, sl), (j, last), matched);
    f.op(I::Else);
    // A pattern longer than the text never matches, and isn't read.
    f.ops([I::LocalGet(sl), I::LocalGet(tl), I::I32LeU, I::If(Empty)]);
    factorize(f, (sp, sl), factors, scratch);
    f.op(I::End);
    matches(f, (tp, tl, sp, sl), factors, (j, i, memory, last, first), matched);
    f.op(I::End);
}

/// Shared constant-space Two-Way search: first match offset, or -1. Empty patterns match at zero.
pub(super) fn search() -> Func {
    let mut f = Func::new(&[I32, I32, I32, I32], &[I32]);
    f.ops([
        I::LocalGet(3),
        I::I32Eqz,
        I::If(Empty),
        I::I32Const(0),
        I::Return,
        I::End,
    ]);
    f.ops([
        I::LocalGet(3),
        I::LocalGet(1),
        I::I32GtU,
        I::If(Empty),
        I::I32Const(-1),
        I::Return,
        I::End,
    ]);
    let [j, last] = [(); 2].map(|()| f.local(I32));
    search_matches(&mut f, (0, 1, 2, 3), (j, last), &|f| {
        f.ops([I::LocalGet(j), I::Return]);
    });
    f.op(I::I32Const(-1));
    f
}

/// `Function::Split`: `(tp, tl, sp, sl) -> (ptr, len)`, the node's unit already charged. An empty separator traps
/// with [`Reason::EmptySeparator`]; then the parts are counted and a count past `max_list_size` is
/// [`Reason::ListTooLong`], stopping at cap + 1 (D-233); then the list's size and the rest of the fuel, `⌈tl·sl/64⌉ + count`, are
/// afforded together (D-88), and the list made. Its texts are the parts where they are in the text, so they take no
/// more memory than they are charged (R-SBX-19).
pub(super) fn split() -> Func {
    let (tp, tl, sp, sl) = (0, 1, 2, 3);
    let mut f = Func::new(&[I32, I32, I32, I32], &[I32, I32]);
    let [last, j, count, list] = [(); 4].map(|()| f.local(I32));
    let bytes = f.local(I64);
    f.ops([I::LocalGet(sl), I::I32Eqz, I::If(Empty)]);
    trap(&mut f, Reason::EmptySeparator);
    f.op(I::End);
    let part_bytes = |f: &mut Func, end: &[I<'static>]| {
        f.op(I::LocalGet(bytes));
        for op in end {
            f.op(op.clone());
        }
        f.ops([
            I::LocalGet(last),
            I::I32Sub,
            I::I64ExtendI32U,
            I::Call(Rt::TextBytes.index()),
            I::I64Add,
        ]);
        f.op(I::LocalSet(bytes));
    };
    f.ops([
        I::I32Const(1),
        I::LocalSet(count),
        size(HEADER_BYTES),
        I::LocalSet(bytes),
    ]);
    f.ops([I::LocalGet(tl), I::Call(Import::ScanWork.index())]);
    search_matches(&mut f, (tp, tl, sp, sl), (j, last), &|f| {
        part_bytes(f, &[I::LocalGet(j)]);
        add(f, count, 1);
        f.ops([
            I::LocalGet(count),
            I::I32Const(LIST_ITEMS.cast_signed()),
            I::I32GtU,
            I::If(Empty),
            I::LocalGet(count),
            I::I64ExtendI32U,
            I::I32Const(1),
            I::Call(Rt::TooLong.index()),
            I::End,
        ]);
    });
    part_bytes(&mut f, &[I::LocalGet(tl)]);
    f.ops([
        I::LocalGet(bytes),
        I::LocalGet(tl),
        I::I64ExtendI32U,
        I::LocalGet(sl),
        I::I64ExtendI32U,
    ]);
    f.ops([
        I::I64Mul,
        I::Call(Rt::Blocks.index()),
        I::LocalGet(count),
        I::I64ExtendI32U,
        I::I64Add,
    ]);
    f.op(I::Call(Rt::Afford.index()));
    f.ops([
        I::LocalGet(count),
        I::I64ExtendI32U,
        I::I64Const(8),
        I::I64Mul,
        size(u64::from(LIST_PREFIX)),
    ]);
    f.ops([
        I::I64Add,
        I::Call(Rt::Bump.index()),
        I::LocalTee(list),
        I::LocalGet(bytes),
        I::I64Store(mem(0, 3)),
    ]);
    add(&mut f, list, LIST_PREFIX.cast_signed());
    let store = |f: &mut Func, end: &[I<'static>]| {
        f.ops([
            I::LocalGet(list),
            I::LocalGet(count),
            I::I32Const(8),
            I::I32Mul,
            I::I32Add,
            I::LocalGet(tp),
        ]);
        f.ops([I::LocalGet(last), I::I32Add, I::I32Store(mem(0, 2))]);
        f.ops([
            I::LocalGet(list),
            I::LocalGet(count),
            I::I32Const(8),
            I::I32Mul,
            I::I32Add,
        ]);
        for op in end {
            f.op(op.clone());
        }
        f.ops([I::LocalGet(last), I::I32Sub, I::I32Store(mem(4, 2))]);
        add(f, count, 1);
    };
    f.ops([I::I32Const(0), I::LocalSet(count)]);
    search_matches(&mut f, (tp, tl, sp, sl), (j, last), &|f| store(f, &[I::LocalGet(j)]));
    store(&mut f, &[I::LocalGet(tl)]);
    f.ops([I::LocalGet(list), I::LocalGet(count)]);
    f
}

/// `(at, n, slot)`: reverses in place the `n` items of `slot` bytes, a multiple of 8, at `at`, swapping them 8 bytes
/// at a time: `decode` reads a list's items onto a stack that grows down.
pub(super) fn reverse() -> Func {
    let (at, n, slot) = (0, 1, 2);
    let mut f = Func::new(&[I32, I32, I32], &[]);
    let [high, word, low] = [(); 3].map(|()| f.local(I32));
    let swapped = f.local(I64);
    f.ops([
        I::LocalGet(at),
        I::LocalSet(low),
        I::LocalGet(n),
        I::I32Const(1),
        I::I32Sub,
    ]);
    f.ops([
        I::LocalGet(slot),
        I::I32Mul,
        I::LocalGet(at),
        I::I32Add,
        I::LocalSet(high),
    ]);
    f.ops([I::Block(Empty), I::Loop(Empty)]);
    f.ops([I::LocalGet(low), I::LocalGet(high), I::I32GeS, I::BrIf(1)]);
    f.ops([I::I32Const(0), I::LocalSet(word), I::Block(Empty), I::Loop(Empty)]);
    f.ops([I::LocalGet(word), I::LocalGet(slot), I::I32GeU, I::BrIf(1)]);
    f.ops([
        I::LocalGet(low),
        I::LocalGet(word),
        I::I32Add,
        I::I64Load(mem(0, 3)),
        I::LocalSet(swapped),
    ]);
    f.ops([
        I::LocalGet(low),
        I::LocalGet(word),
        I::I32Add,
        I::LocalGet(high),
        I::LocalGet(word),
    ]);
    f.ops([I::I32Add, I::I64Load(mem(0, 3)), I::I64Store(mem(0, 3))]);
    f.ops([
        I::LocalGet(high),
        I::LocalGet(word),
        I::I32Add,
        I::LocalGet(swapped),
        I::I64Store(mem(0, 3)),
    ]);
    add(&mut f, word, 8);
    f.ops([I::Br(0), I::End, I::End]);
    f.ops([I::LocalGet(low), I::LocalGet(slot), I::I32Add, I::LocalSet(low)]);
    f.ops([I::LocalGet(high), I::LocalGet(slot), I::I32Sub, I::LocalSet(high)]);
    f.ops([I::Br(0), I::End, I::End]);
    f
}
