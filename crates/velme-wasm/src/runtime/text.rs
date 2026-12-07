//! Text/CSV runtime functions (R-BLT-23–30, R-SBX-05). Count before charging and writing; no scratch frames.

use super::*;
use crate::abi::FRAME_MARSHAL;

fn add(f: &mut Func, at: u32, n: i32) {
    f.ops([I::LocalGet(at), I::I32Const(n), I::I32Add, I::LocalSet(at)]);
}

fn input(f: &mut Func, len: u32) {
    f.ops([
        I::LocalGet(len),
        I::I64ExtendI32U,
        I::Call(Rt::Blocks.index()),
        I::Call(Rt::ChargeFuel.index()),
    ]);
}

fn product(f: &mut Func, a: u32, b: u32) {
    f.ops([
        I::LocalGet(a),
        I::I64ExtendI32U,
        I::LocalGet(b),
        I::I64ExtendI32U,
        I::I64Const(1),
        I::LocalGet(b),
        I::Select,
        I::I64Mul,
        I::Call(Rt::Blocks.index()),
        I::Call(Rt::ChargeFuel.index()),
    ]);
}

fn finish_text(f: &mut Func, len: u32, output_fuel: bool) {
    if output_fuel {
        f.ops([
            I::LocalGet(len),
            I::Call(Rt::Blocks.index()),
            I::Call(Rt::ChargeFuel.index()),
        ]);
    }
    f.ops([
        I::LocalGet(len),
        I::Call(Rt::TextBytes.index()),
        I::Call(Rt::ChargeMemory.index()),
    ]);
}

fn marshal(f: &mut Func, values: &[u32]) {
    for (i, value) in values.iter().enumerate() {
        f.ops([
            I::I32Const(0),
            I::I32Load(mem(BASE_TOP, 2)),
            I::LocalGet(*value),
            I::I64Store(mem(FRAME_MARSHAL + i as u32 * 8, 3)),
        ]);
    }
}

/// UTF-8 is already validated at the ABI boundary. Decode scalars without a Unicode library table (R-BLT-23).
pub(super) fn trim_bounds() -> Func {
    let mut f = Func::new(&[I32, I32], &[I32, I32]);
    let [i, start, last, c, width, k, white] = [(); 7].map(|()| f.local(I32));
    open_loop(&mut f, i, 1);
    f.ops([
        I::LocalGet(0),
        I::LocalGet(i),
        I::I32Add,
        I::I32Load8U(mem(0, 0)),
        I::LocalSet(c),
        I::I32Const(1),
        I::LocalSet(width),
    ]);
    f.ops([I::LocalGet(c), I::I32Const(128), I::I32GeU, I::If(Empty)]);
    f.ops([
        I::I32Const(2),
        I::LocalSet(width),
        I::LocalGet(c),
        I::I32Const(224),
        I::I32GeU,
        I::If(Empty),
    ]);
    f.ops([
        I::I32Const(3),
        I::LocalSet(width),
        I::LocalGet(c),
        I::I32Const(240),
        I::I32GeU,
        I::If(Empty),
    ]);
    f.ops([I::I32Const(4), I::LocalSet(width), I::End, I::End]);
    f.ops([
        I::LocalGet(c),
        I::I32Const(127),
        I::LocalGet(width),
        I::I32ShrU,
        I::I32And,
        I::LocalSet(c),
        I::I32Const(1),
        I::LocalSet(k),
        I::Block(Empty),
        I::Loop(Empty),
    ]);
    f.ops([I::LocalGet(k), I::LocalGet(width), I::I32GeU, I::BrIf(1)]);
    f.ops([
        I::LocalGet(c),
        I::I32Const(6),
        I::I32Shl,
        I::LocalGet(0),
        I::LocalGet(i),
        I::I32Add,
        I::LocalGet(k),
        I::I32Add,
        I::I32Load8U(mem(0, 0)),
        I::I32Const(63),
        I::I32And,
        I::I32Or,
        I::LocalSet(c),
    ]);
    add(&mut f, k, 1);
    f.ops([I::Br(0), I::End, I::End, I::End]);
    f.ops([I::LocalGet(c), I::I32Const(9), I::I32Sub, I::I32Const(4), I::I32LeU]);
    f.ops([
        I::LocalGet(c),
        I::I32Const(0x2000),
        I::I32Sub,
        I::I32Const(10),
        I::I32LeU,
        I::I32Or,
    ]);
    for cp in [0x20, 0x85, 0xa0, 0x1680, 0x2028, 0x2029, 0x202f, 0x205f, 0x3000] {
        f.ops([I::LocalGet(c), I::I32Const(cp), I::I32Eq, I::I32Or]);
    }
    f.op(I::LocalSet(white));
    f.ops([
        I::LocalGet(white),
        I::If(Empty),
        I::LocalGet(start),
        I::LocalGet(i),
        I::I32Eq,
        I::If(Empty),
    ]);
    f.ops([
        I::LocalGet(i),
        I::LocalGet(width),
        I::I32Add,
        I::LocalSet(start),
        I::End,
        I::Else,
    ]);
    f.ops([I::LocalGet(i), I::LocalGet(width), I::I32Add, I::LocalSet(last), I::End]);
    f.ops([
        I::LocalGet(i),
        I::LocalGet(width),
        I::I32Add,
        I::LocalSet(i),
        I::Br(0),
        I::End,
        I::End,
    ]);
    f.ops([
        I::LocalGet(0),
        I::LocalGet(start),
        I::I32Add,
        I::LocalGet(last),
        I::LocalGet(start),
        I::I32Sub,
        I::I32Const(0),
        I::LocalGet(last),
        I::LocalGet(start),
        I::I32GeU,
        I::Select,
    ]);
    f
}

pub(super) fn transform(kind: u8) -> Func {
    let mut f = Func::new(&[I32, I32], &[I32, I32]);
    input(&mut f, 1);
    if kind == 0 {
        f.ops([
            I::LocalGet(0),
            I::LocalGet(1),
            I::Call(Rt::TrimBounds.index()),
            I::LocalSet(1),
            I::LocalSet(0),
        ]);
    }
    let len = f.local(I64);
    f.ops([I::LocalGet(1), I::I64ExtendI32U, I::LocalSet(len)]);
    finish_text(&mut f, len, false);
    if kind == 0 {
        f.get(&[0, 1]);
    } else {
        let [out, i, c] = [(); 3].map(|()| f.local(I32));
        f.ops([I::LocalGet(len), I::Call(Rt::Bump.index()), I::LocalSet(out)]);
        open_loop(&mut f, i, 1);
        f.ops([
            I::LocalGet(0),
            I::LocalGet(i),
            I::I32Add,
            I::I32Load8U(mem(0, 0)),
            I::LocalSet(c),
        ]);
        let (first, shift) = if kind == 1 { (65, 32) } else { (97, -32) };
        f.ops([
            I::LocalGet(c),
            I::I32Const(first),
            I::I32Sub,
            I::I32Const(25),
            I::I32LeU,
            I::If(Empty),
        ]);
        add(&mut f, c, shift);
        f.op(I::End);
        f.ops([
            I::LocalGet(out),
            I::LocalGet(i),
            I::I32Add,
            I::LocalGet(c),
            I::I32Store8(mem(0, 0)),
        ]);
        close_loop(&mut f, i);
        f.get(&[out, 1]);
    }
    f
}

pub(super) fn identity() -> Func {
    let mut f = Func::new(&[I32, I32], &[I32, I32]);
    input(&mut f, 1);
    f.get(&[0, 1]);
    f
}

pub(super) fn predicate(kind: u8) -> Func {
    let mut f = Func::new(&[I32, I32, I32, I32], &[I32]);
    if kind == 2 {
        product(&mut f, 1, 3);
        f.get(&[0, 1, 2, 3]);
        f.ops([I::Call(Rt::Search.index()), I::I32Const(-1), I::I32Ne]);
    } else {
        input(&mut f, 3);
        f.ops([
            I::LocalGet(3),
            I::LocalGet(1),
            I::I32GtU,
            I::If(Empty),
            I::I32Const(0),
            I::Return,
            I::End,
        ]);
        f.op(I::LocalGet(0));
        if kind == 1 {
            f.ops([I::LocalGet(1), I::LocalGet(3), I::I32Sub, I::I32Add]);
        }
        let at = f.local(I32);
        let i = f.local(I32);
        f.op(I::LocalSet(at));
        open_loop(&mut f, i, 3);
        f.ops([
            I::LocalGet(at),
            I::LocalGet(i),
            I::I32Add,
            I::I32Load8U(mem(0, 0)),
            I::LocalGet(2),
            I::LocalGet(i),
            I::I32Add,
            I::I32Load8U(mem(0, 0)),
            I::I32Ne,
            I::If(Empty),
            I::I32Const(0),
            I::Return,
            I::End,
        ]);
        close_loop(&mut f, i);
        f.op(I::I32Const(1));
    }
    f
}

pub(super) fn replace() -> Func {
    let mut f = Func::new(&[I32, I32, I32, I32, I32, I32], &[I32, I32]);
    let [j, last, count, out, dst, part] = [(); 6].map(|()| f.local(I32));
    let len = f.local(I64);
    product(&mut f, 1, 3);
    f.ops([I::LocalGet(3), I::I32Eqz, I::If(Empty)]);
    trap(&mut f, Reason::EmptyReplacement);
    f.op(I::End);
    super::json::search_matches(&mut f, (0, 1, 2, 3), (j, last), &|f| add(f, count, 1));
    f.ops([
        I::LocalGet(1),
        I::I64ExtendI32U,
        I::LocalGet(count),
        I::I64ExtendI32U,
        I::LocalGet(3),
        I::I64ExtendI32U,
        I::I64Mul,
        I::I64Sub,
        I::LocalGet(count),
        I::I64ExtendI32U,
        I::LocalGet(5),
        I::I64ExtendI32U,
        I::I64Mul,
        I::I64Add,
        I::LocalSet(len),
    ]);
    finish_text(&mut f, len, true);
    f.ops([
        I::LocalGet(len),
        I::Call(Rt::Bump.index()),
        I::LocalTee(out),
        I::LocalSet(dst),
    ]);
    let copy_part = |f: &mut Func, end: u32| {
        f.ops([
            I::LocalGet(end),
            I::LocalGet(last),
            I::I32Sub,
            I::LocalSet(part),
            I::LocalGet(dst),
            I::LocalGet(0),
            I::LocalGet(last),
            I::I32Add,
            I::LocalGet(part),
            COPY,
            I::LocalGet(dst),
            I::LocalGet(part),
            I::I32Add,
            I::LocalSet(dst),
        ]);
    };
    super::json::search_matches(&mut f, (0, 1, 2, 3), (j, last), &|f| {
        copy_part(f, j);
        f.ops([
            I::LocalGet(dst),
            I::LocalGet(4),
            I::LocalGet(5),
            COPY,
            I::LocalGet(dst),
            I::LocalGet(5),
            I::I32Add,
            I::LocalSet(dst),
        ]);
    });
    copy_part(&mut f, 1);
    f.ops([I::LocalGet(out), I::LocalGet(len), I::I32WrapI64]);
    f
}

pub(super) fn join() -> Func {
    let mut f = Func::new(&[I32, I32, I32, I32], &[I32, I32]);
    let [i, at, out, dst, n] = [(); 5].map(|()| f.local(I32));
    let len = f.local(I64);
    f.ops([I::LocalGet(1), I::I64ExtendI32U, I::Call(Rt::ChargeFuel.index())]);
    f.ops([
        I::LocalGet(1),
        I::If(Empty),
        I::LocalGet(1),
        I::I32Const(1),
        I::I32Sub,
        I::I64ExtendI32U,
        I::LocalGet(3),
        I::I64ExtendI32U,
        I::I64Mul,
        I::LocalSet(len),
        I::End,
    ]);
    open_loop(&mut f, i, 1);
    f.ops([
        I::LocalGet(0),
        I::LocalGet(i),
        I::I32Const(8),
        I::I32Mul,
        I::I32Add,
        I::I32Load(mem(4, 2)),
        I::I64ExtendI32U,
        I::LocalGet(len),
        I::I64Add,
        I::LocalSet(len),
    ]);
    close_loop(&mut f, i);
    finish_text(&mut f, len, true);
    f.ops([
        I::LocalGet(len),
        I::Call(Rt::Bump.index()),
        I::LocalTee(out),
        I::LocalSet(dst),
        I::I32Const(0),
        I::LocalSet(i),
    ]);
    open_loop(&mut f, i, 1);
    f.ops([
        I::LocalGet(i),
        I::If(Empty),
        I::LocalGet(dst),
        I::LocalGet(2),
        I::LocalGet(3),
        COPY,
        I::LocalGet(dst),
        I::LocalGet(3),
        I::I32Add,
        I::LocalSet(dst),
        I::End,
    ]);
    f.ops([
        I::LocalGet(0),
        I::LocalGet(i),
        I::I32Const(8),
        I::I32Mul,
        I::I32Add,
        I::LocalSet(at),
    ]);
    f.ops([
        I::LocalGet(at),
        I::I32Load(mem(4, 2)),
        I::LocalSet(n),
        I::LocalGet(dst),
        I::LocalGet(at),
        I::I32Load(mem(0, 2)),
        I::LocalGet(n),
        COPY,
        I::LocalGet(dst),
        I::LocalGet(n),
        I::I32Add,
        I::LocalSet(dst),
    ]);
    close_loop(&mut f, i);
    f.ops([I::LocalGet(out), I::LocalGet(len), I::I32WrapI64]);
    f
}

/// One CSV scanner for both passes: `(text, len, slots, text_dst) -> (count, logical_bytes)`.
/// A zero slots pointer measures. The four states are START, PLAIN, QUOTED, QUOTE_SEEN (R-BLT-25).
pub(super) fn csv_scan() -> Func {
    let mut f = Func::new(&[I32, I32, I32, I32], &[I32, I64]);
    let [i, c, state, count, field, start, cell, append] = [(); 8].map(|()| f.local(I32));
    let bytes = f.local(I64);
    f.ops([
        size(HEADER_BYTES),
        I::LocalSet(bytes),
        I::LocalGet(3),
        I::LocalSet(start),
    ]);
    // Remove exactly one terminal line ending.
    f.ops([
        I::LocalGet(1),
        I::If(Empty),
        I::LocalGet(0),
        I::LocalGet(1),
        I::I32Add,
        I::I32Const(1),
        I::I32Sub,
        I::I32Load8U(mem(0, 0)),
        I::LocalSet(c),
    ]);
    f.ops([I::LocalGet(c), I::I32Const(10), I::I32Eq, I::If(Empty)]);
    add(&mut f, 1, -1);
    f.ops([
        I::LocalGet(1),
        I::If(Empty),
        I::LocalGet(0),
        I::LocalGet(1),
        I::I32Add,
        I::I32Const(1),
        I::I32Sub,
        I::I32Load8U(mem(0, 0)),
        I::I32Const(13),
        I::I32Eq,
        I::If(Empty),
    ]);
    add(&mut f, 1, -1);
    f.ops([
        I::End,
        I::End,
        I::Else,
        I::LocalGet(c),
        I::I32Const(13),
        I::I32Eq,
        I::If(Empty),
    ]);
    add(&mut f, 1, -1);
    f.ops([I::End, I::End, I::End]);
    let emit = |f: &mut Func| {
        f.ops([
            I::LocalGet(bytes),
            I::LocalGet(field),
            I::I64ExtendI32U,
            I::Call(Rt::TextBytes.index()),
            I::I64Add,
            I::LocalSet(bytes),
        ]);
        f.ops([
            I::LocalGet(2),
            I::If(Empty),
            I::LocalGet(2),
            I::LocalGet(count),
            I::I32Const(8),
            I::I32Mul,
            I::I32Add,
            I::LocalTee(cell),
            I::LocalGet(start),
            I::I32Store(mem(0, 2)),
            I::LocalGet(cell),
            I::LocalGet(field),
            I::I32Store(mem(4, 2)),
            I::End,
        ]);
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
        f.ops([I::I32Const(0), I::LocalSet(field), I::LocalGet(3), I::LocalSet(start)]);
    };
    open_loop(&mut f, i, 1);
    f.ops([
        I::I32Const(0),
        I::LocalSet(append),
        I::LocalGet(0),
        I::LocalGet(i),
        I::I32Add,
        I::I32Load8U(mem(0, 0)),
        I::LocalSet(c),
    ]);
    f.ops([
        I::LocalGet(c),
        I::I32Const(44),
        I::I32Eq,
        I::LocalGet(state),
        I::I32Const(2),
        I::I32Ne,
        I::I32And,
        I::If(Empty),
    ]);
    emit(&mut f);
    f.ops([
        I::I32Const(0),
        I::LocalSet(state),
        I::Else,
        I::LocalGet(c),
        I::I32Const(34),
        I::I32Eq,
        I::If(Empty),
    ]);
    f.ops([
        I::LocalGet(state),
        I::I32Eqz,
        I::If(Empty),
        I::I32Const(2),
        I::LocalSet(state),
        I::Else,
    ]);
    f.ops([
        I::LocalGet(state),
        I::I32Const(2),
        I::I32Eq,
        I::If(Empty),
        I::I32Const(3),
        I::LocalSet(state),
        I::Else,
    ]);
    f.ops([
        I::I32Const(1),
        I::LocalSet(append),
        I::LocalGet(state),
        I::I32Const(3),
        I::I32Eq,
        I::If(Empty),
        I::I32Const(2),
        I::LocalSet(state),
        I::End,
        I::End,
        I::End,
        I::Else,
    ]);
    f.ops([
        I::I32Const(1),
        I::LocalSet(append),
        I::LocalGet(state),
        I::I32Const(2),
        I::I32Ne,
        I::If(Empty),
        I::I32Const(1),
        I::LocalSet(state),
        I::End,
        I::End,
        I::End,
    ]);
    f.ops([
        I::LocalGet(append),
        I::If(Empty),
        I::LocalGet(2),
        I::If(Empty),
        I::LocalGet(3),
        I::LocalGet(c),
        I::I32Store8(mem(0, 0)),
        I::End,
    ]);
    add(&mut f, 3, 1);
    add(&mut f, field, 1);
    f.op(I::End);
    close_loop(&mut f, i);
    emit(&mut f);
    f.get(&[count, bytes]);
    f
}

pub(super) fn split_csv() -> Func {
    let mut f = Func::new(&[I32, I32], &[I32, I32]);
    let [count, list, dst] = [(); 3].map(|()| f.local(I32));
    let bytes = f.local(I64);
    // Request before the prepaid input charge: a positive grant must end in a Velme limit failure (D-234).
    f.ops([I::LocalGet(1), I::Call(Import::ScanWork.index())]);
    input(&mut f, 1);
    f.ops([
        I::LocalGet(0),
        I::LocalGet(1),
        I::I32Const(0),
        I::I32Const(0),
        I::Call(Rt::CsvScan.index()),
        I::LocalSet(bytes),
        I::LocalSet(count),
    ]);
    f.ops([
        I::LocalGet(count),
        I::I64ExtendI32U,
        I::Call(Rt::ChargeFuel.index()),
        I::LocalGet(bytes),
        I::Call(Rt::ChargeMemory.index()),
        I::LocalGet(bytes),
        I::Call(Rt::Bump.index()),
        I::LocalTee(list),
        I::LocalGet(bytes),
        I::I64Store(mem(0, 3)),
    ]);
    add(&mut f, list, LIST_PREFIX.cast_signed());
    f.ops([
        I::LocalGet(list),
        I::LocalGet(count),
        I::I32Const(8),
        I::I32Mul,
        I::I32Add,
        I::LocalSet(dst),
    ]);
    f.get(&[0, 1, list, dst]);
    f.ops([
        I::Call(Rt::CsvScan.index()),
        I::Drop,
        I::Drop,
        I::LocalGet(list),
        I::LocalGet(count),
    ]);
    f
}

pub(super) fn parse_number() -> Func {
    let mut f = Func::new(&[I32, I32], &[I32, I64, I64]);
    let [end, status] = [(); 2].map(|()| f.local(I32));
    let [lo, hi] = [(); 2].map(|()| f.local(I64));
    input(&mut f, 1);
    f.ops([
        I::LocalGet(0),
        I::LocalGet(1),
        I::Call(Rt::TrimBounds.index()),
        I::LocalSet(1),
        I::LocalSet(0),
    ]);
    f.ops([I::LocalGet(0), I::LocalGet(1), I::I32Add, I::LocalSet(end)]);
    f.get(&[0, end]);
    f.ops([
        I::Call(Rt::LenientNumber.index()),
        I::LocalSet(hi),
        I::LocalSet(lo),
        I::LocalSet(status),
        I::Drop,
    ]);
    f.ops([I::LocalGet(status), I::I32Const(1), I::I32Ne, I::If(Empty)]);
    invalid_number(&mut f);
    f.ops([I::End, I::I32Const(1), I::LocalGet(lo), I::LocalGet(hi)]);
    f
}

fn whole(f: &mut Func, hi: u32, reason: Reason) {
    f.ops([
        I::LocalGet(hi),
        I::I64Const(0xff_0000_0000),
        I::I64And,
        I::I64Eqz,
        I::I32Eqz,
        I::If(Empty),
    ]);
    trap(f, reason);
    f.op(I::End);
}

/// Clamp an integer bound to [0, n], counting negative bounds from the back.
pub(super) fn bound() -> Func {
    let mut f = Func::new(&[I64, I64, I32], &[I32]);
    let negative = f.local(I32);
    f.ops([I::LocalGet(1), I::I64Const(0), I::I64LtS, I::LocalSet(negative)]);
    f.ops([
        I::LocalGet(1),
        I::I64Const(0xffff_ffff),
        I::I64And,
        I::I64Eqz,
        I::I32Eqz,
        I::LocalGet(0),
        I::LocalGet(2),
        I::I64ExtendI32U,
        I::I64GtU,
        I::I32Or,
        I::If(Empty),
    ]);
    f.ops([
        I::I32Const(0),
        I::LocalGet(2),
        I::LocalGet(negative),
        I::Select,
        I::Return,
        I::End,
    ]);
    f.ops([
        I::LocalGet(negative),
        I::If(wasm_encoder::BlockType::Result(wasm_encoder::ValType::I32)),
        I::LocalGet(2),
        I::LocalGet(0),
        I::I32WrapI64,
        I::I32Sub,
        I::Else,
        I::LocalGet(0),
        I::I32WrapI64,
        I::End,
    ]);
    f
}

pub(super) fn index() -> Func {
    let mut f = Func::new(&[I64, I64, I32], &[I32]);
    whole(&mut f, 1, Reason::FractionalIndex);
    f.ops([
        I::LocalGet(1),
        I::I64Const(0xffff_ffff),
        I::I64And,
        I::I64Eqz,
        I::I32Eqz,
        I::LocalGet(0),
        I::LocalGet(2),
        I::I64ExtendI32U,
        I::LocalGet(1),
        I::I64Const(0),
        I::I64LtS,
        I::I64ExtendI32U,
        I::I64Add,
        I::I64GeU,
        I::I32Or,
        I::If(Empty),
    ]);
    let n = f.local(I64);
    f.ops([I::LocalGet(2), I::I64ExtendI32U, I::LocalSet(n)]);
    marshal(&mut f, &[0, 1, n]);
    trap(&mut f, Reason::IndexOutOfRange);
    f.ops([
        I::End,
        I::LocalGet(0),
        I::LocalGet(1),
        I::LocalGet(2),
        I::Call(Rt::Bound.index()),
    ]);
    f
}

pub(super) fn slice_bounds() -> Func {
    let mut f = Func::new(&[I64, I64, I64, I64, I32], &[I32, I32]);
    whole(&mut f, 1, Reason::FractionalBound);
    whole(&mut f, 3, Reason::FractionalBound);
    f.ops([
        I::LocalGet(0),
        I::LocalGet(1),
        I::LocalGet(4),
        I::Call(Rt::Bound.index()),
        I::LocalGet(2),
        I::LocalGet(3),
        I::LocalGet(4),
        I::Call(Rt::Bound.index()),
    ]);
    f
}

/// Unsigned 96-bit division by ten, in 32-bit limbs; returns quotient and remainder.
pub(super) fn div_ten() -> Func {
    let mut f = Func::new(&[I64, I64], &[I64, I64, I64]);
    let [high, mid, low, carry] = [(); 4].map(|()| f.local(I64));
    f.ops([
        I::LocalGet(1),
        I::I64Const(10),
        I::I64DivU,
        I::LocalSet(high),
        I::LocalGet(1),
        I::I64Const(10),
        I::I64RemU,
        I::I64Const(32),
        I::I64Shl,
        I::LocalGet(0),
        I::I64Const(32),
        I::I64ShrU,
        I::I64Or,
        I::LocalSet(carry),
    ]);
    f.ops([
        I::LocalGet(carry),
        I::I64Const(10),
        I::I64DivU,
        I::LocalSet(mid),
        I::LocalGet(carry),
        I::I64Const(10),
        I::I64RemU,
        I::I64Const(32),
        I::I64Shl,
        I::LocalGet(0),
        I::I64Const(0xffff_ffff),
        I::I64And,
        I::I64Or,
        I::LocalSet(carry),
    ]);
    f.ops([
        I::LocalGet(carry),
        I::I64Const(10),
        I::I64DivU,
        I::LocalSet(low),
        I::LocalGet(low),
        I::LocalGet(mid),
        I::I64Const(32),
        I::I64Shl,
        I::I64Or,
        I::LocalGet(high),
        I::LocalGet(carry),
        I::I64Const(10),
        I::I64RemU,
    ]);
    f
}

pub(super) fn round_places() -> Func {
    let mut f = Func::new(&[I64, I64, I64, I64, I32], &[I64, I64]);
    let [scale, negative, sticky, up] = [(); 4].map(|()| f.local(I32));
    let [lo, hi, rem, qlo, qhi] = [(); 5].map(|()| f.local(I64));
    f.ops([
        I::LocalGet(3),
        I::I64Eqz,
        I::I32Eqz,
        I::LocalGet(2),
        I::I64Const(28),
        I::I64GtU,
        I::I32Or,
        I::If(Empty),
    ]);
    marshal(&mut f, &[0, 1, 2, 3]);
    trap(&mut f, Reason::InvalidPlaces);
    f.op(I::End);
    f.ops([
        I::LocalGet(1),
        I::I64Const(32),
        I::I64ShrU,
        I::I32WrapI64,
        I::I32Const(255),
        I::I32And,
        I::LocalSet(scale),
        I::LocalGet(1),
        I::I64Const(0),
        I::I64LtS,
        I::LocalSet(negative),
    ]);
    f.ops([
        I::LocalGet(scale),
        I::I64ExtendI32U,
        I::LocalGet(2),
        I::I64LeU,
        I::If(Empty),
        I::LocalGet(0),
        I::LocalGet(1),
        I::Return,
        I::End,
    ]);
    f.ops([
        I::LocalGet(0),
        I::LocalSet(lo),
        I::LocalGet(1),
        I::I64Const(0xffff_ffff),
        I::I64And,
        I::LocalSet(hi),
    ]);
    f.ops([I::Block(Empty), I::Loop(Empty)]);
    f.ops([
        I::LocalGet(scale),
        I::I64ExtendI32U,
        I::LocalGet(2),
        I::I64LeU,
        I::BrIf(1),
    ]);
    f.ops([
        I::LocalGet(sticky),
        I::LocalGet(rem),
        I::I64Eqz,
        I::I32Eqz,
        I::I32Or,
        I::LocalSet(sticky),
    ]);
    f.ops([
        I::LocalGet(lo),
        I::LocalGet(hi),
        I::Call(Rt::DivTen.index()),
        I::LocalSet(rem),
        I::LocalSet(hi),
        I::LocalSet(lo),
    ]);
    add(&mut f, scale, -1);
    f.ops([I::Br(0), I::End, I::End]);
    // half_up, half_even, half_down, up, down, ceiling, floor.
    for mode in 0..7 {
        f.ops([I::LocalGet(4), I::I32Const(mode), I::I32Eq, I::If(Empty)]);
        match mode {
            0 => f.ops([I::LocalGet(rem), I::I64Const(5), I::I64GeU]),
            1 | 2 => {
                f.ops([
                    I::LocalGet(rem),
                    I::I64Const(5),
                    I::I64GtU,
                    I::LocalGet(rem),
                    I::I64Const(5),
                    I::I64Eq,
                    I::LocalGet(sticky),
                ]);
                if mode == 1 {
                    f.ops([I::LocalGet(lo), I::I32WrapI64, I::I32Const(1), I::I32And, I::I32Or]);
                }
                f.ops([I::I32And, I::I32Or]);
            }
            4 => f.op(I::I32Const(0)),
            _ => {
                f.ops([I::LocalGet(rem), I::I64Eqz, I::I32Eqz, I::LocalGet(sticky), I::I32Or]);
                if mode >= 5 {
                    f.op(I::LocalGet(negative));
                    if mode == 5 {
                        f.op(I::I32Eqz);
                    }
                    f.op(I::I32And);
                }
            }
        }
        f.ops([I::LocalSet(up), I::End]);
    }
    f.ops([
        I::LocalGet(up),
        I::If(Empty),
        I::LocalGet(lo),
        I::I64Const(1),
        I::I64Add,
        I::LocalTee(lo),
        I::I64Eqz,
        I::If(Empty),
        I::LocalGet(hi),
        I::I64Const(1),
        I::I64Add,
        I::LocalSet(hi),
        I::End,
        I::End,
    ]);
    // Canonicalize fractional trailing zeros without losing a digit when the remainder is nonzero.
    f.ops([
        I::Block(Empty),
        I::Loop(Empty),
        I::LocalGet(scale),
        I::I32Eqz,
        I::BrIf(1),
    ]);
    f.ops([
        I::LocalGet(lo),
        I::LocalGet(hi),
        I::Call(Rt::DivTen.index()),
        I::LocalSet(rem),
        I::LocalSet(qhi),
        I::LocalSet(qlo),
        I::LocalGet(rem),
        I::I64Eqz,
        I::I32Eqz,
        I::BrIf(1),
    ]);
    f.ops([I::LocalGet(qlo), I::LocalSet(lo), I::LocalGet(qhi), I::LocalSet(hi)]);
    add(&mut f, scale, -1);
    f.ops([I::Br(0), I::End, I::End]);
    f.ops([
        I::LocalGet(lo),
        I::LocalGet(hi),
        I::I64Or,
        I::I64Eqz,
        I::If(Empty),
        I::I64Const(0),
        I::I64Const(0),
        I::Return,
        I::End,
    ]);
    f.ops([
        I::LocalGet(lo),
        I::LocalGet(hi),
        I::LocalGet(scale),
        I::I64ExtendI32U,
        I::I64Const(32),
        I::I64Shl,
        I::I64Or,
        I::LocalGet(negative),
        I::I64ExtendI32U,
        I::I64Const(63),
        I::I64Shl,
        I::I64Or,
    ]);
    f
}

pub(super) fn to_fixed() -> Func {
    let mut f = Func::new(&[I64, I64, I64, I64], &[I32, I32]);
    let [at, raw, out, n, i, current, dot] = [(); 7].map(|()| f.local(I32));
    let [lo, hi, len] = [(); 3].map(|()| f.local(I64));
    f.ops([
        I::LocalGet(0),
        I::LocalGet(1),
        I::LocalGet(2),
        I::LocalGet(3),
        I::I32Const(0),
        I::Call(Rt::RoundPlaces.index()),
        I::LocalSet(hi),
        I::LocalSet(lo),
    ]);
    f.ops([
        I::I32Const(0),
        I::I32Load(mem(BASE_TOP, 2)),
        I::I32Const(FRAME_MARSHAL.cast_signed()),
        I::I32Add,
        I::LocalSet(at),
        I::LocalGet(lo),
        I::LocalGet(hi),
        I::LocalGet(at),
        I::Call(Import::ToText.index()),
        I::LocalSet(raw),
    ]);
    // A canonical Number's scale is the number of fractional digits its plain rendering has.
    f.ops([
        I::LocalGet(hi),
        I::I64Const(32),
        I::I64ShrU,
        I::I32WrapI64,
        I::I32Const(255),
        I::I32And,
        I::LocalSet(current),
    ]);
    f.ops([
        I::LocalGet(2),
        I::I64Eqz,
        I::I32Eqz,
        I::LocalGet(current),
        I::I32Eqz,
        I::I32And,
        I::LocalSet(dot),
    ]);
    f.ops([
        I::LocalGet(raw),
        I::LocalGet(dot),
        I::I32Add,
        I::LocalGet(2),
        I::I32WrapI64,
        I::LocalGet(current),
        I::I32Sub,
        I::I32Add,
        I::LocalTee(n),
        I::I64ExtendI32U,
        I::LocalSet(len),
    ]);
    finish_text(&mut f, len, true);
    f.ops([
        I::LocalGet(len),
        I::Call(Rt::Bump.index()),
        I::LocalTee(out),
        I::LocalGet(at),
        I::LocalGet(raw),
        COPY,
    ]);
    f.ops([
        I::LocalGet(dot),
        I::If(Empty),
        I::LocalGet(out),
        I::LocalGet(raw),
        I::I32Add,
        I::I32Const(46),
        I::I32Store8(mem(0, 0)),
        I::End,
        I::LocalGet(raw),
        I::LocalGet(dot),
        I::I32Add,
        I::LocalSet(i),
    ]);
    f.ops([
        I::Block(Empty),
        I::Loop(Empty),
        I::LocalGet(i),
        I::LocalGet(n),
        I::I32GeU,
        I::BrIf(1),
    ]);
    f.ops([
        I::LocalGet(out),
        I::LocalGet(i),
        I::I32Add,
        I::I32Const(48),
        I::I32Store8(mem(0, 0)),
    ]);
    close_loop(&mut f, i);
    f.get(&[out, n]);
    f
}
