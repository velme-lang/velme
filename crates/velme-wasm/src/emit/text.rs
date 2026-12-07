//! Text/CSV calls and the type-dependent list slots of `at` and `slice` (R-BLT-23–31).

use super::*;

impl<'ir> Emitter<'ir> {
    /// Returns false for an existing overload, leaving its arguments unevaluated.
    pub(super) fn text_csv(&mut self, function: Function, args: &'ir [Node]) -> Result<bool, EmitError> {
        let rt = match function {
            Function::Trim => Rt::Trim,
            Function::Lower => Rt::Lower,
            Function::Upper => Rt::Upper,
            Function::Replace => Rt::Replace,
            Function::StartsWith => Rt::StartsWith,
            Function::EndsWith => Rt::EndsWith,
            Function::Contains if self.ty(args.first().ok_or_else(internal)?)? == Ty::Text => Rt::TextContains,
            Function::ToText if self.ty(args.first().ok_or_else(internal)?)? == Ty::Text => Rt::TextIdentity,
            Function::Join => Rt::Join,
            Function::SplitCsv => Rt::SplitCsv,
            Function::ParseNumber => Rt::ParseNumber,
            Function::Round if args.len() > 1 => Rt::RoundPlaces,
            Function::ToFixed => Rt::ToFixed,
            Function::At | Function::Slice => return self.text_list(function, args).map(|()| true),
            _ => return Ok(false),
        };
        for arg in args {
            self.expr(arg)?;
        }
        if rt == Rt::RoundPlaces {
            let mode = if args.len() == 3 {
                self.f.ops([I::Drop, I::Drop]);
                let Some(Node::Literal { value, .. }) = args.get(2) else {
                    return Err(internal());
                };
                ["half_up", "half_even", "half_down", "up", "down", "ceiling", "floor"]
                    .iter()
                    .position(
                        |m| matches!(value.decoded(), Some(velme_builtins::Value::Text(text)) if text.as_ref() == *m),
                    )
                    .ok_or_else(internal)?
            } else {
                0
            };
            self.f.op(I::I32Const(mode as i32));
        }
        self.call(rt);
        Ok(true)
    }

    /// Each item type gets a runtime function: its slots and logical size follow the ABI, including optionals.
    fn text_list(&mut self, function: Function, args: &'ir [Node]) -> Result<(), EmitError> {
        let Ty::List(of) = self.ty(args.first().ok_or_else(internal)?)? else {
            return Err(internal());
        };
        for arg in args {
            self.expr(arg)?;
        }
        if function == Function::Slice && args.len() == 2 {
            // Save the already evaluated values to obtain the omitted upper bound from the list length.
            let bound = self.pop(&Ty::Number);
            let list = self.pop(&Ty::List(of.clone()));
            self.f.get(&list);
            self.f.get(&bound);
            self.f.ops([
                I::LocalGet(*list.get(1).ok_or_else(internal)?),
                I::I64ExtendI32U,
                I::I64Const(0),
            ]);
            self.f.release(&bound);
            self.f.release(&list);
        }
        let index = self.assembly.reserve();
        let slot = self.types.slot(&of)?;
        if function == Function::At {
            let results = self.types.flat(&of);
            self.helper(index, &[V::I32, V::I32, V::I64, V::I64], &results, |this| {
                let at = this.f.local(V::I32);
                this.f.ops([I::LocalGet(2), I::LocalGet(3), I::LocalGet(1)]);
                this.call(Rt::Index);
                this.f
                    .ops([int(slot), I::I32Mul, I::LocalGet(0), I::I32Add, I::LocalSet(at)]);
                this.load(&of, at, 0, true)
            })?;
        } else {
            self.helper(
                index,
                &[V::I32, V::I32, V::I64, V::I64, V::I64, V::I64],
                &[V::I32, V::I32],
                |this| {
                    let a = this.f.local(V::I32);
                    let b = this.f.local(V::I32);
                    let n = this.f.local(V::I32);
                    let total = this.f.local(V::I64);
                    let at = this.f.local(V::I32);
                    this.f.get(&[2, 3, 4, 5, 1]);
                    this.call(Rt::SliceBounds);
                    this.f.set(&[a, b]);
                    this.f.ops([
                        I::LocalGet(b),
                        I::LocalGet(a),
                        I::I32GtU,
                        I::If(ONE_I32),
                        I::LocalGet(b),
                        I::LocalGet(a),
                        I::I32Sub,
                        I::Else,
                        I::I32Const(0),
                        I::End,
                        I::LocalSet(n),
                    ]);
                    this.f.ops([
                        I::LocalGet(a),
                        int(slot),
                        I::I32Mul,
                        I::LocalGet(0),
                        I::I32Add,
                        I::LocalSet(at),
                        size(HEADER_BYTES),
                        I::LocalSet(total),
                    ]);
                    let i = this.f.local(V::I32);
                    runtime::open_loop(&mut this.f, i, n);
                    this.f.ops([
                        I::LocalGet(at),
                        I::LocalGet(i),
                        int(slot),
                        I::I32Mul,
                        I::I32Add,
                        I::LocalSet(b),
                    ]);
                    this.load(&of, b, 0, true)?;
                    let vals = this.pop(&of);
                    this.add_bytes(total, &of, &vals)?;
                    this.f.release(&vals);
                    runtime::close_loop(&mut this.f, i);
                    // Bounds can only reduce an already valid list, so its size cannot exceed max_list_size.
                    this.f.ops([I::LocalGet(n), I::I64ExtendI32U]);
                    this.call(Rt::ChargeFuel);
                    this.f.op(I::LocalGet(total));
                    this.call(Rt::ChargeMemory);
                    let out = this.new_list(I::LocalGet(n), slot, total);
                    this.f.ops([
                        I::LocalGet(out),
                        I::LocalGet(at),
                        I::LocalGet(n),
                        int(slot),
                        I::I32Mul,
                        COPY,
                    ]);
                    this.f.get(&[out, n]);
                    Ok(())
                },
            )?;
        }
        self.f.op(I::Call(index));
        Ok(())
    }
}
