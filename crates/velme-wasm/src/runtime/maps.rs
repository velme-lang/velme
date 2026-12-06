//! Indexed maps: canonical key order and frame-only merge sorting (D-214, D-219).

use super::*;
use crate::abi::MAP_PREFIX;

pub(super) fn sort(map: bool) -> Func {
    let (area, n, descending) = (0, 1, 2);
    let mut f = Func::new(if map { &[I32; 4] } else { &[I32; 3] }, &[]);
    let [from, to, width, low, mid, high, a, b, k, c] = [(); 10].map(|()| f.local(I32));
    // The order after the `n` keys, and the spare buffer after it (`abi::sort_order`, `abi::sort_spare`).
    let at = |f: &mut Func, per_item: u32, into: u32| {
        f.ops([I::LocalGet(area), I::LocalGet(n)]);
        if map {
            f.ops([
                I::LocalGet(2),
                I::I32Const((per_item - sort_order(1)).cast_signed()),
                I::I32Add,
            ]);
        } else {
            f.op(I::I32Const(per_item.cast_signed()));
        }
        f.ops([I::I32Mul, I::I32Add, I::LocalSet(into)]);
    };
    at(&mut f, sort_order(1), from);
    at(&mut f, sort_spare(1), to);
    f.ops([I::I32Const(0), I::LocalSet(k)]);
    open_loop(&mut f, k, n);
    f.ops([I::LocalGet(from), I::LocalGet(k), I::I32Const(4), I::I32Mul, I::I32Add]);
    f.ops([I::LocalGet(k), I::I32Store(mem(0, 2))]);
    close_loop(&mut f, k);
    // The `i32` at index `at` of the buffer `buffer`.
    let index = |f: &mut Func, buffer: u32, at: u32| {
        f.ops([
            I::LocalGet(buffer),
            I::LocalGet(at),
            I::I32Const(4),
            I::I32Mul,
            I::I32Add,
        ]);
    };
    // `min(x + width, n)`, into `into`.
    let step = |f: &mut Func, x: u32, into: u32| {
        f.ops([I::LocalGet(x), I::LocalGet(width), I::I32Add, I::LocalTee(into)]);
        f.ops([
            I::LocalGet(n),
            I::LocalGet(into),
            I::LocalGet(n),
            I::I32LtU,
            I::Select,
            I::LocalSet(into),
        ]);
    };
    f.ops([I::I32Const(1), I::LocalSet(width)]);
    f.ops([I::Block(Empty), I::Loop(Empty)]);
    f.ops([I::LocalGet(width), I::LocalGet(n), I::I32GeU, I::BrIf(1)]);
    f.ops([I::I32Const(0), I::LocalSet(low)]);
    f.ops([I::Block(Empty), I::Loop(Empty)]);
    f.ops([I::LocalGet(low), I::LocalGet(n), I::I32GeU, I::BrIf(1)]);
    step(&mut f, low, mid);
    step(&mut f, mid, high);
    f.ops([I::LocalGet(low), I::LocalSet(a), I::LocalGet(mid), I::LocalSet(b)]);
    f.ops([I::LocalGet(low), I::LocalSet(k)]);
    open_loop(&mut f, k, high);
    // Take from the right run only when the left is used up, or the right key sorts strictly first.
    f.ops([
        I::LocalGet(a),
        I::LocalGet(mid),
        I::I32GeU,
        I::If(wasm_encoder::BlockType::Result(wasm_encoder::ValType::I32)),
    ]);
    f.op(I::I32Const(1));
    f.op(I::Else);
    f.ops([
        I::LocalGet(b),
        I::LocalGet(high),
        I::I32GeU,
        I::If(wasm_encoder::BlockType::Result(wasm_encoder::ValType::I32)),
    ]);
    f.op(I::I32Const(0));
    f.op(I::Else);
    for run in [b, a] {
        index(&mut f, from, run);
        f.ops([I::I32Load(mem(0, 2)), I::LocalSet(c)]);
        if map {
            f.ops([I::LocalGet(area), I::LocalGet(c), I::LocalGet(2), I::I32Mul, I::I32Add]);
        } else {
            number_at(&mut f, area, c);
        }
    }
    if map {
        f.ops([I::LocalGet(3), I::Call(Rt::MapCmp.index()), I::I32Const(0), I::I32LtS]);
    } else {
        f.ops([I::Call(Rt::NumCmp.index()), I::LocalSet(c)]);
        f.ops([I::LocalGet(c), I::I32Const(0), I::I32GtS]);
        f.ops([I::LocalGet(c), I::I32Const(0), I::I32LtS]);
        f.ops([I::LocalGet(descending), I::Select]);
    }
    f.ops([I::End, I::End]);
    f.op(I::If(Empty));
    index(&mut f, to, k);
    index(&mut f, from, b);
    f.ops([I::I32Load(mem(0, 2)), I::I32Store(mem(0, 2))]);
    f.ops([I::LocalGet(b), I::I32Const(1), I::I32Add, I::LocalSet(b)]);
    f.op(I::Else);
    index(&mut f, to, k);
    index(&mut f, from, a);
    f.ops([I::I32Load(mem(0, 2)), I::I32Store(mem(0, 2))]);
    f.ops([I::LocalGet(a), I::I32Const(1), I::I32Add, I::LocalSet(a)]);
    f.op(I::End);
    close_loop(&mut f, k);
    f.ops([
        I::LocalGet(low),
        I::LocalGet(width),
        I::I32Const(2),
        I::I32Mul,
        I::I32Add,
        I::LocalSet(low),
    ]);
    f.ops([I::Br(0), I::End, I::End]);
    // The merged runs are the next pass's input.
    f.ops([I::LocalGet(from), I::LocalGet(to), I::LocalSet(from), I::LocalSet(to)]);
    f.ops([I::LocalGet(width), I::I32Const(2), I::I32Mul, I::LocalSet(width)]);
    f.ops([I::Br(0), I::End, I::End]);
    // The caller reads the order where it started.
    at(&mut f, sort_order(1), to);
    f.ops([I::LocalGet(to), I::LocalGet(from), I::I32Ne, I::If(Empty)]);
    f.ops([
        I::LocalGet(to),
        I::LocalGet(from),
        I::LocalGet(n),
        I::I32Const(4),
        I::I32Mul,
        COPY,
    ]);
    f.op(I::End);
    f
}

/// Keys are canonical. Number bit order is internal, not language numeric order (runtime/31 §3).
pub(super) fn compare() -> Func {
    let (a, b, text) = (0, 1, 2);
    let mut f = Func::new(&[I32; 3], &[I32]);
    let [ap, bp, al, bl, i, x, y] = [(); 7].map(|()| f.local(I32));
    f.ops([I::LocalGet(text), I::I32Eqz, I::If(Empty)]);
    for offset in [0, 8] {
        f.ops([
            I::LocalGet(a),
            I::I64Load(mem(offset, 3)),
            I::LocalGet(b),
            I::I64Load(mem(offset, 3)),
            I::I64Ne,
            I::If(Empty),
        ]);
        f.ops([I::I32Const(-1), I::I32Const(1)]);
        f.ops([
            I::LocalGet(a),
            I::I64Load(mem(offset, 3)),
            I::LocalGet(b),
            I::I64Load(mem(offset, 3)),
            I::I64LtU,
            I::Select,
            I::Return,
            I::End,
        ]);
    }
    f.ops([I::I32Const(0), I::Return, I::End]);
    for (key, ptr, len) in [(a, ap, al), (b, bp, bl)] {
        f.ops([I::LocalGet(key), I::I32Load(mem(0, 2)), I::LocalSet(ptr)]);
        f.ops([I::LocalGet(key), I::I32Load(mem(4, 2)), I::LocalSet(len)]);
    }
    f.ops([I::I32Const(0), I::LocalSet(i), I::Block(Empty), I::Loop(Empty)]);
    f.ops([I::LocalGet(i), I::LocalGet(al), I::I32GeU, I::BrIf(1)]);
    f.ops([I::LocalGet(i), I::LocalGet(bl), I::I32GeU, I::BrIf(1)]);
    for (ptr, byte) in [(ap, x), (bp, y)] {
        f.ops([
            I::LocalGet(ptr),
            I::LocalGet(i),
            I::I32Add,
            I::I32Load8U(mem(0, 0)),
            I::LocalSet(byte),
        ]);
    }
    f.ops([I::LocalGet(x), I::LocalGet(y), I::I32Ne, I::If(Empty)]);
    f.ops([
        I::I32Const(-1),
        I::I32Const(1),
        I::LocalGet(x),
        I::LocalGet(y),
        I::I32LtU,
        I::Select,
        I::Return,
        I::End,
    ]);
    close_loop(&mut f, i);
    f.ops([
        I::LocalGet(al),
        I::LocalGet(bl),
        I::I32GtU,
        I::LocalGet(al),
        I::LocalGet(bl),
        I::I32LtU,
        I::I32Sub,
    ]);
    f
}

pub(super) fn find() -> Func {
    let (map, key, stride, text) = (0, 1, 2, 3);
    let mut f = Func::new(&[I32; 4], &[I32]);
    let [lo, hi, index, mid, position, cmp] = [(); 6].map(|()| f.local(I32));
    f.ops([I::LocalGet(map), I::I32Load(mem(8, 2)), I::LocalSet(hi)]);
    f.ops([
        I::LocalGet(map),
        I::I32Const(MAP_PREFIX.cast_signed()),
        I::I32Add,
        I::LocalGet(hi),
        I::LocalGet(stride),
        I::I32Mul,
        I::I32Add,
        I::LocalSet(index),
    ]);
    f.ops([I::I32Const(0), I::LocalSet(lo), I::Block(Empty), I::Loop(Empty)]);
    f.ops([I::LocalGet(lo), I::LocalGet(hi), I::I32GeU, I::BrIf(1)]);
    f.ops([
        I::LocalGet(lo),
        I::LocalGet(hi),
        I::I32Add,
        I::I32Const(1),
        I::I32ShrU,
        I::LocalSet(mid),
    ]);
    f.ops([
        I::LocalGet(index),
        I::LocalGet(mid),
        I::I32Const(4),
        I::I32Mul,
        I::I32Add,
        I::I32Load(mem(0, 2)),
        I::LocalSet(position),
    ]);
    f.ops([
        I::LocalGet(map),
        I::I32Const(MAP_PREFIX.cast_signed()),
        I::I32Add,
        I::LocalGet(position),
        I::LocalGet(stride),
        I::I32Mul,
        I::I32Add,
    ]);
    f.ops([
        I::LocalGet(key),
        I::LocalGet(text),
        I::Call(Rt::MapCmp.index()),
        I::LocalTee(cmp),
        I::I32Eqz,
        I::If(Empty),
    ]);
    f.ops([I::LocalGet(position), I::Return, I::End]);
    f.ops([I::LocalGet(cmp), I::I32Const(0), I::I32LtS, I::If(Empty)]);
    f.ops([
        I::LocalGet(mid),
        I::I32Const(1),
        I::I32Add,
        I::LocalSet(lo),
        I::Else,
        I::LocalGet(mid),
        I::LocalSet(hi),
        I::End,
    ]);
    f.ops([I::Br(0), I::End, I::End, I::I32Const(-1)]);
    f
}
