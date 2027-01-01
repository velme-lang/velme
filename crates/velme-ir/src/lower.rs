//! Lowering of the compiler-owned parts of a goal from HIR to IR (`compiler/20` §2): its call section (R-CMP-08) and
//! the types it names.

use std::collections::BTreeMap;

use velme_diagnostics::Diagnostic;
use velme_sema::hir::{self, ArmLine, Expr, ExprKind, GoalId, Program, Type as HirType};

use crate::fingerprint::tables;
use crate::node::{
    ArmCall, Bound, Call, CallNode, Domain, FOR_ITEM, ForEach, Gate, GateArm, GateForm, Goal, ItemShape, Lambda,
    Length, Node, RecordType, Type,
};
use crate::{Versions, signature};

/// The call section of `goal`: one `call` node per binding, in source order, each with its child's signature
/// (`compiler/21` R-IR-09), and one `gate` node per conditional block at its place, its conditions lowered by
/// `condition` (R-IR-29); empty for a leaf goal. It is what a composite candidate is joined with (R-CMP-08) and what a
/// complete goal's `calls` must equal (R-IR-16). A condition is a check expression, lowered by `language/13` R-CHK-11,
/// which `velme-check` owns (`compiler/20` §2): it passes that lowering in.
pub fn calls(
    program: &Program,
    goal: GoalId,
    condition: &dyn Fn(&Expr) -> Result<Node, Diagnostic>,
) -> Result<Vec<CallNode>, Diagnostic> {
    let goal = program.goals.get(goal.0).ok_or_else(Diagnostic::internal_error)?;
    let mut lowering = Args {
        program,
        goal,
        projections: 0,
        arm: None,
        in_for: false,
    };
    let mut out = Vec::new();
    let mut lines = goal.bindings.iter().peekable();
    while let Some(binding) = lines.next() {
        let Some(arm) = binding.arm else {
            lowering.arm = None;
            out.push(CallNode::Call(lowering.call(binding)?));
            continue;
        };
        let gate = goal.gates.get(arm.gate).ok_or_else(Diagnostic::internal_error)?;
        let mut arms: Vec<Vec<ArmCall>> = vec![Vec::new(); gate.arms()];
        // The block's lines are contiguous, its arms in turn.
        let mut line = Some(binding);
        while let Some(binding) = line {
            let here = binding.arm.ok_or_else(Diagnostic::internal_error)?;
            lowering.arm = Some(here);
            let call = lowering.call(binding)?;
            arms.get_mut(here.arm)
                .ok_or_else(Diagnostic::internal_error)?
                .push(ArmCall::Call(call));
            line = lines.next_if(|b| b.arm.is_some_and(|a| a.gate == arm.gate));
        }
        let otherwise = gate.otherwise.then(|| arms.pop()).flatten();
        let arms = gate
            .conds
            .iter()
            .zip(arms)
            .map(|(cond, calls)| {
                Ok(GateArm {
                    cond: condition(cond)?,
                    calls,
                })
            })
            .collect::<Result<Vec<_>, Diagnostic>>()?;
        out.push(CallNode::Gate(Gate {
            form: match gate.form {
                hir::GateForm::When => GateForm::When,
                hir::GateForm::Choose => GateForm::Choose,
            },
            arms,
            otherwise,
        }));
    }
    Ok(out)
}

/// The whole IR of the wired goal `goal` (`language/12` R-GOAL-12, D-4): the compiler's `calls` ([`calls`]), and as
/// `body` the binding `result`, which is the goal's output (`compiler/21` R-IR-03). Nothing is synthesized for it, so
/// it has no provider and needs none.
pub fn wired_goal(program: &Program, goal: GoalId, calls: Vec<CallNode>) -> Result<Goal, Diagnostic> {
    let target = program.goals.get(goal.0).ok_or_else(Diagnostic::internal_error)?;
    let (types, domains) = goal_tables(program, goal)?;
    let inputs = target
        .params
        .iter()
        .map(|p| {
            Ok((
                p.name.clone(),
                ir_type(program, &p.ty).ok_or_else(Diagnostic::internal_error)?,
            ))
        })
        .collect::<Result<Vec<_>, Diagnostic>>()?;
    let versions = Versions::select(program.version(), &target.effects);
    Ok(Goal {
        ir_version: versions.ir.to_owned(),
        builtins_version: versions.builtins.to_owned(),
        goal: target.name.clone(),
        effects: target.effects.clone(),
        types,
        domains,
        inputs,
        output: ir_type(program, &target.output).ok_or_else(Diagnostic::internal_error)?,
        calls,
        body: Node::Local {
            name: "result".to_owned(),
        },
    })
}

/// An IR goal's `types` and `domains`, by name (`compiler/21` R-IR-01, R-IR-24).
pub type Tables = (BTreeMap<String, RecordType>, BTreeMap<String, Domain>);

/// The result type reached by a goal's declared HTTP capabilities (R-IR-01).
pub fn http_result_type(program: &Program, goal: &hir::Goal) -> Result<Option<HirType>, Diagnostic> {
    if !goal
        .effects
        .iter()
        .any(|effect| effect == "fetch" || effect == velme_builtins::send::CAPABILITY)
    {
        return Ok(None);
    }
    let index = program
        .types
        .iter()
        .position(|record| record.name == velme_builtins::HTTP_RESPONSE)
        .ok_or_else(Diagnostic::internal_error)?;
    Ok(Some(HirType::Record(hir::TypeId(index))))
}

/// The IR's `types` and `domains` of `goal`, by name: the records and domains its inputs, output and calls' signatures
/// reach (`compiler/21` R-IR-01, R-IR-24). What the compiler writes, and a candidate is completed with (`compiler/22`
/// R-SYNTH-10).
pub fn goal_tables(program: &Program, goal: GoalId) -> Result<Tables, Diagnostic> {
    let target = program.goals.get(goal.0).ok_or_else(Diagnostic::internal_error)?;
    let http_result = http_result_type(program, target)?;
    let mut roots: Vec<&HirType> = target.params.iter().map(|p| &p.ty).chain([&target.output]).collect();
    roots.extend(http_result.iter());
    for binding in &target.bindings {
        let callee = program
            .goals
            .get(binding.callee.0)
            .ok_or_else(Diagnostic::internal_error)?;
        roots.extend(callee.params.iter().map(|p| &p.ty).chain([&callee.output]));
    }
    tables(program, roots).ok_or_else(Diagnostic::internal_error)
}

/// `ty` as IR (`compiler/21` §2.1); `None` for a type with an error, which a checked program never has.
pub fn ir_type(program: &Program, ty: &HirType) -> Option<Type> {
    Some(match ty {
        HirType::Number => Type::Number {},
        HirType::Date => Type::Date {},
        HirType::Text => Type::Text {},
        HirType::Boolean => Type::Boolean {},
        HirType::Nothing => Type::Nothing {},
        HirType::Optional(inner) => Type::Optional {
            of: Box::new(ir_type(program, inner)?),
        },
        HirType::List(element) => Type::List {
            of: Box::new(ir_type(program, element)?),
        },
        HirType::Map(key, value) => Type::Map {
            key: Box::new(ir_type(program, key)?),
            value: Box::new(ir_type(program, value)?),
        },
        HirType::Entry(key, value) => Type::Entry {
            key: Box::new(ir_type(program, key)?),
            value: Box::new(ir_type(program, value)?),
        },
        HirType::Record(id) => Type::Record {
            name: program.record(*id)?.name.clone(),
        },
        HirType::Domain(id, _) => Type::Domain {
            name: program.domain(*id)?.name.clone(),
        },
        HirType::Error => return None,
    })
}

/// `ty` as a body annotation (`literal.type`, `list.of`): its IR type with every domain replaced by its base, since a
/// body never names a Domain (`compiler/21` R-IR-25).
pub fn body_type(program: &Program, ty: &HirType) -> Option<Type> {
    ir_type(program, &ty.erased())
}

/// The `domains` entry of `domain` (`compiler/21` R-IR-24): its base and the simple constraints extracted from its
/// condition (R-CHK-14), bounds as their exact values; residual conditions stay in HIR (R-CHK-15).
pub(crate) fn domain_entry(program: &Program, domain: &hir::DomainType) -> Option<Domain> {
    let bound = |b: &Option<hir::Bound>| -> Option<Option<Bound>> {
        let Some(b) = b else { return Some(None) };
        Some(Some(Bound {
            value: serde_json::from_str(&number(&b.value)?).ok()?,
            inclusive: b.inclusive,
        }))
    };
    let c = &domain.constraints;
    let members = match &domain.rule {
        hir::DomainRule::OneOf { members } => Some(members.clone()),
        hir::DomainRule::Where { .. } => None,
    };
    let (min, max) = (bound(&c.min_length)?, bound(&c.max_length)?);
    Some(Domain {
        base: ir_type(program, &domain.base)?,
        lower: bound(&c.lower)?,
        upper: bound(&c.upper)?,
        whole: c.whole,
        members,
        length: (min.is_some() || max.is_some()).then_some(Length { lower: min, upper: max }),
    })
}

/// A `NUMBER` literal's value in its R-TYP-08 rendering, so `0820.0` and `820` are the same source.
pub(crate) fn number(text: &str) -> Option<String> {
    velme_sema::number(text).map(|n| n.to_string())
}

/// The arguments of one goal's calls being lowered. `None` anywhere below means HIR that [`velme_sema::analyze`]
/// doesn't return: an index out of range, a type with an error, or an argument R-GOAL-08 rejects.
struct Args<'p> {
    program: &'p Program,
    goal: &'p hir::Goal,
    /// Lambda parameters made for projections so far, across the whole call section, so each is unique (R-IR-12).
    projections: usize,
    /// The conditional block's arm the line being lowered is in, if it is in one.
    arm: Option<ArmLine>,
    /// Whether the binding being lowered is a `for` binding, whose arguments may read its item as [`FOR_ITEM`].
    in_for: bool,
}

impl Args<'_> {
    /// The `call` node of `binding`, with its `for` if it is a `for` binding (`compiler/21` R-IR-30).
    fn call(&mut self, binding: &hir::Binding) -> Result<Call, Diagnostic> {
        let callee = self
            .program
            .goals
            .get(binding.callee.0)
            .ok_or_else(Diagnostic::internal_error)?;
        self.in_for = binding.each.is_some();
        let args = binding
            .args
            .iter()
            .map(|arg| self.arg(arg))
            .collect::<Option<Vec<_>>>()
            .ok_or_else(Diagnostic::internal_error)?;
        // A `for` binding's list is a path like an argument, narrowed the same way in a `when` arm; its item is stored
        // as the fixed compiler name `#item`, so the source's item name never reaches `calls` (R-IR-30, D-194).
        let each = match &binding.each {
            Some(each) => Some(ForEach {
                item: FOR_ITEM.to_owned(),
                list: Box::new(self.arg(&each.list).ok_or_else(Diagnostic::internal_error)?),
            }),
            None => None,
        };
        Ok(Call {
            binding: binding.name.clone(),
            goal: callee.name.clone(),
            goal_signature: signature(self.program, binding.callee)?.to_string(),
            args,
            each,
        })
    }

    /// A path from an input or an earlier binding, or a literal (`language/12` R-GOAL-08). Only a `when` arm narrows
    /// (R-GOAL-27): a path present there reads through `unwrap_or`, as IR narrows explicitly (`compiler/21` R-IR-05);
    /// its default is never evaluated.
    fn arg(&mut self, e: &Expr) -> Option<Node> {
        let node = self.unnarrowed(e)?;
        if matches!(self.declared(e)?, Some(HirType::Optional(_))) && !matches!(e.ty, HirType::Optional(_)) {
            let default = Node::Literal {
                ty: body_type(self.program, &e.ty)?,
                value: placeholder(self.program, &e.ty)?.into(),
            };
            return Some(Node::Narrow {
                of: Box::new(node),
                default: Box::new(default),
            });
        }
        Some(node)
    }

    /// The declared type of `e` if it is a path, before any narrowing (`language/11` R-TYP-22): a name of a
    /// conditional block has its block's type outside its arm, its line's inside.
    fn declared(&self, e: &Expr) -> Option<Option<HirType>> {
        Some(Some(match &e.kind {
            ExprKind::Input { index } => self.goal.params.get(*index)?.ty.clone(),
            ExprKind::Binding { index } => {
                let binding = self.goal.bindings.get(*index)?;
                let local = matches!((binding.arm, self.arm), (Some(a), Some(b)) if a.gate == b.gate && a.arm == b.arm);
                if local {
                    binding.ty.clone()
                } else {
                    self.goal.name_type(*index)?.clone()
                }
            }
            ExprKind::Field { base, field } => {
                let HirType::Record(id) = base.ty.widened() else {
                    return None;
                };
                self.program.record(*id)?.fields.get(*field)?.ty.clone()
            }
            _ => return Some(None),
        }))
    }

    /// `e` lowered, without the `unwrap_or` of a narrowed path.
    fn unnarrowed(&mut self, e: &Expr) -> Option<Node> {
        Some(match &e.kind {
            ExprKind::Number { text } => Node::Literal {
                ty: Type::Number {},
                value: serde_json::from_str::<serde_json::Value>(&number(text)?).ok()?.into(),
            },
            ExprKind::Text { value } => Node::Literal {
                ty: Type::Text {},
                value: serde_json::Value::from(value.clone()).into(),
            },
            ExprKind::Date { date, .. } => Node::Literal {
                ty: Type::Date {},
                value: serde_json::Value::from(date.to_string()).into(),
            },
            ExprKind::Bool { value } => Node::Literal {
                ty: Type::Boolean {},
                value: serde_json::Value::from(*value).into(),
            },
            ExprKind::Nothing => Node::Literal {
                ty: Type::Nothing {},
                value: serde_json::Value::Null.into(),
            },
            ExprKind::Input { index } => Node::Input {
                name: self.goal.params.get(*index)?.name.clone(),
            },
            ExprKind::Binding { index } => Node::Local {
                name: self.goal.bindings.get(*index)?.name.clone(),
            },
            // Only a `for` binding's arguments read its item, so the binding being lowered is that one.
            ExprKind::Item if self.in_for => Node::Local {
                name: FOR_ITEM.to_owned(),
            },
            ExprKind::Item => return None,
            ExprKind::Record { record, fields } => {
                let declared = self.program.record(*record)?;
                let mut lowered = BTreeMap::new();
                for (def, value) in declared.fields.iter().zip(fields) {
                    lowered.insert(def.name.clone(), self.arg(value)?);
                }
                Node::Record {
                    ty: declared.name.clone(),
                    fields: lowered,
                }
            }
            ExprKind::List { items } => {
                let HirType::List(element) = &e.ty else { return None };
                Node::List {
                    of: body_type(self.program, element)?,
                    items: items.iter().map(|item| self.arg(item)).collect::<Option<_>>()?,
                }
            }
            ExprKind::Field { base, field } => Node::FieldGet {
                field: self.field_name(&base.ty, *field)?,
                of: Box::new(self.arg(base)?),
            },
            // `xs.field` is `map(xs, e -> e.field)`, as a lowered check writes it; the parameter's name is one no
            // source can write, so it hides nothing.
            ExprKind::Project { base, field } => {
                let HirType::List(element) = &base.ty else { return None };
                let field = self.field_name(element, *field)?;
                let param = format!("#{}", self.projections);
                self.projections += 1;
                Node::Map {
                    items: ItemShape::default(),
                    list: Box::new(self.arg(base)?),
                    func: Lambda {
                        body: Box::new(Node::FieldGet {
                            of: Box::new(Node::Local { name: param.clone() }),
                            field,
                        }),
                        param,
                    },
                }
            }
            _ => return None,
        })
    }

    /// The name of field `index` of the record type `ty`.
    fn field_name(&self, ty: &HirType, index: usize) -> Option<String> {
        if *ty == HirType::Date {
            return hir::DATE_FIELDS.get(index).map(|field| (*field).to_owned());
        }
        let HirType::Record(id) = ty else { return None };
        Some(self.program.record(*id)?.fields.get(index)?.name.clone())
    }
}

/// Some value of `ty`, as the JSON of a literal: the never-evaluated default of a narrowing `unwrap_or` (`compiler/21`
/// R-IR-05), which the validator takes as a placeholder. Records are never recursive (R-TYP-18), so this ends.
pub fn placeholder(program: &Program, ty: &HirType) -> Option<serde_json::Value> {
    use serde_json::Value as Json;
    Some(match ty {
        HirType::Number => Json::from(0),
        HirType::Text => Json::String(String::new()),
        HirType::Boolean => Json::Bool(false),
        HirType::Nothing | HirType::Optional(_) => Json::Null,
        HirType::List(_) => Json::Array(Vec::new()),
        HirType::Map(..) | HirType::Entry(..) => return None,
        HirType::Record(id) => Json::Object(
            program
                .record(*id)?
                .fields
                .iter()
                .map(|f| Some((f.effective_json_key().to_owned(), placeholder(program, &f.ty)?)))
                .collect::<Option<_>>()?,
        ),
        HirType::Domain(_, base) => return placeholder(program, base),
        HirType::Date => Json::from("1970-01-01"),
        HirType::Error => return None,
    })
}
