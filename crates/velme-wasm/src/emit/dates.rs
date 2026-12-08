//! Date builtins. Patterns are validated IR literals, so only matching and rendering are done at run time.

use super::*;
use crate::runtime::dates::{INVALID_DAY, ISO_BYTES};

enum Item<'a> {
    Field { part: usize, padded: bool },
    Literal(&'a str),
    Percent,
}

impl Item<'_> {
    fn literal(&self) -> Option<&str> {
        match self {
            Self::Literal(text) => Some(text),
            Self::Percent => Some("%"),
            Self::Field { .. } => None,
        }
    }

    fn width(&self) -> i32 {
        match self {
            Self::Field { part: 0, .. } => 4,
            Self::Field { .. } => 2,
            Self::Literal(text) => text.len() as i32,
            Self::Percent => 1,
        }
    }
}

fn items(pattern: &Node) -> Result<Vec<Item<'_>>, EmitError> {
    let Node::Literal { value, .. } = pattern else {
        return Err(internal());
    };
    let Some(velme_builtins::Value::Text(text)) = value.decoded() else {
        return Err(internal());
    };
    let mut pattern = text.as_ref();
    let mut result = Vec::new();
    while !pattern.is_empty() {
        let literal = pattern.find('%').unwrap_or(pattern.len());
        if literal != 0 {
            let (prefix, rest) = pattern.split_at(literal);
            result.push(Item::Literal(prefix));
            pattern = rest;
            continue;
        }
        let directive = match pattern.as_bytes() {
            [b'%', b'%', ..] => Item::Percent,
            [b'%', b'Y', ..] => Item::Field { part: 0, padded: true },
            [b'%', b'm', ..] => Item::Field { part: 1, padded: true },
            [b'%', b'd', ..] => Item::Field { part: 2, padded: true },
            [b'%', b'-', b'm', ..] => Item::Field { part: 1, padded: false },
            [b'%', b'-', b'd', ..] => Item::Field { part: 2, padded: false },
            _ => return Err(internal()),
        };
        let size = if matches!(directive, Item::Field { padded: false, .. }) {
            3
        } else {
            2
        };
        result.push(directive);
        pattern = &pattern[size..];
    }
    Ok(result)
}

impl<'ir> Emitter<'ir> {
    pub(super) fn date_field(&mut self, of: &'ir Node, field: &str) -> Result<(), EmitError> {
        let part = match field {
            "year" => 0,
            "month" => 1,
            "day" => 2,
            _ => return Err(internal()),
        };
        self.expr(of)?;
        self.call(Rt::DateInteger);
        self.call(Rt::DateCivil);
        let parts = [(); 3].map(|()| self.f.local(V::I32));
        self.f.set(&parts);
        self.f.op(I::LocalGet(*parts.get(part).ok_or_else(internal)?));
        self.call(Rt::DateNumber);
        self.f.release(&parts);
        Ok(())
    }

    // The node has paid its unit, and its arguments have been evaluated in source order.
    pub(super) fn date_builtin(&mut self, function: Function, args: &'ir [Node]) -> Result<(), EmitError> {
        match function {
            Function::Date => self.call(Rt::DateConstruct),
            Function::AddDays => self.call(Rt::DateAddDays),
            Function::AddMonths => self.call(Rt::DateAddMonths),
            Function::AddYears => self.call(Rt::DateAddYears),
            Function::ParseDate => self.parse_date(args.get(1))?,
            Function::FormatDate => self.format_date(args.get(1).ok_or_else(internal)?)?,
            Function::ToText => self.date_to_text(),
            Function::DaysBetween | Function::MonthsBetween | Function::YearsBetween => {
                self.call(Rt::DateInteger);
                let to = self.f.local(V::I32);
                self.f.op(I::LocalSet(to));
                self.call(Rt::DateInteger);
                if function == Function::DaysBetween {
                    let from = self.f.local(V::I32);
                    self.f
                        .ops([I::LocalSet(from), I::LocalGet(to), I::LocalGet(from), I::I32Sub]);
                    self.f.release(&[from]);
                } else {
                    self.f.op(I::LocalGet(to));
                    self.call(Rt::DateMonthsBetween);
                    if function == Function::YearsBetween {
                        self.f.ops([I::I32Const(12), I::I32DivS]);
                    }
                }
                self.call(Rt::DateNumber);
                self.f.release(&[to]);
            }
            Function::Weekday => {
                self.call(Rt::DateInteger);
                self.f.ops([I::I32Const(3), I::I32Add, I::I32Const(7), I::I32RemS]);
                self.f.ops([I::I32Const(7), I::I32Add, I::I32Const(7), I::I32RemU]);
                self.call(Rt::DateNumber);
            }
            Function::EndOfMonth => {
                self.call(Rt::DateInteger);
                self.call(Rt::DateCivil);
                let (year, month) = (self.f.local(V::I32), self.f.local(V::I32));
                self.f.op(I::Drop);
                self.f.set(&[year, month]);
                self.f.get(&[year, month, year, month]);
                self.call(Rt::DateMonthLength);
                self.call(Rt::DateDay);
                self.call(Rt::DateNumber);
                self.f.release(&[year, month]);
            }
            _ => return Err(internal()),
        }
        Ok(())
    }

    fn byte_blocks(&mut self, len: u32) {
        self.f.ops([I::LocalGet(len), I::I64ExtendI32U]);
        self.call(Rt::Blocks);
    }

    fn parse_date(&mut self, pattern: Option<&Node>) -> Result<(), EmitError> {
        let [ptr, len, day] = [(); 3].map(|()| self.f.local(V::I32));
        let pattern_len = pattern.map(|_| self.f.local(V::I32));
        if let Some(pattern_len) = pattern_len {
            self.f.ops([I::LocalSet(pattern_len), I::Drop]);
        }
        self.f.set(&[ptr, len]);
        self.byte_blocks(len);
        if let Some(pattern_len) = pattern_len {
            self.byte_blocks(pattern_len);
            self.f.op(I::I64Add);
            self.f.release(&[pattern_len]);
        }
        self.call(Rt::ChargeFuel);
        self.f.get(&[ptr, len]);
        self.call(Rt::TrimBounds);
        self.f.set(&[ptr, len]);

        self.f.ops([I::I32Const(INVALID_DAY), I::LocalSet(day)]);
        if let Some(pattern) = pattern {
            self.parse_pattern(&items(pattern)?, ptr, len, day)?;
        } else {
            self.f.ops([
                I::LocalGet(len),
                I::I32Const(ISO_BYTES),
                I::I32Eq,
                I::If(Empty),
                I::LocalGet(ptr),
            ]);
            self.call(Rt::DateReadIso);
            self.f.ops([I::LocalSet(day), I::End]);
        }

        // Scalar Date and nothing are both uncharged (D-89).
        let ty = Ty::Date.optional();
        let block = self.assembly.block(&self.types.flat(&ty));
        self.f
            .ops([I::LocalGet(day), I::I32Const(INVALID_DAY), I::I32Ne, I::If(block)]);
        self.f.ops([I::I32Const(1), I::LocalGet(day)]);
        self.call(Rt::DateNumber);
        self.f.op(I::Else);
        self.zeros(&ty);
        self.f.op(I::End);
        self.f.release(&[ptr, len, day]);
        Ok(())
    }

    fn parse_pattern(&mut self, items: &[Item<'_>], ptr: u32, len: u32, day: u32) -> Result<(), EmitError> {
        let parts = [(); 3].map(|()| self.f.local(V::I32));
        let mut fields = Vec::new();
        let mut fixed = 0;
        for (at, item) in items.iter().enumerate() {
            if let Item::Field { part, .. } = item
                && *part != 0
            {
                let widths: &[i32] = if matches!(items.get(at + 1), None | Some(Item::Literal(_))) {
                    &[2, 1]
                } else {
                    &[2]
                };
                fields.push((*part, widths));
            } else {
                fixed += item.width();
            }
        }
        let [(first, first_widths), (second, second_widths)] = fields.as_slice() else {
            return Err(internal());
        };
        // The interpreter tries two digits first, backtracking in pattern order.
        self.f.op(I::Block(Empty));
        for &a in *first_widths {
            for &b in *second_widths {
                let mut choice = [4, 0, 0];
                *choice.get_mut(*first).ok_or_else(internal)? = a;
                *choice.get_mut(*second).ok_or_else(internal)? = b;
                self.f.ops([
                    I::Block(Empty),
                    I::LocalGet(len),
                    I::I32Const(fixed + a + b),
                    I::I32Ne,
                    I::BrIf(0),
                ]);
                let mut offset = 0;
                for item in items {
                    if let Item::Field { part, .. } = item {
                        let width = *choice.get(*part).ok_or_else(internal)?;
                        self.f
                            .ops([I::LocalGet(ptr), I::I32Const(offset), I::I32Add, I::I32Const(width)]);
                        self.call(Rt::DateReadDigits);
                        self.f.op(I::LocalSet(*parts.get(*part).ok_or_else(internal)?));
                        offset += width;
                    } else {
                        // The entry charge paid for these literal comparisons.
                        let lit = item.literal().ok_or_else(internal)?;
                        for byte in lit.bytes() {
                            self.f.ops([
                                I::LocalGet(ptr),
                                I::I32Load8U(mem(offset.cast_unsigned(), 0)),
                                I::I32Const(i32::from(byte)),
                                I::I32Ne,
                                I::BrIf(0),
                            ]);
                            offset += 1;
                        }
                    }
                }
                self.f.get(&parts);
                self.call(Rt::DateCheckedDay);
                self.f
                    .ops([I::LocalTee(day), I::I32Const(INVALID_DAY), I::I32Ne, I::BrIf(1), I::End]);
            }
        }
        self.f.op(I::End);
        self.f.release(&parts);
        Ok(())
    }

    fn date_text_room(&mut self, len: u32) {
        self.byte_blocks(len);
        self.call(Rt::ChargeFuel);
        self.f.ops([I::LocalGet(len), I::I64ExtendI32U]);
        self.call(Rt::TextBytes);
        self.call(Rt::ChargeMemory);
        self.f.ops([I::LocalGet(len), I::I64ExtendI32U]);
        self.call(Rt::Bump);
    }

    fn date_to_text(&mut self) {
        self.call(Rt::DateInteger);
        let [day, len, out] = [(); 3].map(|()| self.f.local(V::I32));
        self.f.ops([I::LocalSet(day), I::I32Const(ISO_BYTES), I::LocalSet(len)]);
        self.date_text_room(len);
        self.f.op(I::LocalSet(out));
        self.f.get(&[day, out]);
        self.call(Rt::DateWriteIso);
        self.f.get(&[out, len]);
        self.f.release(&[day, len, out]);
    }

    fn format_date(&mut self, pattern: &Node) -> Result<(), EmitError> {
        let items = items(pattern)?;
        let [len, out, at] = [(); 3].map(|()| self.f.local(V::I32));
        self.f.ops([I::LocalSet(len), I::Drop]);
        self.byte_blocks(len);
        self.call(Rt::ChargeFuel);
        self.call(Rt::DateInteger);
        self.call(Rt::DateCivil);
        let parts = [(); 3].map(|()| self.f.local(V::I32));
        let [month_width, day_width] = [(); 2].map(|()| self.f.local(V::I32));
        self.f.set(&parts);
        for (part, width) in [(parts[1], month_width), (parts[2], day_width)] {
            self.f.ops([
                I::LocalGet(part),
                I::I32Const(10),
                I::I32GeU,
                I::I32Const(1),
                I::I32Add,
                I::LocalSet(width),
            ]);
        }
        self.f.op(I::I32Const(0));
        for item in &items {
            self.f.op(format_width(item, month_width, day_width));
            self.f.op(I::I32Add);
        }
        self.f.op(I::LocalSet(len));
        self.date_text_room(len);
        self.f.ops([I::LocalTee(out), I::LocalSet(at)]);
        for item in &items {
            if let Item::Field { part, .. } = item {
                self.f.get(&[*parts.get(*part).ok_or_else(internal)?, at]);
                self.f.op(format_width(item, month_width, day_width));
                self.call(Rt::DateWriteDigits);
            } else {
                let text = item.literal().ok_or_else(internal)?;
                let address = self.data.place(text.as_bytes())?;
                self.f
                    .ops([I::LocalGet(at), int(address), I::I32Const(item.width()), COPY]);
            }
            self.f.op(I::LocalGet(at));
            self.f.op(format_width(item, month_width, day_width));
            self.f.ops([I::I32Add, I::LocalSet(at)]);
        }
        self.f.get(&[out, len]);
        self.f.release(&parts);
        self.f.release(&[len, out, at, month_width, day_width]);
        Ok(())
    }
}

fn format_width(item: &Item<'_>, month: u32, day: u32) -> I<'static> {
    match item {
        Item::Field { part: 1, padded: false } => I::LocalGet(month),
        Item::Field { part: 2, padded: false } => I::LocalGet(day),
        _ => I::I32Const(item.width()),
    }
}
