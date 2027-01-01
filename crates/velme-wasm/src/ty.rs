//! The static types of a goal's IR and their layout in linear memory (`runtime/31` §3). The interpreter's values
//! carry their shape; emitted code has only the types, so every node is typed here first, by the validator's rules
//! (`compiler/21` §6, stage 4) over IR the validator has already accepted.

use std::collections::{BTreeMap, HashMap};

use velme_builtins::memory::{BOOLEAN_BYTES, HEADER_BYTES, NUMBER_BYTES};
use velme_builtins::{Builtin, Function};
use velme_ir::{BinaryOperator, Goal, Node, Type, UnaryOperator};

use crate::EmitError;
use crate::abi::RECORD_PREFIX;
use crate::code::V;

/// A value type with its record names resolved. An optional is never of an optional (`compiler/21` §2.1).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Ty {
    Number,
    Date,
    Boolean,
    /// The type of a bare `nothing`; it takes no slot, and the only type that holds it is a list.
    Nothing,
    Text,
    List(Box<Ty>),
    Map(Box<Ty>, Box<Ty>),
    Entry(Box<Ty>, Box<Ty>),
    Optional(Box<Ty>),
    /// A record, by its index in [`Types`].
    Record(usize),
}

impl Ty {
    /// `T?`, where `T??` is `T?`.
    pub(crate) fn optional(self) -> Ty {
        match self {
            Ty::Optional(_) => self,
            other => Ty::Optional(Box::new(other)),
        }
    }
}

/// R-TYP-20: `from` is assignable to `to`.
pub(crate) fn assignable(from: &Ty, to: &Ty) -> bool {
    from == to || matches!(to, Ty::Optional(inner) if *from == Ty::Nothing || from == &**inner)
}

/// R-TYP-26: the least type both are assignable to.
pub(crate) fn join(a: &Ty, b: &Ty) -> Option<Ty> {
    if assignable(a, b) {
        Some(b.clone())
    } else if assignable(b, a) {
        Some(a.clone())
    } else if *a == Ty::Nothing {
        Some(b.clone().optional())
    } else if *b == Ty::Nothing {
        Some(a.clone().optional())
    } else {
        None
    }
}

/// A record type laid out: its logical size, then its fields in declared order, each in its slot (§3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Record {
    pub(crate) fields: Vec<Field>,
    /// Shared effective JSON keys in declared order when at least one differs from its Velme name.
    pub(crate) json_keys: Option<std::sync::Arc<[String]>>,
    /// The bytes of its slot, the size before the fields included.
    pub(crate) slot: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Field {
    pub(crate) name: String,
    /// The effective JSON key used by `decode` and `encode_json` (R-SYN-30, R-IR-43).
    pub(crate) json_key: String,
    pub(crate) ty: Ty,
    /// Where its slot starts in the record's.
    pub(crate) offset: u32,
}

/// The record types of a goal. One the emitter has no layout for says why, and declines the goal only if the goal
/// uses it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Types {
    api_json: bool,
    names: Vec<String>,
    records: Vec<Result<Record, &'static str>>,
    /// Each domain's base: a domain is laid out as its base (`compiler/21` R-IR-24).
    domains: BTreeMap<String, Type>,
}

impl Types {
    pub(crate) fn new(goal: &Goal) -> Result<Types, EmitError> {
        let mut types = Types {
            api_json: goal.ir_version == velme_ir::API_IR_VERSION
                && goal.builtins_version == velme_builtins::API_BUILTINS_VERSION,
            names: goal.types.keys().cloned().collect(),
            records: Vec::new(),
            domains: goal
                .domains
                .iter()
                .map(|(name, d)| (name.clone(), d.base.clone()))
                .collect(),
        };
        let mut fields = Vec::with_capacity(types.names.len());
        let mut record_keys = Vec::with_capacity(types.names.len());
        let mut field_keys = Vec::with_capacity(types.names.len());
        for record in goal.types.values() {
            let resolved: Result<Vec<(String, Ty)>, EmitError> = record
                .fields
                .iter()
                .map(|f| Ok((f.name.clone(), inside(types.resolve(&f.ty)?)?)))
                .collect();
            fields.push(resolved?);
            record_keys.push(record.json_keys());
            field_keys.push(
                record
                    .fields
                    .iter()
                    .map(|f| f.effective_json_key().to_owned())
                    .collect::<Vec<_>>(),
            );
        }
        // A record's slot holds its fields' slots, so a record is laid out after the records it holds.
        let mut slots: Vec<Option<Result<u32, &'static str>>> = vec![None; fields.len()];
        let mut open = vec![false; fields.len()];
        let known: Vec<Result<u32, &'static str>> = (0..fields.len())
            .map(|index| record_slot(index, &fields, &mut slots, &mut open))
            .collect();
        for (((fields, keys), json_keys), slot) in fields.into_iter().zip(field_keys).zip(record_keys).zip(known) {
            let laid = slot.and_then(|slot| {
                let mut offset = RECORD_PREFIX;
                let mut laid = Vec::with_capacity(fields.len());
                for ((name, ty), json_key) in fields.into_iter().zip(keys) {
                    let size = slot_with(&ty, &slots)?;
                    laid.push(Field {
                        name,
                        json_key,
                        ty,
                        offset,
                    });
                    offset = offset.saturating_add(size);
                }
                Ok(Record {
                    fields: laid,
                    json_keys,
                    slot,
                })
            });
            types.records.push(laid);
        }
        Ok(types)
    }

    /// `ty` with its record names resolved.
    pub(crate) fn resolve(&self, ty: &Type) -> Result<Ty, EmitError> {
        Ok(match ty {
            Type::Map { key, value } => Ty::Map(Box::new(self.resolve(key)?), Box::new(self.resolve(value)?)),
            Type::Entry { key, value } => Ty::Entry(Box::new(self.resolve(key)?), Box::new(self.resolve(value)?)),
            Type::Number {} => Ty::Number,
            Type::Date {} => Ty::Date,
            Type::Text {} => Ty::Text,
            Type::Boolean {} => Ty::Boolean,
            Type::Nothing {} => Ty::Nothing,
            Type::Optional { of } => inside(self.resolve(of)?)?.optional(),
            // A list of `Nothing` is a length: its items take no slot and no bytes (`runtime/30` §7.1).
            Type::List { of } => Ty::List(Box::new(self.resolve(of)?)),
            Type::Record { name } => Ty::Record(self.names.iter().position(|n| n == name).ok_or_else(internal)?),
            // Erased to its base, which is never a domain (R-IR-24); membership is checked outside the module.
            Type::Domain { name } => self.resolve(self.domains.get(name).ok_or_else(internal)?)?,
        })
    }

    /// The layout of record `index`, which the goal uses: one without a layout declines the goal (R-SBX-02).
    pub(crate) fn record(&self, index: usize) -> Result<&Record, EmitError> {
        match self.records.get(index) {
            Some(Ok(record)) => Ok(record),
            Some(Err(why)) => Err(EmitError::Declined(why)),
            None => Err(internal()),
        }
    }

    /// The name of record `index`.
    pub(crate) fn name(&self, index: usize) -> Option<&str> {
        self.names.get(index).map(String::as_str)
    }

    /// The bytes of a slot of `ty` (§3).
    pub(crate) fn slot(&self, ty: &Ty) -> Result<u32, EmitError> {
        Ok(match ty {
            Ty::Record(index) => self.record(*index)?.slot,
            Ty::Entry(key, value) => RECORD_PREFIX
                .checked_add(self.slot(key)?)
                .and_then(|n| n.checked_add(self.slot(value).ok()?))
                .ok_or_else(internal)?,
            scalar => scalar_slot(scalar),
        })
    }

    /// `ty` as values on the stack or in locals: a `Number` is `lo` and `hi`, a text or list its pointer and length,
    /// an optional its tag and then its value, and a record the address of its slot. Only in memory is an optional
    /// boxed (§3).
    pub(crate) fn flat(&self, ty: &Ty) -> Vec<V> {
        match ty {
            Ty::Number | Ty::Date => vec![V::I64, V::I64],
            Ty::Boolean | Ty::Record(_) | Ty::Map(..) | Ty::Entry(..) => vec![V::I32],
            Ty::Nothing => Vec::new(),
            Ty::Text | Ty::List(_) => vec![V::I32, V::I32],
            Ty::Optional(of) => {
                let mut flat = vec![V::I32];
                flat.extend(self.flat(of));
                flat
            }
        }
    }

    /// The logical size of any value of `ty` (`runtime/30` §7.1), if it is the same for all of them.
    pub(crate) fn fixed_bytes(&self, ty: &Ty) -> Option<u64> {
        match ty {
            Ty::Number | Ty::Date => Some(NUMBER_BYTES),
            Ty::Boolean => Some(BOOLEAN_BYTES),
            Ty::Nothing => Some(0),
            Ty::Text | Ty::List(_) | Ty::Map(..) | Ty::Optional(_) => None,
            Ty::Entry(key, value) => Some(HEADER_BYTES + self.fixed_bytes(key)? + self.fixed_bytes(value)?),
            Ty::Record(index) => {
                let record = self.records.get(*index)?.as_ref().ok()?;
                record.fields.iter().try_fold(HEADER_BYTES, |total, field| {
                    Some(total.saturating_add(self.fixed_bytes(&field.ty)?))
                })
            }
        }
    }
}

fn internal() -> EmitError {
    EmitError::Internal("the IR names a type the validator should have rejected".to_owned())
}

/// What the host needs of a goal to call its module (R-SBX-03): the layouts the module was emitted with, so the two
/// sides cannot disagree on one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Signature {
    pub(crate) types: Types,
    /// The inputs in declared order, each with where its slot starts from `input_ptr`.
    pub(crate) inputs: Vec<(Ty, u32)>,
    /// The bytes of the inputs' slots together.
    pub(crate) input_bytes: u32,
    pub(crate) output: Ty,
}

/// The slot of a type that isn't a record (§3). A `T?` is one pointer, whatever `T` is, so an absent one takes no
/// more than the 8 bytes it is charged (`runtime/30` §7.1, D-119).
fn scalar_slot(ty: &Ty) -> u32 {
    match ty {
        Ty::Number | Ty::Date => 16,
        Ty::Boolean | Ty::Text | Ty::List(_) | Ty::Map(..) | Ty::Optional(_) => 8,
        Ty::Nothing | Ty::Record(_) | Ty::Entry(..) => 0,
    }
}

/// The slot of `ty`, given the record slots worked out so far.
fn slot_with(ty: &Ty, slots: &[Option<Result<u32, &'static str>>]) -> Result<u32, &'static str> {
    match ty {
        Ty::Record(index) => slots.get(*index).copied().flatten().unwrap_or(Err(HOLDS_ITSELF)),
        scalar => Ok(scalar_slot(scalar)),
    }
}

/// Works out the slot of record `index` and of the records it holds inline. A list or an optional is a pointer, so
/// a record may reach itself through one; one that holds itself inline has no layout.
fn record_slot(
    index: usize,
    fields: &[Vec<(String, Ty)>],
    slots: &mut Vec<Option<Result<u32, &'static str>>>,
    open: &mut Vec<bool>,
) -> Result<u32, &'static str> {
    if let Some(known) = slots.get(index).copied().flatten() {
        return known;
    }
    if open.get(index).copied().unwrap_or(true) {
        return Err(HOLDS_ITSELF);
    }
    if let Some(flag) = open.get_mut(index) {
        *flag = true;
    }
    let mut total = Ok(RECORD_PREFIX);
    for (_, ty) in fields.get(index).map(Vec::as_slice).unwrap_or_default() {
        let size = match ty {
            Ty::Record(held) => record_slot(*held, fields, slots, open),
            scalar => Ok(scalar_slot(scalar)),
        };
        // An address is an `i32` in emitted code.
        total = total.and_then(|total: u32| {
            total
                .checked_add(size?)
                .filter(|total| i32::try_from(*total).is_ok())
                .ok_or(TOO_WIDE)
        });
    }
    if let Some(slot) = slots.get_mut(index) {
        *slot = Some(total);
    }
    total
}

const HOLDS_ITSELF: &str = "a record type that holds itself";

/// A record whose slot no address reaches. It is about addresses only: no scratch frame holds a record (R-SBX-19).
const TOO_WIDE: &str = "a record type too wide for one memory";

/// The type of every node of a goal's body, by the node's address: looked up, never iterated (CC-DET-01).
#[derive(Debug)]
pub(crate) struct Typing {
    of: HashMap<*const Node, Ty>,
}

impl Typing {
    /// Types `body` with `inputs` in scope.
    pub(crate) fn new(types: &Types, inputs: &[(&str, Ty)], body: &Node) -> Result<Typing, EmitError> {
        let mut typer = Typer {
            types,
            inputs,
            scope: Vec::new(),
            functions: Vec::new(),
            of: HashMap::new(),
        };
        typer.node(body)?;
        Ok(Typing { of: typer.of })
    }

    pub(crate) fn of(&self, node: &Node) -> Result<&Ty, EmitError> {
        self.of.get(&std::ptr::from_ref(node)).ok_or_else(untyped)
    }
}

fn untyped() -> EmitError {
    EmitError::Internal("the IR has a node the validator should have rejected".to_owned())
}

struct Typer<'a> {
    types: &'a Types,
    inputs: &'a [(&'a str, Ty)],
    scope: Vec<(&'a str, Ty)>,
    /// The functions of the body's `letfn` group: each name with its parameters' types and its output type.
    functions: Vec<(&'a str, Vec<Ty>, Ty)>,
    of: HashMap<*const Node, Ty>,
}

impl<'a> Typer<'a> {
    fn node(&mut self, node: &'a Node) -> Result<Ty, EmitError> {
        let ty = self.kind(node)?;
        self.of.insert(std::ptr::from_ref(node), ty.clone());
        Ok(ty)
    }

    fn kind(&mut self, node: &'a Node) -> Result<Ty, EmitError> {
        Ok(match node {
            Node::Literal { ty, .. } => self.types.resolve(ty)?,
            Node::Input { name } => lookup(self.inputs, name)?,
            Node::Local { name } => lookup(&self.scope, name)?,
            // `T?` of a `T` that is never optional at the top (R-IR-25).
            Node::Decode { text, ty } => {
                self.node(text)?;
                inside(self.types.resolve(ty)?)?.optional()
            }
            Node::Record { ty, fields } => {
                for field in fields.values() {
                    self.node(field)?;
                }
                self.types.resolve(&Type::Record { name: ty.clone() })?
            }
            Node::List { of, items } => {
                for item in items {
                    self.node(item)?;
                }
                Ty::List(Box::new(self.types.resolve(of)?))
            }
            Node::FieldGet { of, field } => match self.node(of)? {
                Ty::Date => Ty::Number,
                Ty::Entry(key, _) if field == "key" => *key,
                Ty::Entry(_, value) if field == "value" => *value,
                Ty::Record(index) => {
                    let record = self.types.record(index)?;
                    record
                        .fields
                        .iter()
                        .find(|f| f.name == *field)
                        .ok_or_else(untyped)?
                        .ty
                        .clone()
                }
                _ => return Err(untyped()),
            },
            Node::BinaryOp { op, left, right } => {
                let left_ty = self.node(left)?;
                self.node(right)?;
                if *op == BinaryOperator::Add && left_ty == Ty::Text {
                    return Ok(Ty::Text);
                }
                match op {
                    BinaryOperator::Add | BinaryOperator::Sub | BinaryOperator::Mul | BinaryOperator::Div => Ty::Number,
                    BinaryOperator::Lt
                    | BinaryOperator::Le
                    | BinaryOperator::Gt
                    | BinaryOperator::Ge
                    | BinaryOperator::Eq
                    | BinaryOperator::Ne
                    | BinaryOperator::And
                    | BinaryOperator::Or => Ty::Boolean,
                }
            }
            Node::UnaryOp { op, arg } => {
                self.node(arg)?;
                match op {
                    UnaryOperator::Neg => Ty::Number,
                    UnaryOperator::Not | UnaryOperator::IsEmpty => Ty::Boolean,
                }
            }
            Node::Let { bind, body } => {
                let mark = self.scope.len();
                for (name, value) in bind {
                    let ty = self.node(value)?;
                    self.scope.push((name, ty));
                }
                let ty = self.node(body)?;
                self.scope.truncate(mark);
                ty
            }
            Node::Condition { cond, then, otherwise } => {
                self.node(cond)?;
                let (a, b) = (self.node(then)?, self.node(otherwise)?);
                join(&a, &b).ok_or_else(untyped)?
            }
            Node::Narrow { of, default } => {
                let found = self.node(of)?;
                let fallback = self.node(default)?;
                match found {
                    Ty::Optional(inner) => *inner,
                    Ty::Nothing => fallback,
                    _ => return Err(untyped()),
                }
            }
            Node::Map { list, func, items } => {
                let element = self.element(list)?;
                let result = self.lambda(&func.param, element, &func.body)?;
                // The validator typed the body too (§7.1): the two must agree on what the items cost.
                if items.optional() != Some(matches!(result, Ty::Optional(_))) {
                    return Err(untyped());
                }
                Ty::List(Box::new(result))
            }
            Node::Filter { list, func } | Node::Sort { list, key: func, .. } => {
                let element = self.element(list)?;
                self.lambda(&func.param, element.clone(), &func.body)?;
                Ty::List(Box::new(element))
            }
            Node::Find { list, func } => {
                let element = self.element(list)?;
                self.lambda(&func.param, element.clone(), &func.body)?;
                inside(element)?.optional()
            }
            Node::All { list, func } | Node::Any { list, func } => {
                let element = self.element(list)?;
                self.lambda(&func.param, element, &func.body)?;
                Ty::Boolean
            }
            Node::Reduce { list, init, func } => {
                let element = self.element(list)?;
                let acc = self.node(init)?;
                let mark = self.scope.len();
                self.scope.push((&func.acc, acc.clone()));
                self.scope.push((&func.param, element));
                self.node(&func.body)?;
                self.scope.truncate(mark);
                acc
            }
            Node::Builtin { name, args } => self.builtin(name, args)?,
            Node::LetFn { fns, body } => {
                for function in fns {
                    let params = function.params.iter().map(|(_, ty)| self.types.resolve(ty));
                    let params = params.collect::<Result<Vec<Ty>, EmitError>>()?;
                    let output = self.types.resolve(&function.output)?;
                    self.functions.push((&function.name, params, output));
                }
                for (function, (_, params, _)) in fns.iter().zip(self.functions.clone()) {
                    // The group is at the body's root, so a function's body sees its parameters alone (R-IR-31).
                    let names = function.params.iter().map(|(name, _)| name.as_str());
                    let outer = std::mem::replace(&mut self.scope, names.zip(params).collect());
                    self.node(&function.body)?;
                    self.scope = outer;
                }
                self.node(body)?
            }
            Node::Apply { func, args } => {
                for arg in args {
                    self.node(arg)?;
                }
                let function = self.functions.iter().find(|(name, ..)| name == func);
                function.map(|(_, _, output)| output.clone()).ok_or_else(untyped)?
            }
            Node::Effect { op, args } => {
                for arg in args {
                    self.node(arg)?;
                }
                let import = crate::abi::Import::ALL
                    .into_iter()
                    .find(|import| import.operation().is_some_and(|operation| operation.name == op))
                    .ok_or_else(untyped)?;
                match import {
                    crate::abi::Import::EffectToday => Ty::Date,
                    crate::abi::Import::EffectNowMs | crate::abi::Import::EffectFreshSeed => Ty::Number,
                    crate::abi::Import::EffectReadText | crate::abi::Import::EffectFetchText => Ty::Text.optional(),
                    crate::abi::Import::EffectListFiles => Ty::List(Box::new(Ty::Text)),
                    crate::abi::Import::EffectPostJson
                    | crate::abi::Import::EffectNotify
                    | crate::abi::Import::EffectPutJson
                    | crate::abi::Import::EffectPatchJson
                    | crate::abi::Import::EffectDelete => Ty::Boolean,
                    crate::abi::Import::EffectFetch | crate::abi::Import::EffectRequest => {
                        self.types.resolve(&Type::Record {
                            name: velme_builtins::HTTP_RESPONSE.to_owned(),
                        })?
                    }
                    _ => return Err(untyped()),
                }
            }
            Node::GroupBy { list, func } => {
                let item = self.element(list)?;
                let key = self.lambda(&func.param, item.clone(), &func.body)?;
                Ty::Map(Box::new(key), Box::new(Ty::List(Box::new(item))))
            }
            Node::ToMap { list, func, values } => {
                let item = self.element(list)?;
                let mark = self.scope.len();
                self.scope.push((&func.param, item));
                let key = self.node(&func.key)?;
                let value = self.node(&func.value)?;
                self.scope.truncate(mark);
                if values.optional() != Some(matches!(value, Ty::Optional(_))) {
                    return Err(untyped());
                }
                Ty::Map(Box::new(key), Box::new(value))
            }
            Node::MapLit {
                key,
                value,
                entries,
                values,
            } => {
                let annotation = self.types.resolve(value)?;
                let mut joined = None;
                for (key, value) in entries {
                    self.node(key)?;
                    let found = self.node(value)?;
                    joined = Some(match joined {
                        None => found,
                        Some(previous) => join(&previous, &found).unwrap_or_else(|| annotation.clone()),
                    });
                }
                let value = joined.unwrap_or(annotation);
                if values.optional() != Some(matches!(value, Ty::Optional(_))) {
                    return Err(untyped());
                }
                Ty::Map(Box::new(self.types.resolve(key)?), Box::new(value))
            }
            Node::Call(_) => return Err(untyped()),
        })
    }

    /// The element type of the list `node` gives.
    fn element(&mut self, node: &'a Node) -> Result<Ty, EmitError> {
        match self.node(node)? {
            Ty::List(element) => Ok(*element),
            _ => Err(untyped()),
        }
    }

    // Keep builtin temporaries out of the recursive node visitor, including at MAX_DEPTH.
    fn builtin(&mut self, name: &str, args: &'a [Node]) -> Result<Ty, EmitError> {
        for arg in args {
            self.node(arg)?;
        }
        let function = Builtin::lookup(name, self.types.api_json)
            .and_then(|b| b.function)
            .ok_or_else(untyped)?;
        Ok(match function {
            Function::Date | Function::AddDays | Function::AddMonths | Function::AddYears | Function::EndOfMonth => {
                Ty::Date
            }
            Function::JsonItems => Ty::List(Box::new(Ty::Text)).optional(),
            Function::JsonField => Ty::Text.optional(),
            Function::ParseDate => Ty::Date.optional(),
            Function::FormatDate => Ty::Text,
            Function::DaysBetween
            | Function::MonthsBetween
            | Function::YearsBetween
            | Function::Weekday
            | Function::Length
            | Function::Sum
            | Function::Abs
            | Function::Floor
            | Function::Ceil
            | Function::Round
            | Function::Clamp
            | Function::Pow
            | Function::Random => Ty::Number,
            Function::IsEmpty | Function::Contains | Function::StartsWith | Function::EndsWith => Ty::Boolean,
            Function::Maximum | Function::Minimum => {
                let Ty::List(item) = self
                    .of
                    .get(&(args.first().ok_or_else(untyped)? as *const Node))
                    .ok_or_else(untyped)?
                else {
                    return Err(untyped());
                };
                // The empty, untyped list resolves to the Number overload (D-244).
                if **item == Ty::Date {
                    Ty::Date.optional()
                } else {
                    Ty::Number.optional()
                }
            }
            Function::Concat
            | Function::ToText
            | Function::EncodeJson
            | Function::Trim
            | Function::Lower
            | Function::Upper
            | Function::Replace
            | Function::Join
            | Function::ToFixed => Ty::Text,
            Function::Header => Ty::Text.optional(),
            Function::ToNumber | Function::ParseNumber => Ty::Number.optional(),
            Function::Range => Ty::List(Box::new(Ty::Number)),
            Function::Get | Function::Keys | Function::Values | Function::Entries => {
                let Ty::Map(key, value) = self
                    .of
                    .get(&(args.first().ok_or_else(untyped)? as *const Node))
                    .ok_or_else(untyped)?
                else {
                    return Err(untyped());
                };
                match function {
                    Function::Get if args.len() == 2 => value.as_ref().clone().optional(),
                    Function::Get => *value.clone(),
                    Function::Keys => Ty::List(key.clone()),
                    Function::Values => Ty::List(value.clone()),
                    _ => Ty::List(Box::new(Ty::Entry(key.clone(), value.clone()))),
                }
            }
            Function::Split | Function::SplitCsv => Ty::List(Box::new(Ty::Text)),
            Function::At | Function::Slice => {
                // Arguments were visited above. Rewalking nested slices here grows exponentially.
                let Ty::List(of) = self
                    .of
                    .get(&(args.first().ok_or_else(untyped)? as *const Node))
                    .ok_or_else(untyped)?
                else {
                    return Err(untyped());
                };
                if function == Function::At {
                    *of.clone()
                } else {
                    Ty::List(of.clone())
                }
            }
        })
    }

    /// The type of `body` with `param` bound to `element`.
    fn lambda(&mut self, param: &'a str, element: Ty, body: &'a Node) -> Result<Ty, EmitError> {
        let mark = self.scope.len();
        self.scope.push((param, element));
        let ty = self.node(body);
        self.scope.truncate(mark);
        ty
    }
}

/// `ty` as the type of a record field or of a present optional.
fn inside(ty: Ty) -> Result<Ty, EmitError> {
    match ty {
        Ty::Nothing => Err(EmitError::Declined("a type that holds Nothing")),
        ty => Ok(ty),
    }
}

fn lookup(scope: &[(&str, Ty)], name: &str) -> Result<Ty, EmitError> {
    scope
        .iter()
        .rev()
        .find(|(n, _)| *n == name)
        .map(|(_, ty)| ty.clone())
        .ok_or_else(untyped)
}
