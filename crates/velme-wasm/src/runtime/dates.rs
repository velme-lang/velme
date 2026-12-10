//! Calendar arithmetic on the day number carried in an integer Number slot (R-BLT-32–37).

use super::*;
use crate::abi::FRAME_MARSHAL;
use velme_builtins::Date;

pub(crate) const ISO_BYTES: i32 = 10;
pub(crate) const INVALID_DAY: i32 = Date::MIN_DAY - 1;
const ISO_FIELDS: [(i32, i32); 3] = [(0, 4), (5, 2), (8, 2)];
const ISO_SEPARATORS: [u32; 2] = [4, 7];

/// Sign/magnitude integer Number -> i32. The caller bounds the magnitude before narrowing.
pub(super) fn integer() -> Func {
    let mut f = Func::new(&[I64, I64], &[I32]);
    f.ops([I::I32Const(0), I::LocalGet(0), I::I32WrapI64, I::I32Sub]);
    f.ops([
        I::LocalGet(0),
        I::I32WrapI64,
        I::LocalGet(1),
        I::I64Const(0),
        I::I64LtS,
        I::Select,
    ]);
    f
}

pub(super) fn number() -> Func {
    let mut f = Func::new(&[I32], &[I64, I64]);
    let sign = f.local(I64);
    f.ops([
        I::LocalGet(0),
        I::I64ExtendI32S,
        I::I64Const(63),
        I::I64ShrS,
        I::LocalSet(sign),
    ]);
    f.ops([
        I::LocalGet(0),
        I::I64ExtendI32S,
        I::LocalGet(sign),
        I::I64Xor,
        I::LocalGet(sign),
        I::I64Sub,
    ]);
    f.ops([I::LocalGet(sign), I::I64Const(i64::MIN), I::I64And]);
    f
}

/// Civil-from-days. In the supported range the shifted day is nonnegative, so unsigned division is floor.
pub(super) fn civil() -> Func {
    let mut f = Func::new(&[I32], &[I32; 3]);
    let [days, era, day_of_era, year_of_era, day_of_year, march_month, month] = [(); 7].map(|()| f.local(I32));
    f.ops([I::LocalGet(0), I::I32Const(719_468), I::I32Add, I::LocalSet(days)]);
    f.ops([I::LocalGet(days), I::I32Const(146_097), I::I32DivU, I::LocalSet(era)]);
    f.ops([
        I::LocalGet(days),
        I::I32Const(146_097),
        I::I32RemU,
        I::LocalTee(day_of_era),
    ]);
    for (divisor, op) in [(1460, I::I32Sub), (36_524, I::I32Add), (146_096, I::I32Sub)] {
        f.ops([I::LocalGet(day_of_era), I::I32Const(divisor), I::I32DivU, op]);
    }
    f.ops([I::I32Const(365), I::I32DivU, I::LocalSet(year_of_era)]);
    f.ops([
        I::LocalGet(day_of_era),
        I::LocalGet(year_of_era),
        I::I32Const(365),
        I::I32Mul,
        I::I32Sub,
    ]);
    f.ops([I::LocalGet(year_of_era), I::I32Const(4), I::I32DivU, I::I32Sub]);
    f.ops([
        I::LocalGet(year_of_era),
        I::I32Const(100),
        I::I32DivU,
        I::I32Add,
        I::LocalSet(day_of_year),
    ]);
    f.ops([
        I::LocalGet(day_of_year),
        I::I32Const(5),
        I::I32Mul,
        I::I32Const(2),
        I::I32Add,
    ]);
    f.ops([
        I::I32Const(153),
        I::I32DivU,
        I::LocalTee(march_month),
        I::I32Const(2),
        I::I32Add,
    ]);
    f.ops([
        I::I32Const(12),
        I::I32RemU,
        I::I32Const(1),
        I::I32Add,
        I::LocalSet(month),
    ]);
    f.ops([
        I::LocalGet(era),
        I::I32Const(400),
        I::I32Mul,
        I::LocalGet(year_of_era),
        I::I32Add,
    ]);
    f.ops([
        I::LocalGet(month),
        I::I32Const(2),
        I::I32LeU,
        I::I32Add,
        I::LocalGet(month),
    ]);
    f.ops([
        I::LocalGet(day_of_year),
        I::LocalGet(march_month),
        I::I32Const(153),
        I::I32Mul,
    ]);
    f.ops([
        I::I32Const(2),
        I::I32Add,
        I::I32Const(5),
        I::I32DivU,
        I::I32Sub,
        I::I32Const(1),
        I::I32Add,
    ]);
    f
}

/// Days-from-civil for already checked parts. The March-based year is at least zero.
pub(super) fn day_number() -> Func {
    let mut f = Func::new(&[I32; 3], &[I32]);
    let [year, era, year_of_era] = [(); 3].map(|()| f.local(I32));
    f.ops([
        I::LocalGet(0),
        I::LocalGet(1),
        I::I32Const(2),
        I::I32LeU,
        I::I32Sub,
        I::LocalTee(year),
    ]);
    f.ops([I::I32Const(400), I::I32DivU, I::LocalSet(era)]);
    f.ops([
        I::LocalGet(year),
        I::I32Const(400),
        I::I32RemU,
        I::LocalSet(year_of_era),
    ]);
    f.ops([I::LocalGet(era), I::I32Const(146_097), I::I32Mul]);
    f.ops([I::LocalGet(year_of_era), I::I32Const(365), I::I32Mul, I::I32Add]);
    f.ops([I::LocalGet(year_of_era), I::I32Const(4), I::I32DivU, I::I32Add]);
    f.ops([I::LocalGet(year_of_era), I::I32Const(100), I::I32DivU, I::I32Sub]);
    f.ops([I::LocalGet(1), I::I32Const(9), I::I32Add, I::I32Const(12), I::I32RemU]);
    f.ops([
        I::I32Const(153),
        I::I32Mul,
        I::I32Const(2),
        I::I32Add,
        I::I32Const(5),
        I::I32DivU,
        I::I32Add,
    ]);
    f.ops([I::LocalGet(2), I::I32Add, I::I32Const(719_469), I::I32Sub]);
    f
}

pub(super) fn month_length() -> Func {
    let mut f = Func::new(&[I32; 2], &[I32]);
    f.ops([
        I::LocalGet(1),
        I::I32Const(2),
        I::I32Eq,
        I::If(wasm_encoder::BlockType::Result(wasm_encoder::ValType::I32)),
    ]);
    f.op(I::I32Const(28));
    for divisor in [4, 100, 400] {
        f.ops([I::LocalGet(0), I::I32Const(divisor), I::I32RemU, I::I32Eqz]);
        if divisor == 100 {
            f.ops([I::I32Eqz, I::I32And]);
        }
    }
    f.ops([I::I32Or, I::I32Add, I::Else]);
    // One bit per month (January at bit 1), set for every 31-day month.
    f.ops([
        I::I32Const(30),
        I::I32Const(0x15aa),
        I::LocalGet(1),
        I::I32ShrU,
        I::I32Const(1),
        I::I32And,
        I::I32Add,
        I::End,
    ]);
    f
}

pub(super) fn checked_day() -> Func {
    let mut f = Func::new(&[I32; 3], &[I32]);
    for (part, max) in [(0, 9999), (1, 12)] {
        f.ops([
            I::LocalGet(part),
            I::I32Const(1),
            I::I32Sub,
            I::I32Const(max),
            I::I32GeU,
            I::If(Empty),
        ]);
        f.ops([I::I32Const(INVALID_DAY), I::Return, I::End]);
    }
    f.ops([
        I::LocalGet(2),
        I::I32Const(1),
        I::I32Sub,
        I::LocalGet(0),
        I::LocalGet(1),
    ]);
    f.ops([I::Call(Rt::DateMonthLength.index()), I::I32GeU, I::If(Empty)]);
    f.ops([I::I32Const(INVALID_DAY), I::Return, I::End]);
    f.get(&[0, 1, 2]);
    f.op(I::Call(Rt::DateDay.index()));
    f
}

pub(super) fn read_digits() -> Func {
    let mut f = Func::new(&[I32; 2], &[I32]);
    let [n, digit] = [(); 2].map(|()| f.local(I32));
    f.ops([
        I::Loop(Empty),
        I::LocalGet(0),
        I::I32Load8U(mem(0, 0)),
        I::I32Const(48),
        I::I32Sub,
    ]);
    f.ops([
        I::LocalTee(digit),
        I::I32Const(9),
        I::I32GtU,
        I::If(Empty),
        I::I32Const(-1),
        I::Return,
        I::End,
    ]);
    f.ops([
        I::LocalGet(n),
        I::I32Const(10),
        I::I32Mul,
        I::LocalGet(digit),
        I::I32Add,
        I::LocalSet(n),
    ]);
    f.ops([I::LocalGet(0), I::I32Const(1), I::I32Add, I::LocalSet(0)]);
    f.ops([
        I::LocalGet(1),
        I::I32Const(1),
        I::I32Sub,
        I::LocalTee(1),
        I::BrIf(0),
        I::End,
        I::LocalGet(n),
    ]);
    f
}

/// Read 10 bytes, after the caller has checked the length.
pub(super) fn read_iso() -> Func {
    let mut f = Func::new(&[I32], &[I32]);
    for offset in ISO_SEPARATORS {
        f.ops([
            I::LocalGet(0),
            I::I32Load8U(mem(offset, 0)),
            I::I32Const(i32::from(b'-')),
            I::I32Ne,
            I::If(Empty),
        ]);
        f.ops([I::I32Const(INVALID_DAY), I::Return, I::End]);
    }
    for (offset, width) in ISO_FIELDS {
        f.ops([
            I::LocalGet(0),
            I::I32Const(offset),
            I::I32Add,
            I::I32Const(width),
            I::Call(Rt::DateReadDigits.index()),
        ]);
    }
    f.op(I::Call(Rt::DateCheckedDay.index()));
    f
}

/// Write fixed-width ASCII digits at a checked destination, least significant first.
pub(super) fn write_digits() -> Func {
    let mut f = Func::new(&[I32; 3], &[]);
    f.ops([
        I::Loop(Empty),
        I::LocalGet(2),
        I::I32Const(1),
        I::I32Sub,
        I::LocalSet(2),
    ]);
    f.ops([
        I::LocalGet(1),
        I::LocalGet(2),
        I::I32Add,
        I::LocalGet(0),
        I::I32Const(10),
        I::I32RemU,
    ]);
    f.ops([I::I32Const(48), I::I32Add, I::I32Store8(mem(0, 0))]);
    f.ops([
        I::LocalGet(0),
        I::I32Const(10),
        I::I32DivU,
        I::LocalSet(0),
        I::LocalGet(2),
        I::BrIf(0),
        I::End,
    ]);
    f
}

pub(super) fn write_iso() -> Func {
    let mut f = Func::new(&[I32; 2], &[]);
    let [year, month, day] = [(); 3].map(|()| f.local(I32));
    f.ops([I::LocalGet(0), I::Call(Rt::DateCivil.index())]);
    f.set(&[year, month, day]);
    for (part, (offset, width)) in [year, month, day].into_iter().zip(ISO_FIELDS) {
        f.ops([
            I::LocalGet(part),
            I::LocalGet(1),
            I::I32Const(offset),
            I::I32Add,
            I::I32Const(width),
        ]);
        f.op(I::Call(Rt::DateWriteDigits.index()));
    }
    for offset in ISO_SEPARATORS {
        f.ops([
            I::LocalGet(1),
            I::I32Const(i32::from(b'-')),
            I::I32Store8(mem(offset, 0)),
        ]);
    }
    f
}

/// The host renders the diagnostic from the original canonical arguments in the active frame.
fn bad_date(f: &mut Func, reason: Reason, words: u32) {
    for word in 0..words {
        f.ops([I::I32Const(0), I::I32Load(mem(BASE_TOP, 2)), I::LocalGet(word)]);
        f.op(I::I64Store(mem(FRAME_MARSHAL + 8 * word, 3)));
    }
    trap(f, reason);
}

pub(super) fn construct() -> Func {
    let mut f = Func::new(&[I64; 6], &[I64; 2]);
    for (lo, bound) in [(0, 9999), (2, 12), (4, 31)] {
        // The high word must have no sign, fraction or extra magnitude bits.
        f.ops([
            I::LocalGet(lo + 1),
            I::I64Eqz,
            I::I32Eqz,
            I::LocalGet(lo),
            I::I64Const(bound),
            I::I64GtU,
            I::I32Or,
        ]);
        f.op(I::If(Empty));
        bad_date(&mut f, Reason::InvalidDate, 6);
        f.op(I::End);
    }
    for lo in [0, 2, 4] {
        f.ops([I::LocalGet(lo), I::I32WrapI64]);
    }
    f.op(I::Call(Rt::DateCheckedDay.index()));
    let day = f.local(I32);
    f.ops([I::LocalTee(day), I::I32Const(INVALID_DAY), I::I32Eq, I::If(Empty)]);
    bad_date(&mut f, Reason::InvalidDate, 6);
    f.ops([I::End, I::LocalGet(day), I::Call(Rt::DateNumber.index())]);
    f
}

pub(super) enum Shift {
    Days,
    Months,
    Years,
}

pub(super) fn shift(shift: Shift) -> Func {
    let mut f = Func::new(&[I64; 4], &[I64; 2]);
    let [offset, date] = [(); 2].map(|()| f.local(I32));
    let (reason, span) = match shift {
        Shift::Days => (Reason::InvalidAddDays, Date::MAX_DAY - Date::MIN_DAY),
        Shift::Months => (Reason::InvalidAddMonths, 9999 * 12 - 1),
        Shift::Years => (Reason::InvalidAddYears, 9998),
    };
    f.ops([I::LocalGet(3), I::I64Const(i64::MAX), I::I64And, I::I64Eqz, I::I32Eqz]);
    f.ops([I::LocalGet(2), size(span as u64), I::I64GtU, I::I32Or, I::If(Empty)]);
    bad_date(&mut f, reason, 4);
    f.op(I::End);
    f.get(&[2, 3]);
    f.ops([I::Call(Rt::DateInteger.index()), I::LocalSet(offset)]);
    f.get(&[0, 1]);
    f.op(I::Call(Rt::DateInteger.index()));
    if reason == Reason::InvalidAddDays {
        f.ops([
            I::LocalGet(offset),
            I::I32Add,
            I::LocalTee(date),
            I::I32Const(Date::MIN_DAY),
            I::I32Sub,
        ]);
        f.ops([I::I32Const(span), I::I32GtU, I::If(Empty)]);
        bad_date(&mut f, reason, 4);
        f.ops([I::End, I::LocalGet(date)]);
    } else {
        let [year, month, day, target, length] = [(); 5].map(|()| f.local(I32));
        f.op(I::Call(Rt::DateCivil.index()));
        f.set(&[year, month, day]);
        f.ops([
            I::LocalGet(year),
            I::I32Const(12),
            I::I32Mul,
            I::LocalGet(month),
            I::I32Add,
            I::I32Const(1),
            I::I32Sub,
        ]);
        f.op(I::LocalGet(offset));
        if reason == Reason::InvalidAddYears {
            f.ops([I::I32Const(12), I::I32Mul]);
        }
        f.ops([I::I32Add, I::LocalTee(target), I::I32Const(12), I::I32Sub]);
        f.ops([I::I32Const(12 * 9999), I::I32GeU, I::If(Empty)]);
        bad_date(&mut f, reason, 4);
        f.op(I::End);
        f.ops([I::LocalGet(target), I::I32Const(12), I::I32DivU, I::LocalSet(year)]);
        f.ops([
            I::LocalGet(target),
            I::I32Const(12),
            I::I32RemU,
            I::I32Const(1),
            I::I32Add,
            I::LocalSet(month),
        ]);
        f.get(&[year, month]);
        f.ops([I::Call(Rt::DateMonthLength.index()), I::LocalSet(length)]);
        f.get(&[year, month, day, length, day, length]);
        f.ops([I::I32LtU, I::Select, I::Call(Rt::DateDay.index())]);
    }
    f.op(I::Call(Rt::DateNumber.index()));
    f
}

pub(super) fn months_between() -> Func {
    let mut f = Func::new(&[I32; 2], &[I32]);
    let a = [(); 3].map(|()| f.local(I32));
    let b = [(); 3].map(|()| f.local(I32));
    let months = f.local(I32);
    for (at, parts) in [(0, &a), (1, &b)] {
        f.ops([I::LocalGet(at), I::Call(Rt::DateCivil.index())]);
        f.set(parts);
    }
    f.get(&[b[0], a[0]]);
    f.ops([I::I32Sub, I::I32Const(12), I::I32Mul]);
    f.get(&[b[1], a[1]]);
    f.ops([
        I::I32Sub,
        I::I32Add,
        I::LocalTee(months),
        I::LocalGet(months),
        I::I32Const(0),
        I::I32GtS,
    ]);
    f.get(&[b[2], a[2]]);
    f.ops([I::I32LtS, I::I32And, I::I32Sub]);
    f.ops([I::LocalGet(months), I::I32Const(0), I::I32LtS]);
    f.get(&[b[2], a[2]]);
    f.ops([I::I32GtS, I::I32And, I::I32Add]);
    f
}
