//! `decode` and `encode_json` as emitted code (`runtime/31` R-SBX-08, D-184): one routine per type reachable from
//! the value's type, which don't recurse, since types are not recursive (`language/11` R-TYP-18).
//!
//! `decode` reads its text at most twice, each byte a bounded number of steps whatever the type (`runtime/31` §6).
//! The first pass is the interpreter's `Evaluator::decode` step for step: it validates the text as the type, charges
//! 1 fuel a JSON value as it starts, pushes and grows the scratch-stack frames of its lists (`runtime/30` R-RUN-39,
//! D-184, D-197), fails a list past `max_list_size`, and works out the result's size, but allocates nothing. Only a
//! text that is a value of the type is charged that size, which is taken at once, and read again by the second pass,
//! which builds the value in no more memory than it is charged (R-SBX-19): from the bottom of what was taken, while
//! the items of each list still being read wait at its top, and are moved into their list once it ends. A member
//! name is found among a record's fields by its hash. A text that is `nothing` takes no memory at all.
//!
//! `encode_json` measures, then writes inside its one charge (R-BLT-14): the measure stops once the text would pass
//! the memory left, as `encode_canonical` does, so a value that shares its parts can't take unbounded work.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use velme_builtins::Value;
use velme_builtins::memory::{HEADER_BYTES, NUMBER_BYTES, OPTIONAL_BYTES};
use wasm_encoder::BlockType::Empty;
use wasm_encoder::Instruction as I;

use super::{Emitter, int, internal, size};
use crate::EmitError;
use crate::abi::{BASE_TOP, FRAME_MARSHAL, Import, LIST_ITEMS, Reason};
use crate::code::{G_HEAP, G_MEMORY, V, mem};
use crate::data::Const;
use crate::runtime::dates::{INVALID_DAY, ISO_BYTES};
use crate::runtime::json::{COMPARE, FALSE, HASH, NULL, TRUE, WRITE, fnv1a};
use crate::runtime::{COPY, Rt};
use crate::ty::Ty;

/// Bytes of the scratch frame a list of `decode` grows by for each item appended (`runtime/30` R-RUN-39).
const ITEM_BYTES: i32 = 24;

/// What a routine of `decode` is: the first pass, which validates and charges, or the second, which builds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Pass {
    Check,
    Build,
}

/// What a routine of `encode_json` is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Encode {
    Measure,
    Write,
}

/// `write_string` of `velme-ir` (R-IR-21): `name` as a JSON string, the key of a record's member.
fn json_string(name: &str) -> String {
    let mut out = String::from("\"");
    for c in name.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{0}'..='\u{1f}' => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

impl<'ir> Emitter<'ir> {
    /// The address and length of `text` in the data segment, placed once.
    fn placed(&mut self, text: &str) -> Result<(i32, i32), EmitError> {
        if let Some(found) = self.placed.get(text) {
            return Ok(*found);
        }
        let flat = self.data.flat(&Value::text(text), &Ty::Text, &self.types)?;
        let &[Const::I32(at), Const::I32(len)] = flat.as_slice() else {
            return Err(internal());
        };
        self.placed.insert(text.to_owned(), (at, len));
        Ok((at, len))
    }

    /// Validate the root here and delegate each value to Skip. The list frame holds
    /// (address, length) pairs until the entire document has passed (R-BLT-48).
    pub(super) fn json_pieces(&mut self, field: bool, limit: u32) -> Result<(), EmitError> {
        let [
            p,
            len,
            end,
            key,
            klen,
            name,
            nlen,
            hash,
            keep,
            start,
            frame,
            count,
            ptr,
            valid,
        ] = [(); 14].map(|()| self.f.local(V::I32));
        let total = self.f.local(V::I64);
        if field {
            self.f.set(&[key, klen]);
        }
        self.f.set(&[p, len]);
        self.f.ops([I::LocalGet(len), I::I64ExtendI32U]);
        self.call(Rt::Blocks);
        self.call(Rt::ChargeFuel);
        self.f
            .ops([I::LocalGet(p), I::LocalGet(len), I::I32Add, I::LocalSet(end)]);
        for local in [frame, count, ptr, valid] {
            self.f.ops([I::I32Const(0), I::LocalSet(local)]);
        }
        self.f.op(I::Block(Empty));
        self.space(p, end);
        self.peek(p, end);
        let (open, close) = if field { (123, 125) } else { (91, 93) };
        self.f.ops([I::I32Const(open), I::I32Ne, I::BrIf(0)]);
        self.step(p);
        self.call(Rt::Tick);
        self.f.op(I::I32Const(0));
        self.call(Rt::Push);
        self.f.op(I::LocalSet(frame));
        if field {
            self.f.op(I::I32Const(8));
            self.call(Rt::Grow);
        } else {
            self.f.ops([
                size(HEADER_BYTES),
                I::LocalSet(total),
                I::LocalGet(frame),
                int(crate::abi::FRAME_AREA),
                I::I32Add,
                I::LocalSet(ptr),
            ]);
        }
        self.space(p, end);
        self.f.op(I::Block(Empty));
        self.peek(p, end);
        self.f.ops([I::I32Const(close), I::I32Eq, I::BrIf(0), I::Loop(Empty)]);
        if field {
            self.member_name((p, end), (name, nlen, hash));
            self.f.ops([
                I::I32Eqz,
                I::BrIf(2),
                I::LocalGet(nlen),
                I::LocalGet(klen),
                I::I32Eq,
                I::LocalTee(keep),
                I::If(Empty),
            ]);
            self.f.ops([
                I::LocalGet(name),
                I::LocalGet(end),
                I::LocalGet(key),
                I::I32Const(COMPARE),
            ]);
            self.call(Rt::JsonString);
            self.f.ops([I::Drop, I::LocalSet(keep), I::Drop, I::Drop, I::End]);
            self.f.ops([
                I::LocalGet(keep),
                I::LocalGet(ptr),
                I::I32Eqz,
                I::I32Eqz,
                I::I32And,
                I::BrIf(2),
            ]);
            self.space(p, end);
            self.peek(p, end);
            self.f.ops([I::I32Const(58), I::I32Ne, I::BrIf(2)]);
            self.step(p);
            self.space(p, end);
        }
        self.f.ops([
            I::LocalGet(p),
            I::LocalTee(start),
            I::LocalGet(end),
            I::I32Const(i32::from(field)),
        ]);
        self.call(Rt::Skip);
        self.f.ops([
            I::I32Eqz,
            I::LocalSet(hash),
            I::LocalSet(p),
            I::LocalGet(hash),
            I::BrIf(2),
        ]);
        self.f
            .ops([I::LocalGet(p), I::LocalGet(start), I::I32Sub, I::LocalSet(len)]);
        if field {
            self.f.ops([
                I::LocalGet(keep),
                I::If(Empty),
                I::LocalGet(start),
                I::LocalSet(ptr),
                I::LocalGet(len),
                I::LocalSet(count),
                I::End,
            ]);
        } else {
            self.f.op(I::I32Const(ITEM_BYTES));
            self.call(Rt::Grow);
            self.store(&Ty::Text, ptr, 0, &[start, len], true)?;
            self.f
                .ops([I::LocalGet(ptr), I::I32Const(8), I::I32Add, I::LocalSet(ptr)]);
            self.step(count);
            self.f.ops([I::LocalGet(total), I::LocalGet(len), I::I64ExtendI32U]);
            self.call(Rt::TextBytes);
            self.f.ops([I::I64Add, I::LocalSet(total)]);
        }
        self.space(p, end);
        self.peek(p, end);
        self.f.ops([
            I::LocalTee(name),
            I::I32Const(close),
            I::I32Eq,
            I::BrIf(1),
            I::LocalGet(name),
            I::I32Const(44),
            I::I32Ne,
            I::BrIf(2),
        ]);
        self.step(p);
        if !field {
            self.f.ops([
                I::LocalGet(count),
                int(limit),
                I::I32Eq,
                I::If(Empty),
                size(u64::from(limit) + 1),
                I::I32Const(1),
            ]);
            self.call(Rt::TooLong);
            self.f.op(I::End);
        }
        self.space(p, end);
        self.f.ops([I::Br(0), I::End, I::End]);
        self.step(p);
        self.space(p, end);
        self.f.ops([I::LocalGet(p), I::LocalGet(end), I::I32Ne, I::BrIf(0)]);
        if field {
            self.f.ops([
                I::LocalGet(ptr),
                I::I32Eqz,
                I::BrIf(0),
                I::LocalGet(count),
                I::I64ExtendI32U,
            ]);
            self.call(Rt::TextBytes);
        } else {
            self.f.op(I::LocalGet(total));
        }
        self.call(Rt::ChargeMemory);
        if !field {
            let list = self.new_list(I::LocalGet(count), 8, total);
            self.f.ops([
                I::LocalGet(list),
                I::LocalGet(frame),
                int(crate::abi::FRAME_AREA),
                I::I32Add,
                I::LocalGet(count),
                I::I32Const(8),
                I::I32Mul,
                COPY,
                I::LocalGet(list),
                I::LocalSet(ptr),
            ]);
            self.f.release(&[list]);
        }
        self.f.ops([
            I::I32Const(1),
            I::LocalSet(valid),
            I::End,
            I::LocalGet(frame),
            I::If(Empty),
            I::LocalGet(frame),
        ]);
        self.call(Rt::Pop);
        self.f.ops([
            I::End,
            I::LocalGet(valid),
            I::LocalGet(ptr),
            I::I32Const(0),
            I::LocalGet(valid),
            I::Select,
            I::LocalGet(count),
            I::I32Const(0),
            I::LocalGet(valid),
            I::Select,
        ]);
        self.f.release(&[
            p, len, end, key, klen, name, nlen, hash, keep, start, frame, count, ptr, valid, total,
        ]);
        Ok(())
    }

    /// `p = space(p, end)` in the function being emitted.
    fn space(&mut self, p: u32, end: u32) {
        self.f.ops([I::LocalGet(p), I::LocalGet(end)]);
        self.call(Rt::Space);
        self.f.op(I::LocalSet(p));
    }

    /// Pushes the byte at `p`, or 256 at `end`.
    fn peek(&mut self, p: u32, end: u32) {
        self.f
            .ops([I::LocalGet(p), I::LocalGet(end), I::I32LtU, I::If(super::ONE_I32)]);
        self.f.ops([
            I::LocalGet(p),
            I::I32Load8U(mem(0, 0)),
            I::Else,
            I::I32Const(256),
            I::End,
        ]);
    }

    /// `p += 1`.
    fn step(&mut self, p: u32) {
        self.f.ops([I::LocalGet(p), I::I32Const(1), I::I32Add, I::LocalSet(p)]);
    }

    /// Pushes whether the word `(word, len)` is at `p`, and moves `p` past it if it is.
    fn word(&mut self, p: u32, end: u32, (word, len): (i64, i32)) {
        self.f
            .ops([I::LocalGet(p), I::LocalGet(end), I::I64Const(word), I::I32Const(len)]);
        self.call(Rt::Word);
        self.f
            .ops([I::If(super::ONE_I32), I::LocalGet(p), I::I32Const(len), I::I32Add]);
        self.f
            .ops([I::LocalSet(p), I::I32Const(1), I::Else, I::I32Const(0), I::End]);
    }

    /// `Node::Decode`: `Evaluator::decode`. The node's unit is paid; then the text's blocks; then the first pass, and
    /// if the whole text is a value of `ty`, its size. A value in memory is charged that size, and that much memory
    /// is taken at once: the value is built from its bottom, and the items of the lists still being read wait at its
    /// top, the stack `items`, until each list's count is known. The result is a `T?`.
    pub(super) fn decode(&mut self, text: &'ir velme_ir::Node, ty: &velme_ir::Type) -> Result<(), EmitError> {
        let ty = self.types.resolve(ty)?;
        let check = self.decoder(&ty, Pass::Check)?;
        let build = self.decoder(&ty, Pass::Build)?;
        self.expr(text)?;
        let [ptr, len, end, p, ok, items, reserved] = [(); 7].map(|()| self.f.local(V::I32));
        let bytes = self.f.local(V::I64);
        self.f.set(&[ptr, len]);
        self.f.ops([I::LocalGet(len), I::I64ExtendI32U]);
        self.call(Rt::Blocks);
        self.call(Rt::ChargeFuel);
        self.f
            .ops([I::LocalGet(ptr), I::LocalGet(len), I::I32Add, I::LocalSet(end)]);
        self.f.ops([I::LocalGet(ptr), I::LocalGet(end), I::I32Const(0)]);
        self.f.op(I::I32Load(mem(BASE_TOP, 2)));
        self.f.call(check);
        self.f.ops([I::LocalSet(bytes), I::LocalSet(ok), I::LocalSet(p)]);
        // The whole text: nothing may follow the value but space.
        self.f.ops([I::LocalGet(ok), I::If(Empty)]);
        self.space(p, end);
        self.f
            .ops([I::LocalGet(p), I::LocalGet(end), I::I32Eq, I::LocalSet(ok), I::End]);
        let result = ty.clone().optional();
        let block = self.assembly.block(&self.types.flat(&result));
        self.f.ops([I::LocalGet(ok), I::If(block)]);
        // Its size, as `Evaluator::allocate_value` charges it: nothing for a scalar.
        let charged = matches!(ty, Ty::Text | Ty::List(_) | Ty::Record(_));
        if charged {
            self.f.op(I::LocalGet(bytes));
            self.call(Rt::ChargeMemory);
            self.f.op(I::LocalGet(bytes));
            self.call(Rt::Bump);
            self.f
                .ops([I::LocalTee(items), I::GlobalGet(G_HEAP), I::LocalSet(reserved)]);
            self.f
                .ops([I::GlobalSet(G_HEAP), I::LocalGet(items), I::LocalGet(bytes)]);
            self.f.ops([I::I32WrapI64, I::I32Add, I::LocalSet(items)]);
        }
        self.f.op(I::I32Const(1));
        if let Ty::Record(index) = ty {
            let slot = self.types.record(index)?.slot;
            let dst = self.f.local(V::I32);
            self.f.op(size(u64::from(slot)));
            self.call(Rt::Bump);
            self.f.ops([
                I::LocalSet(dst),
                I::LocalGet(ptr),
                I::LocalGet(end),
                I::LocalGet(items),
                I::LocalGet(dst),
            ]);
            self.f.call(build);
            self.f.ops([I::LocalSet(items), I::Drop, I::LocalGet(dst)]);
            self.f.release(&[dst]);
        } else {
            self.f.ops([I::LocalGet(ptr), I::LocalGet(end), I::LocalGet(items)]);
            self.f.call(build);
            let vals = self.pop(&ty);
            self.f.ops([I::LocalSet(items), I::Drop]);
            self.f.get(&vals);
            self.f.release(&vals);
        }
        if charged {
            // The memory after the value is what was taken for it.
            self.f.ops([I::LocalGet(reserved), I::GlobalSet(G_HEAP)]);
        }
        self.f.op(I::Else);
        self.zeros(&result);
        self.f.op(I::End);
        self.f.release(&[ptr, len, end, p, ok, items, reserved, bytes]);
        Ok(())
    }

    /// The routine of `pass` for `ty`: `Check` is `(p, end, top) -> (p, ok, bytes)`, `top` the top frame when the
    /// `decode` started and `bytes` the value's logical size; `Build` is `(p, end, items) -> (p, items, value…)`, or
    /// `(p, end, items, at) -> (p, items)` for a record, which it builds at `at`, `items` the top of the stack of
    /// items its lists wait on. Each starts by passing over space, as `Evaluator::value` does.
    fn decoder(&mut self, ty: &Ty, pass: Pass) -> Result<u32, EmitError> {
        let key = (ty.clone(), pass);
        if let Some(index) = self.decoders.get(&key) {
            return Ok(*index);
        }
        let index = self.assembly.reserve();
        self.decoders.insert(key, index);
        let (params, results): (Vec<V>, Vec<V>) = match (pass, ty) {
            (Pass::Check, _) => (vec![V::I32; 3], vec![V::I32, V::I32, V::I64]),
            (Pass::Build, Ty::Record(_)) => (vec![V::I32; 4], vec![V::I32; 2]),
            (Pass::Build, _) => {
                let mut results = vec![V::I32; 2];
                results.extend(self.types.flat(ty));
                (vec![V::I32; 3], results)
            }
        };
        let ty = ty.clone();
        self.helper(index, &params, &results, |e| match pass {
            Pass::Check => e.check(&ty),
            Pass::Build => e.build(&ty),
        })?;
        Ok(index)
    }

    /// Returns "not a value of the type" from a `Check` routine.
    /// The first pass has already established that the string decodes to at most ten bytes.
    fn read_json_date(&mut self, p: u32, end: u32, at: u32) {
        self.f.get(&[p, end, at]);
        self.f.op(I::I32Const(WRITE));
        self.call(Rt::JsonString);
        self.f.ops([I::Drop, I::Drop, I::Drop, I::LocalSet(p), I::LocalGet(at)]);
        self.call(Rt::DateReadIso);
    }

    fn not_a_value(&mut self) {
        self.f.ops([I::LocalGet(0), I::I32Const(0), I::I64Const(0), I::Return]);
    }

    /// The body of the `Check` routine for `ty`: `Evaluator::value`.
    fn check(&mut self, ty: &Ty) -> Result<(), EmitError> {
        let (p, end, top) = (0, 1, 2);
        let ok = self.f.local(V::I32);
        self.space(p, end);
        match ty {
            Ty::Map(..) | Ty::Entry(..) => return Err(internal()),
            Ty::Number => {
                self.f.ops([I::LocalGet(p), I::LocalGet(end)]);
                self.call(Rt::JsonNumber);
                self.f.ops([I::Drop, I::Drop, I::LocalSet(ok), I::LocalSet(p)]);
                self.f.ops([I::LocalGet(ok), I::I32Eqz, I::If(Empty)]);
                self.not_a_value();
                self.f.op(I::End);
                // A number costs its unit once it is known to be one; an inexact one is then `nothing`.
                self.call(Rt::Tick);
                self.f.ops([I::LocalGet(ok), I::I32Const(1), I::I32Ne, I::If(Empty)]);
                self.not_a_value();
                self.f.op(I::End);
                self.f.ops([I::LocalGet(p), I::I32Const(1), size(NUMBER_BYTES)]);
            }
            Ty::Date => {
                let [next, len, at] = [(); 3].map(|()| self.f.local(V::I32));
                self.f
                    .ops([I::LocalGet(p), I::LocalGet(end), I::I32Const(0), I::I32Const(WRITE)]);
                self.call(Rt::JsonString);
                self.f
                    .ops([I::Drop, I::LocalSet(ok), I::LocalSet(len), I::LocalSet(next)]);
                self.f.ops([I::LocalGet(ok), I::I32Eqz, I::If(Empty)]);
                self.not_a_value();
                self.f.op(I::End);
                // As in the interpreter, a well-formed JSON string pays for the value even if it isn't a Date.
                self.call(Rt::Tick);
                self.f
                    .ops([I::LocalGet(len), I::I32Const(ISO_BYTES), I::I32Ne, I::If(Empty)]);
                self.not_a_value();
                self.f.op(I::End);
                self.marshal();
                self.f.op(I::LocalSet(at));
                self.read_json_date(p, end, at);
                self.f.ops([I::I32Const(INVALID_DAY), I::I32Eq, I::If(Empty)]);
                self.not_a_value();
                self.f
                    .ops([I::End, I::LocalGet(next), I::I32Const(1), size(NUMBER_BYTES)]);
                self.f.release(&[next, len, at]);
            }
            Ty::Text => {
                let len = self.f.local(V::I32);
                self.f
                    .ops([I::LocalGet(p), I::LocalGet(end), I::I32Const(0), I::I32Const(WRITE)]);
                self.call(Rt::JsonString);
                self.f.ops([
                    I::Drop,
                    I::LocalSet(ok),
                    I::LocalSet(len),
                    I::LocalSet(p),
                    I::LocalGet(ok),
                ]);
                self.f.ops([I::I32Eqz, I::If(Empty)]);
                self.not_a_value();
                self.f.op(I::End);
                self.call(Rt::Tick);
                self.f
                    .ops([I::LocalGet(p), I::I32Const(1), I::LocalGet(len), I::I64ExtendI32U]);
                self.call(Rt::TextBytes);
            }
            Ty::Boolean | Ty::Nothing => {
                if *ty == Ty::Boolean {
                    self.word(p, end, TRUE);
                    self.f.ops([I::If(super::ONE_I32), I::I32Const(1), I::Else]);
                    self.word(p, end, FALSE);
                    self.f.op(I::End);
                } else {
                    self.word(p, end, NULL);
                }
                self.f.ops([I::I32Eqz, I::If(Empty)]);
                self.not_a_value();
                self.f.op(I::End);
                self.call(Rt::Tick);
                let bytes = self.types.fixed_bytes(ty).ok_or_else(internal)?;
                self.f.ops([I::LocalGet(p), I::I32Const(1), size(bytes)]);
            }
            Ty::Optional(of) => {
                self.word(p, end, NULL);
                self.f.op(I::If(Empty));
                self.call(Rt::Tick);
                self.f
                    .ops([I::LocalGet(p), I::I32Const(1), I::I64Const(0), I::Return, I::End]);
                let inner = self.decoder(of, Pass::Check)?;
                self.f.ops([I::LocalGet(p), I::LocalGet(end), I::LocalGet(top)]);
                self.f.call(inner);
            }
            Ty::List(of) => self.check_list(of)?,
            Ty::Record(index) => self.check_record(*index)?,
        }
        self.f.release(&[ok]);
        Ok(())
    }

    /// Pushes the item or field of type `ty` whose size `bytes` holds as its slot counts it: 8 more if `ty` is
    /// optional (`runtime/30` §7.1), added to `total`.
    fn add_slot_bytes(&mut self, total: u32, ty: &Ty, bytes: u32) {
        self.f.ops([I::LocalGet(total), I::LocalGet(bytes)]);
        self.call(Rt::SatAdd);
        if matches!(ty, Ty::Optional(_)) {
            self.f.op(size(OPTIONAL_BYTES));
            self.call(Rt::SatAdd);
        }
        self.f.op(I::LocalSet(total));
    }

    /// `Evaluator::decode_list` and `decode_items`: a frame of 64 bytes pushed at `[`, after its unit, that grows 24
    /// bytes for each item appended, once the count is within `max_list_size`, and pops when the list ends, failing
    /// or not.
    fn check_list(&mut self, of: &Ty) -> Result<(), EmitError> {
        let (p, end, top) = (0, 1, 2);
        let item = self.decoder(of, Pass::Check)?;
        let (frame, count, ok) = (self.f.local(V::I32), self.f.local(V::I32), self.f.local(V::I32));
        let (total, bytes) = (self.f.local(V::I64), self.f.local(V::I64));
        self.peek(p, end);
        self.f.ops([I::I32Const(91), I::I32Ne, I::If(Empty)]);
        self.not_a_value();
        self.f.op(I::End);
        self.step(p);
        self.call(Rt::Tick);
        self.f.op(I::I32Const(0));
        self.call(Rt::Push);
        self.f.op(I::LocalSet(frame));
        self.f.ops([
            size(HEADER_BYTES),
            I::LocalSet(total),
            I::I32Const(0),
            I::LocalSet(count),
        ]);
        self.space(p, end);
        self.peek(p, end);
        self.f.ops([I::I32Const(93), I::I32Eq, I::If(Empty)]);
        self.step(p);
        self.f.ops([I::Else, I::Loop(Empty)]);
        self.f.ops([I::LocalGet(p), I::LocalGet(end), I::LocalGet(top)]);
        self.f.call(item);
        self.f.ops([I::LocalSet(bytes), I::LocalSet(ok), I::LocalSet(p)]);
        let fail = |e: &mut Self| {
            e.f.op(I::LocalGet(frame));
            e.call(Rt::Pop);
            e.not_a_value();
        };
        self.f.ops([I::LocalGet(ok), I::I32Eqz, I::If(Empty)]);
        fail(self);
        self.f.op(I::End);
        self.step(count);
        self.f
            .ops([I::LocalGet(count), int(LIST_ITEMS), I::I32GtU, I::If(Empty)]);
        self.f.ops([I::LocalGet(count), I::I64ExtendI32U, I::I32Const(0)]);
        self.call(Rt::TooLong);
        self.f.ops([I::End, I::I32Const(ITEM_BYTES)]);
        self.call(Rt::Grow);
        self.add_slot_bytes(total, of, bytes);
        self.space(p, end);
        self.peek(p, end);
        self.f.ops([I::LocalTee(ok), I::I32Const(44), I::I32Eq, I::If(Empty)]);
        self.step(p);
        self.f.ops([
            I::Br(1),
            I::End,
            I::LocalGet(ok),
            I::I32Const(93),
            I::I32Ne,
            I::If(Empty),
        ]);
        fail(self);
        self.f.op(I::End);
        self.step(p);
        self.f.ops([I::End, I::End]);
        self.f.op(I::LocalGet(frame));
        self.call(Rt::Pop);
        self.f.ops([I::LocalGet(p), I::I32Const(1), I::LocalGet(total)]);
        self.f.release(&[frame, count, ok, total, bytes]);
        Ok(())
    }

    /// Reads the member name at `p` in [`HASH`] mode: `key` is where it starts, `len` its length once read and
    /// `hash` its [`fnv1a`]; pushes whether it is a JSON string.
    fn member_name(&mut self, (p, end): (u32, u32), (key, len, hash): (u32, u32, u32)) {
        self.f
            .ops([I::LocalGet(p), I::LocalSet(key), I::LocalGet(p), I::LocalGet(end)]);
        self.f.ops([I::I32Const(0), I::I32Const(HASH)]);
        self.call(Rt::JsonString);
        let ok = self.f.local(V::I32);
        self.f
            .ops([I::LocalSet(hash), I::LocalSet(ok), I::LocalSet(len), I::LocalSet(p)]);
        self.f.op(I::LocalGet(ok));
        self.f.release(&[ok]);
    }

    /// The member named at `key` (`len` bytes and `hash` once read) as the field of `index` it is among `candidates`,
    /// or none: a search over the candidates' hashes, sorted, then a comparison with each of the few names of that
    /// hash and length. What it costs a byte of the name doesn't grow with the record's fields (`runtime/31` §6).
    /// `found` runs for the field, `other` for any other member.
    fn json_member(
        &mut self,
        (key, end, len, hash): (u32, u32, u32, u32),
        index: usize,
        candidates: &[usize],
        found: &mut dyn FnMut(&mut Self, usize) -> Result<(), EmitError>,
        other: &mut dyn FnMut(&mut Self) -> Result<(), EmitError>,
    ) -> Result<(), EmitError> {
        let fields = self.types.record(index)?.fields.clone();
        let mut by_hash: BTreeMap<i32, Vec<usize>> = BTreeMap::new();
        for &i in candidates {
            let key = &fields.get(i).ok_or_else(internal)?.json_key;
            by_hash.entry(fnv1a(key.as_bytes())).or_default().push(i);
        }
        let buckets: Vec<(i32, Vec<usize>)> = by_hash.into_iter().collect();
        self.f.ops([I::Block(Empty), I::Block(Empty)]);
        if !buckets.is_empty() {
            self.member_tree((key, end, len, hash), &fields, &buckets, 0, found)?;
        }
        self.f.op(I::End);
        other(self)?;
        self.f.op(I::End);
        Ok(())
    }

    /// The search of [`Self::member`] over `buckets`, `depth` blocks inside the one an unknown member leaves.
    fn member_tree(
        &mut self,
        (key, end, len, hash): (u32, u32, u32, u32),
        fields: &[crate::ty::Field],
        buckets: &[(i32, Vec<usize>)],
        depth: u32,
        found: &mut dyn FnMut(&mut Self, usize) -> Result<(), EmitError>,
    ) -> Result<(), EmitError> {
        let [(value, names)] = buckets else {
            let (low, high) = buckets.split_at(buckets.len() / 2);
            let pivot = high.first().ok_or_else(internal)?.0;
            self.f
                .ops([I::LocalGet(hash), I::I32Const(pivot), I::I32LtS, I::If(Empty)]);
            self.member_tree((key, end, len, hash), fields, low, depth + 1, found)?;
            self.f.op(I::Else);
            self.member_tree((key, end, len, hash), fields, high, depth + 1, found)?;
            self.f.op(I::End);
            return Ok(());
        };
        self.f
            .ops([I::LocalGet(hash), I::I32Const(*value), I::I32Ne, I::BrIf(depth)]);
        let ok = self.f.local(V::I32);
        for &i in names {
            let field_key = &fields.get(i).ok_or_else(internal)?.json_key;
            let (at, bytes) = self.placed(field_key)?;
            self.f
                .ops([I::LocalGet(len), I::I32Const(bytes), I::I32Eq, I::If(Empty)]);
            self.f.ops([
                I::LocalGet(key),
                I::LocalGet(end),
                I::I32Const(at),
                I::I32Const(COMPARE),
            ]);
            self.call(Rt::JsonString);
            self.f.ops([
                I::Drop,
                I::LocalSet(ok),
                I::Drop,
                I::Drop,
                I::LocalGet(ok),
                I::If(Empty),
            ]);
            found(self, i)?;
            self.f.ops([I::Br(depth + 3), I::End, I::End]);
        }
        self.f.op(I::Br(depth));
        self.f.release(&[ok]);
        Ok(())
    }

    /// `Evaluator::decode_record`: every declared field exactly once, in any order, tracked in a bitset, and any
    /// other member walked by [`Rt::Skip`] on a frame of its own unless a list of the `decode` is open.
    fn check_record(&mut self, index: usize) -> Result<(), EmitError> {
        let (p, end, top) = (0, 1, 2);
        let fields = self.types.record(index)?.fields.clone();
        let words = fields.len().div_ceil(64);
        let seen: Vec<u32> = (0..words).map(|_| self.f.local(V::I64)).collect();
        let [key, len, hash, ok, frame] = [(); 5].map(|()| self.f.local(V::I32));
        let (total, bytes) = (self.f.local(V::I64), self.f.local(V::I64));
        self.peek(p, end);
        self.f.ops([I::I32Const(123), I::I32Ne, I::If(Empty)]);
        self.not_a_value();
        self.f.op(I::End);
        self.step(p);
        self.call(Rt::Tick);
        for &word in &seen {
            self.f.ops([I::I64Const(0), I::LocalSet(word)]);
        }
        self.f.ops([size(HEADER_BYTES), I::LocalSet(total)]);
        self.space(p, end);
        self.peek(p, end);
        self.f.ops([I::I32Const(125), I::I32Eq, I::If(Empty)]);
        self.step(p);
        self.f.ops([I::Else, I::Loop(Empty)]);
        self.space(p, end);
        self.member_name((p, end), (key, len, hash));
        self.f.ops([I::I32Eqz, I::If(Empty)]);
        self.not_a_value();
        self.f.op(I::End);
        self.space(p, end);
        self.peek(p, end);
        self.f.ops([I::I32Const(58), I::I32Ne, I::If(Empty)]);
        self.not_a_value();
        self.f.op(I::End);
        self.step(p);
        let all: Vec<usize> = (0..fields.len()).collect();
        let mut found = |e: &mut Self, i: usize| -> Result<(), EmitError> {
            let field = fields.get(i).ok_or_else(internal)?;
            let word = *seen.get(i / 64).ok_or_else(internal)?;
            let bit = 1i64 << (i % 64);
            // A declared field seen twice is `nothing`, before its value is read.
            e.f.ops([I::LocalGet(word), I::I64Const(bit), I::I64And, I::I64Const(0), I::I64Ne]);
            e.f.op(I::If(Empty));
            e.not_a_value();
            e.f.op(I::End);
            e.f.ops([I::LocalGet(word), I::I64Const(bit), I::I64Or, I::LocalSet(word)]);
            let inner = e.decoder(&field.ty, Pass::Check)?;
            e.f.ops([I::LocalGet(p), I::LocalGet(end), I::LocalGet(top)]);
            e.f.call(inner);
            e.f.ops([I::LocalSet(bytes), I::LocalSet(ok), I::LocalSet(p), I::LocalGet(ok)]);
            e.f.ops([I::I32Eqz, I::If(Empty)]);
            e.not_a_value();
            e.f.op(I::End);
            e.add_slot_bytes(total, &field.ty, bytes);
            Ok(())
        };
        // A member the type doesn't declare: on a frame of its own unless a list of this `decode` is open, whose
        // frame is then the top one (D-197).
        let mut other = |e: &mut Self| -> Result<(), EmitError> {
            e.f.ops([
                I::I32Const(0),
                I::LocalSet(frame),
                I::I32Const(0),
                I::I32Load(mem(BASE_TOP, 2)),
                I::LocalGet(top),
                I::I32Eq,
                I::If(Empty),
                I::I32Const(0),
            ]);
            e.call(Rt::Push);
            e.f.ops([I::LocalSet(frame), I::End, I::LocalGet(p), I::LocalGet(end)]);
            e.f.op(I::I32Const(0));
            e.call(Rt::Skip);
            e.f.ops([I::LocalSet(ok), I::LocalSet(p), I::LocalGet(frame), I::If(Empty)]);
            e.f.op(I::LocalGet(frame));
            e.call(Rt::Pop);
            e.f.ops([I::End, I::LocalGet(ok), I::I32Eqz, I::If(Empty)]);
            e.not_a_value();
            e.f.op(I::End);
            Ok(())
        };
        self.json_member((key, end, len, hash), index, &all, &mut found, &mut other)?;
        self.space(p, end);
        self.peek(p, end);
        self.f.ops([I::LocalTee(ok), I::I32Const(44), I::I32Eq, I::If(Empty)]);
        self.step(p);
        self.f.ops([
            I::Br(1),
            I::End,
            I::LocalGet(ok),
            I::I32Const(125),
            I::I32Ne,
            I::If(Empty),
        ]);
        self.not_a_value();
        self.f.op(I::End);
        self.step(p);
        self.f.ops([I::End, I::End]);
        if self.versions.api_json() {
            for (i, field) in fields.iter().enumerate() {
                let word = *seen.get(i / 64).ok_or_else(internal)?;
                self.f.ops([
                    I::LocalGet(word),
                    I::I64Const(1i64 << (i % 64)),
                    I::I64And,
                    I::I64Eqz,
                    I::If(Empty),
                ]);
                if matches!(field.ty, Ty::Optional(_)) {
                    self.call(Rt::Tick);
                    self.f
                        .ops([I::LocalGet(total), size(OPTIONAL_BYTES), I::I64Add, I::LocalSet(total)]);
                } else {
                    self.not_a_value();
                }
                self.f.op(I::End);
            }
        } else {
            // A declared field never seen is `nothing`.
            for (w, &word) in seen.iter().enumerate() {
                let in_word = fields.len() - 64 * w;
                let all = if in_word >= 64 { -1 } else { (1i64 << in_word) - 1 };
                self.f
                    .ops([I::LocalGet(word), I::I64Const(all), I::I64Ne, I::If(Empty)]);
                self.not_a_value();
                self.f.op(I::End);
            }
        }
        self.f.ops([I::LocalGet(p), I::I32Const(1), I::LocalGet(total)]);
        self.f.release(&seen);
        self.f.release(&[key, len, hash, ok, frame]);
        self.f.release(&[total, bytes]);
        Ok(())
    }

    /// `p` past the value at `p`, which `Build` doesn't read: no fuel nor scratch stack, the text being valid.
    fn pass_over(&mut self, p: u32, end: u32) {
        self.space(p, end);
        self.f.ops([I::LocalGet(p), I::LocalGet(end)]);
        self.call(Rt::Extent);
        self.f.ops([I::Drop, I::LocalSet(p)]);
    }

    /// The members of the record of `index` at `p`, in a text known to be valid: `found` reads each of `fields`,
    /// and any other member is passed over. `p` ends past the `}`.
    fn read_members(
        &mut self,
        index: usize,
        fields: &[usize],
        found: &mut dyn FnMut(&mut Self, usize) -> Result<(), EmitError>,
    ) -> Result<(), EmitError> {
        let (p, end) = (0, 1);
        let [key, len, hash] = [(); 3].map(|()| self.f.local(V::I32));
        self.step(p);
        self.space(p, end);
        self.peek(p, end);
        self.f.ops([I::I32Const(125), I::I32Eq, I::If(Empty)]);
        self.step(p);
        self.f.ops([I::Else, I::Loop(Empty)]);
        self.space(p, end);
        if fields.is_empty() {
            self.pass_over(p, end);
        } else {
            self.member_name((p, end), (key, len, hash));
            self.f.op(I::Drop);
        }
        self.space(p, end);
        self.step(p);
        let mut other = |e: &mut Self| -> Result<(), EmitError> {
            e.pass_over(p, end);
            Ok(())
        };
        if fields.is_empty() {
            other(self)?;
        } else {
            self.json_member((key, end, len, hash), index, fields, found, &mut other)?;
        }
        self.space(p, end);
        self.peek(p, end);
        self.step(p);
        self.f.ops([I::I32Const(44), I::I32Eq, I::BrIf(0), I::End, I::End]);
        self.f.release(&[key, len, hash]);
        Ok(())
    }

    /// The body of the `Build` routine for `ty`, over a text the first pass found to be a value of it, in memory
    /// already taken for it.
    fn build(&mut self, ty: &Ty) -> Result<(), EmitError> {
        let (p, end, items) = (0, 1, 2);
        self.space(p, end);
        match ty {
            Ty::Map(..) | Ty::Entry(..) => return Err(internal()),
            Ty::Number => {
                self.f.ops([I::LocalGet(p), I::LocalGet(end)]);
                self.call(Rt::JsonNumber);
                let (lo, hi) = (self.f.local(V::I64), self.f.local(V::I64));
                self.f.ops([I::LocalSet(hi), I::LocalSet(lo), I::Drop, I::LocalSet(p)]);
                self.f
                    .ops([I::LocalGet(p), I::LocalGet(items), I::LocalGet(lo), I::LocalGet(hi)]);
                self.f.release(&[lo, hi]);
            }
            Ty::Date => {
                let at = self.f.local(V::I32);
                self.marshal();
                self.f.op(I::LocalSet(at));
                self.read_json_date(p, end, at);
                self.f
                    .ops([I::LocalSet(at), I::LocalGet(p), I::LocalGet(items), I::LocalGet(at)]);
                self.call(Rt::DateNumber);
                self.f.release(&[at]);
            }
            Ty::Text => {
                // Written where the heap is, then taken: the string's bytes once read.
                let (len, at) = (self.f.local(V::I32), self.f.local(V::I32));
                self.f.ops([I::LocalGet(p), I::LocalGet(end), I::GlobalGet(G_HEAP)]);
                self.f.op(I::I32Const(WRITE));
                self.call(Rt::JsonString);
                self.f.ops([I::Drop, I::Drop, I::LocalSet(len), I::LocalSet(p)]);
                self.f.ops([I::LocalGet(len), I::I64ExtendI32U]);
                self.call(Rt::Bump);
                self.f.ops([
                    I::LocalSet(at),
                    I::LocalGet(p),
                    I::LocalGet(items),
                    I::LocalGet(at),
                    I::LocalGet(len),
                ]);
                self.f.release(&[len, at]);
            }
            Ty::Boolean => {
                self.word(p, end, TRUE);
                let truth = self.f.local(V::I32);
                self.f.op(I::LocalSet(truth));
                self.f
                    .ops([I::LocalGet(truth), I::I32Eqz, I::If(Empty), I::LocalGet(p)]);
                self.f.ops([I::I32Const(FALSE.1), I::I32Add, I::LocalSet(p), I::End]);
                self.f.ops([I::LocalGet(p), I::LocalGet(items), I::LocalGet(truth)]);
                self.f.release(&[truth]);
            }
            Ty::Nothing => {
                self.f
                    .ops([I::LocalGet(p), I::I32Const(NULL.1), I::I32Add, I::LocalGet(items)]);
            }
            Ty::Optional(of) => {
                let block = self.assembly.block(&self.types.flat(ty));
                self.word(p, end, NULL);
                self.f.ops([I::If(block), I::I32Const(0)]);
                self.zeros(of);
                self.f.op(I::Else);
                let inner = self.decoder(of, Pass::Build)?;
                if let Ty::Record(index) = **of {
                    let slot = self.types.record(index)?.slot;
                    let at = self.f.local(V::I32);
                    self.f.op(size(u64::from(slot)));
                    self.call(Rt::Bump);
                    self.f.ops([
                        I::LocalSet(at),
                        I::LocalGet(p),
                        I::LocalGet(end),
                        I::LocalGet(items),
                        I::LocalGet(at),
                    ]);
                    self.f.call(inner);
                    self.f
                        .ops([I::LocalSet(items), I::LocalSet(p), I::I32Const(1), I::LocalGet(at)]);
                    self.f.release(&[at]);
                } else {
                    self.f.ops([I::LocalGet(p), I::LocalGet(end), I::LocalGet(items)]);
                    self.f.call(inner);
                    let vals = self.pop(of);
                    self.f.ops([I::LocalSet(items), I::LocalSet(p), I::I32Const(1)]);
                    self.f.get(&vals);
                    self.f.release(&vals);
                }
                self.f.op(I::End);
                // The flat value is on the stack; `p` and `items` go under it.
                let vals = self.pop(ty);
                self.f.ops([I::LocalGet(p), I::LocalGet(items)]);
                self.f.get(&vals);
                self.f.release(&vals);
            }
            Ty::List(of) => self.build_list(of)?,
            Ty::Record(index) => {
                self.build_record(*index)?;
                self.f.ops([I::LocalGet(p), I::LocalGet(items)]);
            }
        }
        Ok(())
    }

    /// Reads the value of type `ty` at `p` into the slot at `base + offset`, moving `p` past it, and adds the size
    /// it has as an item or field to `total`. A record is built where it stays.
    fn build_into(
        &mut self,
        ty: &Ty,
        (p, end, items): (u32, u32, u32),
        (base, offset): (u32, u32),
        total: u32,
    ) -> Result<(), EmitError> {
        let inner = self.decoder(ty, Pass::Build)?;
        if let Ty::Record(_) = ty {
            let at = self.f.local(V::I32);
            self.f.ops([I::LocalGet(base), int(offset), I::I32Add, I::LocalSet(at)]);
            self.f
                .ops([I::LocalGet(p), I::LocalGet(end), I::LocalGet(items), I::LocalGet(at)]);
            self.f.call(inner);
            self.f.ops([I::LocalSet(items), I::LocalSet(p)]);
            self.add_bytes(total, ty, &[at])?;
            self.f.release(&[at]);
        } else {
            self.f.ops([I::LocalGet(p), I::LocalGet(end), I::LocalGet(items)]);
            self.f.call(inner);
            let vals = self.pop(ty);
            self.f.ops([I::LocalSet(items), I::LocalSet(p)]);
            self.add_bytes(total, ty, &vals)?;
            self.store(ty, base, offset, &vals, true)?;
            self.f.release(&vals);
        }
        Ok(())
    }

    /// A list: each item read onto the stack `items` as it comes, then, once the count is known, reversed there and
    /// moved at once into the list made below. Whatever is still on the stack ends up in the value too, so the list
    /// fits below it (`runtime/31` R-SBX-19).
    fn build_list(&mut self, of: &Ty) -> Result<(), EmitError> {
        let (p, end, items) = (0, 1, 2);
        let slot = self.types.slot(of)?;
        let (n, top, list) = (self.f.local(V::I32), self.f.local(V::I32), self.f.local(V::I32));
        let total = self.f.local(V::I64);
        self.step(p);
        self.f.ops([size(HEADER_BYTES), I::LocalSet(total)]);
        self.f
            .ops([I::LocalGet(items), I::LocalSet(top), I::I32Const(0), I::LocalSet(n)]);
        self.space(p, end);
        self.peek(p, end);
        self.f.ops([I::I32Const(93), I::I32Eq, I::If(Empty)]);
        self.step(p);
        self.f.ops([I::Else, I::Loop(Empty)]);
        self.f.ops([
            I::LocalGet(items),
            int(slot),
            I::I32Sub,
            I::LocalTee(items),
            I::LocalSet(list),
        ]);
        self.build_into(of, (p, end, items), (list, 0), total)?;
        self.step(n);
        self.space(p, end);
        self.peek(p, end);
        self.step(p);
        self.f.ops([I::I32Const(44), I::I32Eq, I::BrIf(0), I::End, I::End]);
        // The items are on the stack last first.
        self.f
            .ops([I::LocalGet(items), I::LocalGet(n), I::I32Const(slot.cast_signed())]);
        self.call(Rt::Reverse);
        let at = self.new_list(I::LocalGet(n), slot, total);
        // Below what waits on the stack still, as the sizes say (`runtime/30` §7.1).
        self.f.ops([
            I::LocalGet(at),
            I::LocalGet(n),
            int(slot),
            I::I32Mul,
            I::I32Add,
            I::LocalGet(top),
            I::I32GtU,
            I::If(Empty),
        ]);
        self.trap(Reason::Internal);
        self.f.ops([
            I::End,
            I::LocalGet(at),
            I::LocalGet(items),
            I::LocalGet(n),
            int(slot),
            I::I32Mul,
            COPY,
            I::LocalGet(top),
            I::LocalSet(items),
        ]);
        self.f
            .ops([I::LocalGet(p), I::LocalGet(items), I::LocalGet(at), I::LocalGet(n)]);
        self.f.release(&[n, top, list, total, at]);
        Ok(())
    }

    /// A record at `at`, the routine's fourth parameter: each declared field read into its slot, any other member
    /// passed over, and its size written before its fields.
    fn build_record(&mut self, index: usize) -> Result<(), EmitError> {
        let (p, end, items, at) = (0, 1, 2, 3);
        let fields = self.types.record(index)?.fields.clone();
        let total = self.f.local(V::I64);
        self.f.ops([size(HEADER_BYTES), I::LocalSet(total)]);
        let all: Vec<usize> = (0..fields.len()).collect();
        // A missing inline optional is a null pointer. Count its slot now and undo that
        // allowance just before build_into counts a present field.
        if self.versions.api_json() {
            for field in &fields {
                if matches!(field.ty, Ty::Optional(_)) {
                    self.f.ops([
                        I::LocalGet(at),
                        I::I32Const(0),
                        I::I32Store(mem(field.offset, 2)),
                        I::LocalGet(total),
                        size(OPTIONAL_BYTES),
                        I::I64Add,
                        I::LocalSet(total),
                    ]);
                }
            }
        }
        self.read_members(index, &all, &mut |e, i| {
            let field = fields.get(i).ok_or_else(internal)?;
            if e.versions.api_json() && matches!(field.ty, Ty::Optional(_)) {
                e.f.ops([I::LocalGet(total), size(OPTIONAL_BYTES), I::I64Sub, I::LocalSet(total)]);
            }
            e.build_into(&field.ty, (p, end, items), (at, field.offset), total)
        })?;
        self.f
            .ops([I::LocalGet(at), I::LocalGet(total), I::I64Store(mem(0, 3))]);
        self.f.release(&[total]);
        Ok(())
    }

    /// `Evaluator::encode_json` of the value of type `ty` on the stack: the text measured within the memory left
    /// less a text's header, rounded down to its 8-byte slots, `VL0604` past it whatever the fuel; then its size
    /// charged, then the rest of its fuel, `⌈bytes / 64⌉ + 1` a value (D-88); then the text written.
    pub(super) fn encode_json(&mut self, ty: &Ty) -> Result<(), EmitError> {
        let vals = self.pop(ty);
        let measure = self.encoder(ty, Encode::Measure)?;
        let write = self.encoder(ty, Encode::Write)?;
        let (cap, len, values) = (self.f.local(V::I64), self.f.local(V::I64), self.f.local(V::I64));
        let out = self.f.local(V::I32);
        // Room for the text's bytes: the memory left less its header, or none.
        self.f.ops([
            I::GlobalGet(G_MEMORY),
            size(HEADER_BYTES),
            I::I64LtU,
            I::If(Empty),
            I::I64Const(0),
            I::GlobalSet(G_MEMORY),
        ]);
        self.trap(Reason::OutOfMemory);
        self.f.ops([
            I::End,
            I::GlobalGet(G_MEMORY),
            size(HEADER_BYTES),
            I::I64Sub,
            I::I64Const(-8),
            I::I64And,
            I::LocalSet(cap),
        ]);
        self.f.get(&vals);
        self.f.op(I::LocalGet(cap));
        self.f.call(measure);
        self.f.ops([
            I::LocalSet(values),
            I::LocalTee(len),
            I::LocalGet(cap),
            I::I64GtU,
            I::If(Empty),
            I::I64Const(0),
            I::GlobalSet(G_MEMORY),
        ]);
        self.trap(Reason::OutOfMemory);
        self.f.ops([I::End, I::LocalGet(len)]);
        self.call(Rt::TextBytes);
        self.call(Rt::ChargeMemory);
        self.f.op(I::LocalGet(len));
        self.call(Rt::Blocks);
        self.f.ops([I::LocalGet(values), I::I64Add]);
        self.call(Rt::ChargeFuel);
        self.f.op(I::LocalGet(len));
        self.call(Rt::Bump);
        self.f.op(I::LocalSet(out));
        self.f.get(&vals);
        self.f.op(I::LocalGet(out));
        self.f.call(write);
        self.f.ops([I::Drop, I::LocalGet(out), I::LocalGet(len), I::I32WrapI64]);
        self.f.release(&vals);
        self.f.release(&[cap, len, values, out]);
        Ok(())
    }

    /// The routine of `encode_json` for `ty`: `Measure` is `(value…, cap: i64) -> (len: i64, values: i64)`, which
    /// stops once `len` passes `cap`; `Write` is `(value…, out) -> out`, past what it wrote.
    fn encoder(&mut self, ty: &Ty, kind: Encode) -> Result<u32, EmitError> {
        let key = (ty.clone(), kind, self.omit);
        if let Some(index) = self.encoders.get(&key) {
            return Ok(*index);
        }
        let index = self.assembly.reserve();
        self.encoders.insert(key, index);
        let mut params = self.types.flat(ty);
        let results = match kind {
            Encode::Measure => {
                params.push(V::I64);
                vec![V::I64, V::I64]
            }
            Encode::Write => {
                params.push(V::I32);
                vec![V::I32]
            }
        };
        let ty = ty.clone();
        let vals: Vec<u32> = (0..params.len() - 1).map(|i| i as u32).collect();
        let last = (params.len() - 1) as u32;
        self.helper(index, &params, &results, |e| match kind {
            Encode::Measure => e.measure(&ty, &vals, last),
            Encode::Write => e.write(&ty, &vals, last),
        })?;
        Ok(index)
    }

    /// Pushes the address of the top frame's marshalling bytes, the base frame's outside any collection node, where
    /// `velme.to_text` writes (R-SBX-11, R-SBX-19).
    pub(super) fn marshal(&mut self) {
        self.f.ops([
            I::I32Const(0),
            I::I32Load(mem(BASE_TOP, 2)),
            int(FRAME_MARSHAL),
            I::I32Add,
        ]);
    }

    /// Returns `(len, values)` from the `Measure` routine being emitted once `len` passes `cap`.
    fn past_cap(&mut self, len: u32, values: u32, cap: u32) {
        self.f.ops([
            I::LocalGet(len),
            I::LocalGet(cap),
            I::I64GtU,
            I::If(Empty),
            I::LocalGet(len),
            I::LocalGet(values),
            I::Return,
            I::End,
        ]);
    }

    /// The bytes and values of each item or field of a list or record, measured one after the other: `len` and
    /// `values` gain them, and the routine returns as soon as `len` passes `cap`.
    fn measure_part(&mut self, ty: &Ty, vals: &[u32], (len, values, cap): (u32, u32, u32)) -> Result<(), EmitError> {
        let inner = self.encoder(ty, Encode::Measure)?;
        self.f.get(vals);
        self.f.ops([I::LocalGet(cap), I::LocalGet(len), I::I64Sub]);
        self.f.call(inner);
        self.f.ops([I::LocalGet(values), I::I64Add, I::LocalSet(values)]);
        self.f.ops([I::LocalGet(len), I::I64Add, I::LocalSet(len)]);
        self.past_cap(len, values, cap);
        Ok(())
    }

    /// The body of the `Measure` routine for `ty`, its value in `vals` and its cap in the local `cap`.
    fn measure(&mut self, ty: &Ty, vals: &[u32], cap: u32) -> Result<(), EmitError> {
        match (ty, vals) {
            (Ty::Number, &[lo, hi]) => {
                self.f.ops([I::LocalGet(lo), I::LocalGet(hi)]);
                self.marshal();
                self.import(Import::ToText);
                self.f.ops([I::I64ExtendI32U, I::I64Const(1)]);
            }
            (Ty::Date, _) => self.f.ops([I::I64Const(i64::from(ISO_BYTES) + 2), I::I64Const(1)]),
            (Ty::Text, &[ptr, len]) => {
                self.f.ops([I::LocalGet(ptr), I::LocalGet(len), I::I32Const(0)]);
                self.call(Rt::Escape);
                self.f.ops([I::I64Const(2), I::I64Add, I::I64Const(1)]);
            }
            (Ty::Boolean, &[b]) => {
                self.f.ops([
                    I::I64Const(4),
                    I::I64Const(5),
                    I::LocalGet(b),
                    I::Select,
                    I::I64Const(1),
                ]);
            }
            (Ty::Nothing, []) => self.f.ops([I::I64Const(4), I::I64Const(1)]),
            (Ty::Optional(of), [tag, rest @ ..]) => {
                let inner = self.encoder(of, Encode::Measure)?;
                let block = self.assembly.block(&[V::I64, V::I64]);
                self.f.ops([I::LocalGet(*tag), I::If(block)]);
                self.f.get(rest);
                self.f.op(I::LocalGet(cap));
                self.f.call(inner);
                self.f.ops([I::Else, I::I64Const(4), I::I64Const(1), I::End]);
            }
            (Ty::List(of), &[ptr, n]) => {
                let slot = self.types.slot(of)?;
                let (len, values) = (self.f.local(V::I64), self.f.local(V::I64));
                let (i, at) = (self.f.local(V::I32), self.f.local(V::I32));
                // `[`, `]`, and a `,` before every item but the first.
                self.f.ops([
                    I::LocalGet(n),
                    I::I64ExtendI32U,
                    I::I64Const(1),
                    I::I64Add,
                    I::I64Const(2),
                    I::LocalGet(n),
                    I::Select,
                    I::LocalSet(len),
                    I::I64Const(1),
                    I::LocalSet(values),
                ]);
                self.past_cap(len, values, cap);
                self.f
                    .ops([I::I32Const(0), I::LocalSet(i), I::Block(Empty), I::Loop(Empty)]);
                self.f.ops([I::LocalGet(i), I::LocalGet(n), I::I32GeU, I::BrIf(1)]);
                self.f.ops([
                    I::LocalGet(ptr),
                    I::LocalGet(i),
                    int(slot),
                    I::I32Mul,
                    I::I32Add,
                    I::LocalSet(at),
                ]);
                self.load(of, at, 0, true)?;
                let item = self.pop(of);
                self.measure_part(of, &item, (len, values, cap))?;
                self.f.release(&item);
                self.step(i);
                self.f
                    .ops([I::Br(0), I::End, I::End, I::LocalGet(len), I::LocalGet(values)]);
                self.f.release(&[len, values, i, at]);
            }
            (Ty::Record(index), &[at]) => {
                let mut fields = self.types.record(*index)?.fields.clone();
                // Members sorted by effective JSON key in UTF-8 byte order (R-IR-21, R-TYP-23).
                fields.sort_by(|a, b| a.json_key.cmp(&b.json_key));
                let keys: u64 = fields.iter().map(|f| json_string(&f.json_key).len() as u64 + 1).sum();
                let (len, values) = (self.f.local(V::I64), self.f.local(V::I64));
                // `{`, `}`, the keys with their `:`, and a `,` between members.
                let fixed = if self.omit {
                    2
                } else {
                    2 + keys + (fields.len() as u64).saturating_sub(1)
                };
                self.f
                    .ops([size(fixed), I::LocalSet(len), I::I64Const(1), I::LocalSet(values)]);
                self.past_cap(len, values, cap);
                for field in &fields {
                    self.load(&field.ty, at, field.offset, true)?;
                    let value = self.pop(&field.ty);
                    let conditional = self.omit && matches!(field.ty, Ty::Optional(_));
                    if conditional {
                        self.f
                            .ops([I::LocalGet(*value.first().ok_or_else(internal)?), I::If(Empty)]);
                    }
                    if self.omit {
                        let bytes = json_string(&field.json_key).len() as u64 + 1;
                        self.f.ops([
                            I::LocalGet(len),
                            size(bytes),
                            I::I64Add,
                            I::LocalGet(len),
                            I::I64Const(2),
                            I::I64Ne,
                            I::I64ExtendI32U,
                            I::I64Add,
                            I::LocalSet(len),
                        ]);
                        self.past_cap(len, values, cap);
                    }
                    self.measure_part(&field.ty, &value, (len, values, cap))?;
                    if conditional {
                        self.f.ops([
                            I::Else,
                            I::LocalGet(values),
                            I::I64Const(1),
                            I::I64Add,
                            I::LocalSet(values),
                            I::End,
                        ]);
                    }
                    self.f.release(&value);
                }
                self.f.ops([I::LocalGet(len), I::LocalGet(values)]);
                self.f.release(&[len, values]);
            }
            _ => return Err(internal()),
        }
        Ok(())
    }

    /// Writes the bytes of `word` at `out`, moving it past them.
    fn put(&mut self, out: u32, word: &[u8]) {
        for (i, &byte) in word.iter().enumerate() {
            self.f.ops([
                I::LocalGet(out),
                I::I32Const(i32::from(byte)),
                I::I32Store8(mem(i as u32, 0)),
            ]);
        }
        self.f.ops([
            I::LocalGet(out),
            I::I32Const(word.len() as i32),
            I::I32Add,
            I::LocalSet(out),
        ]);
    }

    /// Calls the `Write` routine of `ty` on `vals`, moving `out` past what it wrote.
    fn write_part(&mut self, ty: &Ty, vals: &[u32], out: u32) -> Result<(), EmitError> {
        let inner = self.encoder(ty, Encode::Write)?;
        self.f.get(vals);
        self.f.op(I::LocalGet(out));
        self.f.call(inner);
        self.f.op(I::LocalSet(out));
        Ok(())
    }

    /// The body of the `Write` routine for `ty`, its value in `vals` and where to write in the local `out`.
    fn write(&mut self, ty: &Ty, vals: &[u32], out: u32) -> Result<(), EmitError> {
        match (ty, vals) {
            (Ty::Number, &[lo, hi]) => {
                let (from, len) = (self.f.local(V::I32), self.f.local(V::I32));
                self.marshal();
                self.f.op(I::LocalSet(from));
                self.f.ops([I::LocalGet(lo), I::LocalGet(hi), I::LocalGet(from)]);
                self.import(Import::ToText);
                self.f.ops([
                    I::LocalSet(len),
                    I::LocalGet(out),
                    I::LocalGet(from),
                    I::LocalGet(len),
                    COPY,
                ]);
                self.f
                    .ops([I::LocalGet(out), I::LocalGet(len), I::I32Add, I::LocalSet(out)]);
                self.f.release(&[from, len]);
            }
            (Ty::Date, &[lo, hi]) => {
                self.put(out, b"\"");
                self.f.get(&[lo, hi]);
                self.call(Rt::DateInteger);
                self.f.op(I::LocalGet(out));
                self.call(Rt::DateWriteIso);
                self.f
                    .ops([I::LocalGet(out), I::I32Const(ISO_BYTES), I::I32Add, I::LocalSet(out)]);
                self.put(out, b"\"");
            }
            (Ty::Text, &[ptr, len]) => {
                self.put(out, b"\"");
                self.f.ops([I::LocalGet(ptr), I::LocalGet(len), I::LocalGet(out)]);
                self.call(Rt::Escape);
                self.f
                    .ops([I::I32WrapI64, I::LocalGet(out), I::I32Add, I::LocalSet(out)]);
                self.put(out, b"\"");
            }
            (Ty::Boolean, &[b]) => {
                self.f.ops([I::LocalGet(b), I::If(Empty)]);
                self.put(out, b"true");
                self.f.op(I::Else);
                self.put(out, b"false");
                self.f.op(I::End);
            }
            (Ty::Nothing, []) => self.put(out, b"null"),
            (Ty::Optional(of), [tag, rest @ ..]) => {
                self.f.ops([I::LocalGet(*tag), I::If(Empty)]);
                self.write_part(of, rest, out)?;
                self.f.op(I::Else);
                self.put(out, b"null");
                self.f.op(I::End);
            }
            (Ty::List(of), &[ptr, n]) => {
                let slot = self.types.slot(of)?;
                let (i, at) = (self.f.local(V::I32), self.f.local(V::I32));
                self.put(out, b"[");
                self.f
                    .ops([I::I32Const(0), I::LocalSet(i), I::Block(Empty), I::Loop(Empty)]);
                self.f.ops([I::LocalGet(i), I::LocalGet(n), I::I32GeU, I::BrIf(1)]);
                self.f.ops([I::LocalGet(i), I::If(Empty)]);
                self.put(out, b",");
                self.f.op(I::End);
                self.f.ops([
                    I::LocalGet(ptr),
                    I::LocalGet(i),
                    int(slot),
                    I::I32Mul,
                    I::I32Add,
                    I::LocalSet(at),
                ]);
                self.load(of, at, 0, true)?;
                let item = self.pop(of);
                self.write_part(of, &item, out)?;
                self.f.release(&item);
                self.step(i);
                self.f.ops([I::Br(0), I::End, I::End]);
                self.put(out, b"]");
                self.f.release(&[i, at]);
            }
            (Ty::Record(index), &[at]) => {
                let mut fields = self.types.record(*index)?.fields.clone();
                fields.sort_by(|a, b| a.json_key.cmp(&b.json_key));
                self.put(out, b"{");
                let start = self.f.local(V::I32);
                if self.omit {
                    self.f.ops([I::LocalGet(out), I::LocalSet(start)]);
                }
                for (i, field) in fields.iter().enumerate() {
                    let conditional = self.omit && matches!(field.ty, Ty::Optional(_));
                    if conditional {
                        self.f
                            .ops([I::LocalGet(at), I::I32Load(mem(field.offset, 2)), I::If(Empty)]);
                    }
                    if self.omit {
                        self.f
                            .ops([I::LocalGet(out), I::LocalGet(start), I::I32Ne, I::If(Empty)]);
                        self.put(out, b",");
                        self.f.op(I::End);
                    } else if i > 0 {
                        self.put(out, b",");
                    }
                    let key = format!("{}:", json_string(&field.json_key));
                    let (from, len) = self.placed(&key)?;
                    self.f
                        .ops([I::LocalGet(out), I::I32Const(from), I::I32Const(len), COPY]);
                    self.f
                        .ops([I::LocalGet(out), I::I32Const(len), I::I32Add, I::LocalSet(out)]);
                    self.load(&field.ty, at, field.offset, true)?;
                    let value = self.pop(&field.ty);
                    self.write_part(&field.ty, &value, out)?;
                    self.f.release(&value);
                    if conditional {
                        self.f.op(I::End);
                    }
                }
                self.f.release(&[start]);
                self.put(out, b"}");
            }
            _ => return Err(internal()),
        }
        self.f.op(I::LocalGet(out));
        Ok(())
    }
}
