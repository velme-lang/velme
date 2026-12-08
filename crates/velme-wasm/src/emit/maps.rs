//! Map builders and readers (R-BLT-18–21, R-RUN-39, D-214, D-219).

use super::*;
use crate::abi::{ENTRY_PREFIX, GROUP_ROW, MAP_POSITION, MAP_PREFIX, MAP_ROW, MAP_VALUE};

impl<'ir> Emitter<'ir> {
    fn map_loop(&mut self, n: u32) -> u32 {
        let i = self.f.local(V::I32);
        self.f
            .ops([I::I32Const(0), I::LocalSet(i), I::Block(Empty), I::Loop(Empty)]);
        self.f.ops([I::LocalGet(i), I::LocalGet(n), I::I32GeU, I::BrIf(1)]);
        i
    }

    fn map_next(&mut self, i: u32) {
        self.f.ops([I::LocalGet(i), I::I32Const(1), I::I32Add, I::LocalSet(i)]);
        self.f.ops([I::Br(0), I::End, I::End]);
        self.f.release(&[i]);
    }

    /// w(k), sharing the reader's block size with the interpreter.
    fn key_weight(&mut self, key: &Ty, vals: &[u32]) -> Result<(), EmitError> {
        self.f.op(I::I64Const(1));
        if let (Ty::Text, &[_, len]) = (key, vals) {
            self.f.ops([I::LocalGet(len), I::I64ExtendI32U]);
            self.call(Rt::Blocks);
            self.f.op(I::I64Add);
        } else if !matches!(key, Ty::Number | Ty::Date) {
            return Err(internal());
        }
        Ok(())
    }

    /// L(n) = ceil(log2(n + 1)), including zero.
    fn key_levels(&mut self, n: u32) {
        self.f
            .ops([I::I32Const(32), I::LocalGet(n), I::I32Clz, I::I32Sub, I::I64ExtendI32U]);
    }

    pub(super) fn build_map(&mut self, node: &'ir Node) -> Result<(), EmitError> {
        let Ty::Map(key, value) = self.ty(node)? else {
            return Err(internal());
        };
        let grouping = matches!(node, Node::GroupBy { .. });
        let row = if grouping { GROUP_ROW } else { MAP_ROW };
        let operand = match node {
            Node::GroupBy { list, .. } | Node::ToMap { list, .. } => Some(self.operand(list, false)?),
            Node::MapLit { .. } => None,
            _ => return Err(internal()),
        };
        let n = if let Some((_, _, n)) = &operand {
            *n
        } else if let Node::MapLit { entries, .. } = node {
            let n = self.f.local(V::I32);
            self.f.ops([
                int(u32::try_from(entries.len()).map_err(|_| internal())?),
                I::LocalSet(n),
            ]);
            n
        } else {
            return Err(internal());
        };
        let frame = self.f.local(V::I32);
        self.f.ops([I::LocalGet(n), int(row)]);
        self.call(Rt::PushMap);
        self.f.op(I::LocalSet(frame));
        let area = self.area(frame, None);
        let cell = self.f.local(V::I32);
        let weights = self.f.local(V::I64);
        let item_bytes = self.f.local(V::I64);
        self.f.ops([
            I::I64Const(0),
            I::LocalSet(weights),
            I::I64Const(0),
            I::LocalSet(item_bytes),
        ]);
        match node {
            Node::GroupBy { func, .. } => {
                let (item, at, _) = operand.as_ref().ok_or_else(internal)?;
                let open = self.visit(item, *at, n, &func.param, frame)?;
                self.expr(&func.body)?;
                self.visited(&open);
                let vals = self.pop(&key);
                self.cell(cell, area, open.i, row);
                self.store(&key, cell, 0, &vals, false)?;
                self.f.op(I::LocalGet(weights));
                self.key_weight(&key, &vals)?;
                self.f.ops([I::I64Add, I::LocalSet(weights)]);
                self.add_bytes(item_bytes, item, &open.param)?;
                self.f.release(&vals);
                self.next(open);
            }
            Node::ToMap { func, .. } => {
                let (item, at, _) = operand.as_ref().ok_or_else(internal)?;
                let open = self.visit(item, *at, n, &func.param, frame)?;
                self.expr(&func.key)?;
                let keys = self.pop(&key);
                self.expr(&func.value)?;
                self.coerce(&self.ty(&func.value)?, &value)?;
                let vals = self.pop(&value);
                self.visited(&open);
                self.cell(cell, area, open.i, row);
                self.store(&key, cell, 0, &keys, false)?;
                self.store(&value, cell, MAP_VALUE, &vals, false)?;
                self.f.op(I::LocalGet(weights));
                self.key_weight(&key, &keys)?;
                self.f.ops([I::I64Add, I::LocalSet(weights)]);
                self.f.release(&keys);
                self.f.release(&vals);
                self.next(open);
            }
            Node::MapLit { entries, .. } => {
                for (i, (k, v)) in entries.iter().enumerate() {
                    self.expr(k)?;
                    let keys = self.pop(&key);
                    self.expr(v)?;
                    self.coerce(&self.ty(v)?, &value)?;
                    let vals = self.pop(&value);
                    self.f.ops([
                        I::LocalGet(area),
                        int(u32::try_from(i).map_err(|_| internal())? * row),
                        I::I32Add,
                        I::LocalSet(cell),
                    ]);
                    self.store(&key, cell, 0, &keys, false)?;
                    self.store(&value, cell, MAP_VALUE, &vals, false)?;
                    self.f.op(I::LocalGet(weights));
                    self.key_weight(&key, &keys)?;
                    self.f.ops([I::I64Add, I::LocalSet(weights)]);
                    self.f.release(&keys);
                    self.f.release(&vals);
                }
            }
            _ => return Err(internal()),
        }
        let (order, marks) = (self.f.local(V::I32), self.f.local(V::I32));
        self.f.ops([
            I::LocalGet(area),
            I::LocalGet(n),
            int(row),
            I::I32Mul,
            I::I32Add,
            I::LocalSet(order),
        ]);
        self.f.ops([
            I::LocalGet(order),
            I::LocalGet(n),
            int(MAP_POSITION),
            I::I32Mul,
            I::I32Add,
            I::LocalSet(marks),
        ]);
        self.f.ops([I::LocalGet(n), I::LocalGet(weights)]);
        self.import(Import::MapWork);
        self.f.ops([
            I::LocalGet(area),
            I::LocalGet(n),
            int(row),
            I::I32Const(i32::from(*key == Ty::Text)),
        ]);
        self.call(Rt::MapSort);
        // The spare merge buffer now marks first appearances, with group lengths for group_by.
        let i = self.map_loop(n);
        self.cell(cell, marks, i, MAP_POSITION);
        self.f.ops([I::LocalGet(cell), I::I32Const(0), I::I32Store(mem(0, 2))]);
        self.map_next(i);
        let [first, first_at, position, mark, count] = [(); 5].map(|()| self.f.local(V::I32));
        self.f.ops([I::I32Const(0), I::LocalSet(count)]);
        let i = self.map_loop(n);
        self.cell(cell, order, i, MAP_POSITION);
        self.f
            .ops([I::LocalGet(cell), I::I32Load(mem(0, 2)), I::LocalSet(position)]);
        self.cell(cell, area, position, row);
        self.f
            .ops([I::LocalGet(i), I::I32Eqz, I::If(ONE_I32), I::I32Const(1), I::Else]);
        self.f.ops([
            I::LocalGet(cell),
            I::LocalGet(first_at),
            I::I32Const(i32::from(*key == Ty::Text)),
        ]);
        self.call(Rt::MapCmp);
        self.f.ops([I::I32Const(0), I::I32Ne, I::End, I::If(Empty)]);
        self.f.ops([
            I::LocalGet(position),
            I::LocalSet(first),
            I::LocalGet(cell),
            I::LocalSet(first_at),
        ]);
        self.f
            .ops([I::LocalGet(count), I::I32Const(1), I::I32Add, I::LocalSet(count)]);
        if grouping {
            self.f
                .ops([I::LocalGet(first_at), I::LocalGet(i), I::I32Store(mem(MAP_VALUE, 2))]);
        }
        self.f.op(I::End);
        self.cell(mark, marks, first, MAP_POSITION);
        if grouping {
            self.f.ops([
                I::LocalGet(mark),
                I::LocalGet(mark),
                I::I32Load(mem(0, 2)),
                I::I32Const(1),
                I::I32Add,
                I::I32Store(mem(0, 2)),
            ]);
        } else {
            self.f.ops([I::LocalGet(mark), I::I32Const(1), I::I32Store(mem(0, 2))]);
            self.load(&value, cell, MAP_VALUE, false)?;
            let vals = self.pop(&value);
            self.store(&value, first_at, MAP_VALUE, &vals, false)?;
            self.f.release(&vals);
        }
        self.map_next(i);
        self.f.ops([
            I::LocalGet(count),
            int(LIST_ITEMS),
            I::I32GtU,
            I::If(Empty),
            I::LocalGet(count),
            I::I64ExtendI32U,
            I::I32Const(0),
        ]);
        self.call(Rt::TooLong);
        self.f.op(I::End);
        let total = self.f.local(V::I64);
        self.f.ops([
            size(HEADER_BYTES),
            I::LocalGet(item_bytes),
            I::I64Add,
            I::LocalSet(total),
        ]);
        let i = self.map_loop(n);
        self.cell(mark, marks, i, MAP_POSITION);
        self.f.ops([I::LocalGet(mark), I::I32Load(mem(0, 2)), I::If(Empty)]);
        self.cell(cell, area, i, row);
        self.load(&key, cell, 0, false)?;
        let keys = self.pop(&key);
        self.add_bytes(total, &key, &keys)?;
        self.f.release(&keys);
        self.f.ops([
            I::LocalGet(total),
            size(velme_builtins::memory::SLOT_BYTES + if grouping { HEADER_BYTES } else { 0 }),
            I::I64Add,
            I::LocalSet(total),
        ]);
        if !grouping {
            self.load(&value, cell, MAP_VALUE, false)?;
            let vals = self.pop(&value);
            self.add_bytes(total, &value, &vals)?;
            self.f.release(&vals);
        }
        self.f.op(I::End);
        self.map_next(i);
        self.f.op(I::LocalGet(total));
        self.call(Rt::ChargeMemory);
        self.key_levels(n);
        self.f.ops([I::I64Const(1), I::I64Add, I::LocalGet(weights), I::I64Mul]);
        self.call(Rt::ChargeFuel);
        let stride = self.types.slot(&key)? + self.types.slot(&value)?;
        self.f.ops([
            I::LocalGet(count),
            I::I64ExtendI32U,
            size(u64::from(stride + MAP_POSITION)),
            I::I64Mul,
            size(u64::from(MAP_PREFIX)),
            I::I64Add,
        ]);
        self.call(Rt::Bump);
        let out = self.f.local(V::I32);
        self.f.op(I::LocalSet(out));
        self.f
            .ops([I::LocalGet(out), I::LocalGet(total), I::I64Store(mem(0, 3))]);
        self.f
            .ops([I::LocalGet(out), I::LocalGet(count), I::I32Store(mem(8, 2))]);
        let [to, emitted, flag] = [(); 3].map(|()| self.f.local(V::I32));
        self.f.ops([I::I32Const(0), I::LocalSet(emitted)]);
        let i = self.map_loop(n);
        self.cell(mark, marks, i, MAP_POSITION);
        self.f.ops([
            I::LocalGet(mark),
            I::I32Load(mem(0, 2)),
            I::LocalTee(flag),
            I::If(Empty),
        ]);
        self.cell(cell, area, i, row);
        self.cell(to, out, emitted, stride);
        self.f
            .ops([I::LocalGet(to), int(MAP_PREFIX), I::I32Add, I::LocalSet(to)]);
        self.load(&key, cell, 0, false)?;
        let keys = self.pop(&key);
        self.store(&key, to, 0, &keys, true)?;
        self.f.release(&keys);
        if let Some((item, at, _)) = operand.as_ref().filter(|_| grouping) {
            self.group_value(item, *at, order, cell, flag)?;
        } else {
            self.load(&value, cell, MAP_VALUE, false)?;
        }
        let vals = self.pop(&value);
        self.store(&value, to, self.types.slot(&key)?, &vals, true)?;
        self.f.release(&vals);
        self.f
            .ops([I::LocalGet(emitted), I::I32Const(1), I::I32Add, I::LocalSet(emitted)]);
        self.f
            .ops([I::LocalGet(mark), I::LocalGet(emitted), I::I32Store(mem(0, 2)), I::End]);
        self.map_next(i);
        // Stable key order visits the first occurrence of each key first. Its mark is the restored insertion position.
        let index = self.f.local(V::I32);
        self.f.ops([
            I::LocalGet(out),
            int(MAP_PREFIX),
            I::I32Add,
            I::LocalGet(count),
            int(stride),
            I::I32Mul,
            I::I32Add,
            I::LocalSet(index),
        ]);
        self.f.ops([I::I32Const(0), I::LocalSet(emitted)]);
        let i = self.map_loop(n);
        self.cell(cell, order, i, MAP_POSITION);
        self.f
            .ops([I::LocalGet(cell), I::I32Load(mem(0, 2)), I::LocalSet(position)]);
        self.cell(mark, marks, position, MAP_POSITION);
        self.f.ops([
            I::LocalGet(mark),
            I::I32Load(mem(0, 2)),
            I::LocalTee(flag),
            I::If(Empty),
        ]);
        self.cell(to, index, emitted, MAP_POSITION);
        self.f.ops([
            I::LocalGet(to),
            I::LocalGet(flag),
            I::I32Const(1),
            I::I32Sub,
            I::I32Store(mem(0, 2)),
        ]);
        self.f.ops([
            I::LocalGet(emitted),
            I::I32Const(1),
            I::I32Add,
            I::LocalSet(emitted),
            I::End,
        ]);
        self.map_next(i);
        self.pop_frame(frame);
        self.f.op(I::LocalGet(out));
        self.f.release(&[
            area, n, cell, weights, item_bytes, order, marks, first, first_at, position, mark, count, total, out, to,
            emitted, flag, index,
        ]);
        if let Some((_, at, _)) = operand {
            self.f.release(&[at]);
        }
        Ok(())
    }

    fn group_value(&mut self, item: &Ty, at: u32, order: u32, cell: u32, count: u32) -> Result<(), EmitError> {
        let slot = self.types.slot(item)?;
        let total = self.f.local(V::I64);
        let [start, from, to, position] = [(); 4].map(|()| self.f.local(V::I32));
        self.f.ops([size(HEADER_BYTES), I::LocalSet(total)]);
        self.f
            .ops([I::LocalGet(cell), I::I32Load(mem(MAP_VALUE, 2)), I::LocalSet(start)]);
        let out = self.new_list(I::LocalGet(count), slot, total);
        let i = self.map_loop(count);
        self.f.ops([
            I::LocalGet(order),
            I::LocalGet(start),
            I::LocalGet(i),
            I::I32Add,
            int(MAP_POSITION),
            I::I32Mul,
            I::I32Add,
            I::I32Load(mem(0, 2)),
            I::LocalSet(position),
        ]);
        self.cell(from, at, position, slot);
        self.load(item, from, 0, true)?;
        let vals = self.pop(item);
        self.add_bytes(total, item, &vals)?;
        self.cell(to, out, i, slot);
        self.store(item, to, 0, &vals, true)?;
        self.f.release(&vals);
        self.map_next(i);
        self.f.ops([
            I::LocalGet(out),
            int(LIST_PREFIX),
            I::I32Sub,
            I::LocalGet(total),
            I::I64Store(mem(0, 3)),
        ]);
        self.f.ops([I::LocalGet(out), I::LocalGet(count)]);
        self.f.release(&[total, start, from, to, position, out]);
        Ok(())
    }

    pub(super) fn map_reader(&mut self, function: Function, args: &'ir [Node]) -> Result<(), EmitError> {
        let Ty::Map(key, value) = self.ty(args.first().ok_or_else(internal)?)? else {
            return Err(internal());
        };
        let mut values = Vec::new();
        for arg in args {
            self.expr(arg)?;
            values.push(self.pop(&self.ty(arg)?));
        }
        let &[map] = values.first().ok_or_else(internal)?.as_slice() else {
            return Err(internal());
        };
        let n = self.f.local(V::I32);
        self.f.ops([I::LocalGet(map), I::I32Load(mem(8, 2)), I::LocalSet(n)]);
        let stride = self.types.slot(&key)? + self.types.slot(&value)?;
        match function {
            Function::Length => self.f.ops([I::LocalGet(n), I::I64ExtendI32U, I::I64Const(0)]),
            Function::Get | Function::Contains => {
                let wanted = values.get(1).ok_or_else(internal)?;
                self.key_levels(n);
                self.key_weight(&key, wanted)?;
                self.f.op(I::I64Mul);
                self.call(Rt::ChargeFuel);
                let marshal = self.f.local(V::I32);
                self.f.ops([
                    I::I32Const(0),
                    I::I32Load(mem(BASE_TOP, 2)),
                    int(FRAME_MARSHAL),
                    I::I32Add,
                    I::LocalSet(marshal),
                ]);
                self.store(&key, marshal, 0, wanted, false)?;
                self.f.ops([
                    I::LocalGet(map),
                    I::LocalGet(marshal),
                    int(stride),
                    I::I32Const(i32::from(*key == Ty::Text)),
                ]);
                self.call(Rt::MapFind);
                let position = self.f.local(V::I32);
                self.f.ops([I::LocalTee(position), I::I32Const(-1), I::I32Ne]);
                if function == Function::Get {
                    let result = if args.len() == 2 {
                        value.clone().optional()
                    } else {
                        *value.clone()
                    };
                    let block = self.assembly.block(&self.types.flat(&result));
                    self.f.op(I::If(block));
                    self.f.ops([
                        I::LocalGet(map),
                        int(MAP_PREFIX),
                        I::I32Add,
                        I::LocalGet(position),
                        int(stride),
                        I::I32Mul,
                        I::I32Add,
                        I::LocalSet(marshal),
                    ]);
                    self.load(&value, marshal, self.types.slot(&key)?, true)?;
                    self.coerce(&value, &result)?;
                    self.f.op(I::Else);
                    if let Some(default) = values.get(2) {
                        self.f.get(default);
                        self.coerce(&self.ty(args.get(2).ok_or_else(internal)?)?, &result)?;
                    } else {
                        self.zeros(&result);
                    }
                    self.f.op(I::End);
                }
                self.f.release(&[marshal, position]);
            }
            Function::Keys | Function::Values | Function::Entries => {
                self.map_reader_list(function, &key, &value, map, n, stride)?
            }
            _ => return Err(internal()),
        }
        for vals in values {
            self.f.release(&vals);
        }
        self.f.release(&[n]);
        Ok(())
    }

    fn map_reader_list(
        &mut self,
        function: Function,
        key: &Ty,
        value: &Ty,
        map: u32,
        n: u32,
        stride: u32,
    ) -> Result<(), EmitError> {
        let item = match function {
            Function::Keys => key.clone(),
            Function::Values => value.clone(),
            _ => Ty::Entry(Box::new(key.clone()), Box::new(value.clone())),
        };
        let (cell, to) = (self.f.local(V::I32), self.f.local(V::I32));
        let total = self.f.local(V::I64);
        self.f.ops([size(HEADER_BYTES), I::LocalSet(total)]);
        let i = self.map_loop(n);
        self.cell(cell, map, i, stride);
        self.f
            .ops([I::LocalGet(cell), int(MAP_PREFIX), I::I32Add, I::LocalSet(cell)]);
        for (ty, offset, included) in [
            (key, 0, function != Function::Values),
            (value, self.types.slot(key)?, function != Function::Keys),
        ] {
            if included {
                self.load(ty, cell, offset, true)?;
                let vals = self.pop(ty);
                self.add_bytes(total, ty, &vals)?;
                self.f.release(&vals);
            }
        }
        if function == Function::Entries {
            self.f
                .ops([I::LocalGet(total), size(HEADER_BYTES), I::I64Add, I::LocalSet(total)]);
        }
        self.map_next(i);
        self.f.ops([I::LocalGet(total), I::LocalGet(n), I::I64ExtendI32U]);
        self.call(Rt::Afford);
        let out = self.new_list(I::LocalGet(n), self.types.slot(&item)?, total);
        let entry_bytes = self.f.local(V::I64);
        let i = self.map_loop(n);
        self.cell(cell, map, i, stride);
        self.f
            .ops([I::LocalGet(cell), int(MAP_PREFIX), I::I32Add, I::LocalSet(cell)]);
        self.cell(to, out, i, self.types.slot(&item)?);
        if function == Function::Entries {
            self.f.ops([size(HEADER_BYTES), I::LocalSet(entry_bytes)]);
        }
        for (ty, offset, included) in [
            (key, 0, function != Function::Values),
            (value, self.types.slot(key)?, function != Function::Keys),
        ] {
            if included {
                self.load(ty, cell, offset, true)?;
                let vals = self.pop(ty);
                let destination = if function == Function::Entries {
                    self.add_bytes(entry_bytes, ty, &vals)?;
                    ENTRY_PREFIX + offset
                } else {
                    0
                };
                self.store(ty, to, destination, &vals, true)?;
                self.f.release(&vals);
            }
        }
        if function == Function::Entries {
            self.f
                .ops([I::LocalGet(to), I::LocalGet(entry_bytes), I::I64Store(mem(0, 3))]);
        }
        self.map_next(i);
        self.f.ops([I::LocalGet(out), I::LocalGet(n)]);
        self.f.release(&[cell, to, total, out, entry_bytes]);
        Ok(())
    }
}
