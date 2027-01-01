//! The typed semantic model (HIR, `compiler/20` §4): resolved ids instead of names, with spans kept (R-CMP-11).

use serde::Serialize;
use velme_builtins::{Shape, Signature, limits};
use velme_diagnostics::Span;
/// The operators and keywords HIR expressions use, so HIR's consumers need not depend on `velme-syntax`.
pub use velme_syntax::Keyword;
pub use velme_syntax::ast::{BinaryOp, Quantifier, UnaryOp};

/// A record type: an index into [`Program::types`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct TypeId(pub usize);

/// A goal: an index into [`Program::goals`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct GoalId(pub usize);

/// A domain type: an index into [`Program::domains`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct DomainId(pub usize);

/// A checked file (`compiler/20` §4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Program {
    /// The language version from the header, or the one assumed without one (R-SYN-15).
    pub language_version: String,
    /// Record types, in source order; a record domain's underlying record is one of them (R-TYP-28).
    pub types: Vec<RecordType>,
    /// Domain types, in source order (`language/11` §7.1).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub domains: Vec<DomainType>,
    /// Goals, in source order.
    pub goals: Vec<Goal>,
}

/// Whether this checked effect set can use outbound operations (R-SYN-25).
pub fn allows_send(version: crate::LanguageVersion, effects: &[String]) -> bool {
    version.features().send && effects.iter().any(|effect| effect == velme_builtins::send::CAPABILITY)
}

impl Program {
    /// The parsed language version, which controls feature availability.
    pub fn version(&self) -> crate::LanguageVersion {
        crate::LanguageVersion::parse("velme", &self.language_version).unwrap_or(crate::LanguageVersion::DEFAULT)
    }

    /// The record type `id`.
    pub fn record(&self, id: TypeId) -> Option<&RecordType> {
        self.types.get(id.0)
    }

    /// The domain type `id`.
    pub fn domain(&self, id: DomainId) -> Option<&DomainType> {
        self.domains.get(id.0)
    }

    /// `ty` as a learner writes it: `List<Player?>`.
    pub fn type_name(&self, ty: &Type) -> String {
        ty.display(&self.types, &self.domains)
    }
}

/// `type Name = Base one of …`, `type Name = Base where …` or `type Name where …:` (`language/11` §7.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DomainType {
    /// Its name.
    pub name: String,
    /// `Number`, `Text`, or the underlying record of a record domain (R-TYP-28).
    pub base: Type,
    /// The closed set or the complete condition, which alone decides membership (R-CHK-15).
    pub rule: DomainRule,
    /// The simple constraints extracted from the condition's top-level conjunction (R-CHK-14).
    pub constraints: Constraints,
    /// The whole declaration.
    pub span: Span,
}

impl DomainType {
    /// Why `literal` isn't a member by the closed set or simple constraints, if it isn't: the literal as shown and the
    /// reason (`language/11` R-TYP-31). Residual conditions aren't evaluated here (R-CHK-15).
    pub fn literal_violation(&self, literal: &Literal<'_>) -> Option<(String, String)> {
        crate::domain::value_violation(self, literal)
    }
}

/// A Text or Number literal, checked against a domain's simple constraints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Literal<'a> {
    /// A Text literal.
    Text(&'a str),
    /// A Number literal, signed.
    Number(velme_builtins::Number),
}

/// What a domain admits (`language/11` R-TYP-28).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DomainRule {
    /// `one of …`: exact Text members in declaration order.
    OneOf {
        /// The members.
        members: Vec<String>,
    },
    /// `where …`: a Boolean condition on [`ExprKind::Value`].
    Where {
        /// The condition.
        condition: Expr,
    },
}

/// The simple constraints of a domain condition (`language/13` R-CHK-14), for generation and static literal checks;
/// membership still evaluates the whole condition (R-CHK-15).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Constraints {
    /// `value > n` / `value >= n` on Number.
    pub lower: Option<Bound>,
    /// `value < n` / `value <= n` on Number.
    pub upper: Option<Bound>,
    /// `value is whole` on Number.
    pub whole: bool,
    /// `value.length > n` / `>= n` on Text.
    pub min_length: Option<Bound>,
    /// `value.length < n` / `<= n` on Text.
    pub max_length: Option<Bound>,
}

/// One end of an interval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Bound {
    /// The literal's exact decimal text, signed.
    pub value: String,
    /// `>=` / `<=` rather than `>` / `<`.
    pub inclusive: bool,
}

/// Shared per-record-type cache of effective JSON keys, built once and cloned by every value of that type.
#[derive(Debug, Default)]
struct CachedKeys(std::sync::OnceLock<Option<std::sync::Arc<[String]>>>);

impl Clone for CachedKeys {
    fn clone(&self) -> Self {
        let next = std::sync::OnceLock::new();
        if let Some(keys) = self.0.get() {
            let _ = next.set(keys.clone());
        }
        Self(next)
    }
}

impl PartialEq for CachedKeys {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for CachedKeys {}

/// `type Name:` (`language/11` §7).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RecordType {
    /// Its name.
    pub name: String,
    /// Its fields, in declaration order (R-TYP-23).
    pub fields: Vec<FieldDef>,
    /// The whole declaration.
    pub span: Span,
    #[serde(skip)]
    cached_keys: CachedKeys,
}

impl RecordType {
    /// Constructs a record type from its name, fields and span.
    pub fn new(name: String, fields: Vec<FieldDef>, span: Span) -> Self {
        Self {
            name,
            fields,
            span,
            cached_keys: CachedKeys::default(),
        }
    }

    /// The field called `name`.
    pub fn field(&self, name: &str) -> Option<&FieldDef> {
        self.fields.iter().find(|f| f.name == name)
    }

    /// The field whose effective JSON key is `key` (R-SYN-30).
    pub fn field_by_json_key(&self, key: &str) -> Option<&FieldDef> {
        self.fields.iter().find(|f| f.effective_json_key() == key)
    }

    /// Effective JSON keys in declaration order when at least one differs from its Velme name, built once and shared
    /// across every constructed record value of this type.
    pub fn json_keys(&self) -> Option<std::sync::Arc<[String]>> {
        self.cached_keys
            .0
            .get_or_init(|| {
                self.fields.iter().any(|f| f.effective_json_key() != f.name).then(|| {
                    self.fields
                        .iter()
                        .map(|f| f.effective_json_key().to_owned())
                        .collect::<Vec<_>>()
                        .into()
                })
            })
            .clone()
    }
}

/// A record field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FieldDef {
    /// Explicit JSON key (R-SYN-30).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub json_key: Option<String>,
    /// Its name.
    pub name: String,
    /// Its type.
    pub ty: Type,
    /// The field's line.
    pub span: Span,
}

impl FieldDef {
    /// The JSON object key used on the wire (R-SYN-30).
    pub fn effective_json_key(&self) -> &str {
        self.json_key.as_deref().unwrap_or(&self.name)
    }
}

/// A v0.1 type (`language/11` §2).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Type {
    /// `Number`
    Number,
    /// `Text`
    Text,
    /// `Date`
    Date,
    /// `Boolean`
    Boolean,
    /// `Nothing`, the type of the literal `nothing`.
    Nothing,
    /// `T?`
    Optional(Box<Type>),
    /// `List<T>`
    List(Box<Type>),
    /// An insertion-ordered map.
    Map(Box<Type>, Box<Type>),
    /// A key and value from a map.
    Entry(Box<Type>, Box<Type>),
    /// A record type.
    Record(TypeId),
    /// A domain type, with its base (`Number`, `Text` or a record) so it can be widened without the program
    /// (R-TYP-30).
    Domain(DomainId, Box<Type>),
    /// A type that already has an error; it matches everything so the error isn't repeated (`compiler/20` R-CMP-10).
    /// Never present in a program returned by [`crate::analyze`].
    Error,
}

/// Fields of a Date, in their HIR field index order.
pub const DATE_FIELDS: [&str; 3] = ["year", "month", "day"];

impl Type {
    /// `self` as a learner writes it, naming records from `types` and domains from `domains`.
    pub fn display(&self, types: &[RecordType], domains: &[DomainType]) -> String {
        match self {
            Type::Number => "Number".to_owned(),
            Type::Text => "Text".to_owned(),
            Type::Date => "Date".to_owned(),
            Type::Boolean => "Boolean".to_owned(),
            Type::Nothing => "Nothing".to_owned(),
            Type::Optional(inner) => format!("{}?", inner.display(types, domains)),
            Type::List(element) => format!("List<{}>", element.display(types, domains)),
            Type::Map(key, value) => format!(
                "dict[{}, {}]",
                key.display(types, domains),
                value.display(types, domains)
            ),
            Type::Entry(_, _) => "a dict item".to_owned(),
            Type::Record(id) => types.get(id.0).map_or_else(|| "?".to_owned(), |r| r.name.clone()),
            Type::Domain(id, _) => domains.get(id.0).map_or_else(|| "?".to_owned(), |d| d.name.clone()),
            Type::Error => "?".to_owned(),
        }
    }

    /// `self` with every domain replaced by its base, through `List` and `?`: what reaches the IR until domains
    /// are IR types (D-158).
    pub fn erased(&self) -> Type {
        match self {
            Type::Domain(_, base) => base.erased(),
            Type::Optional(inner) => Type::Optional(Box::new(inner.erased())),
            Type::List(element) => Type::List(Box::new(element.erased())),
            Type::Map(key, value) => Type::Map(Box::new(key.erased()), Box::new(value.erased())),
            Type::Entry(key, value) => Type::Entry(Box::new(key.erased()), Box::new(value.erased())),
            other => other.clone(),
        }
    }

    /// `self` with a top-level domain replaced by its base: what operators see (R-TYP-30).
    pub fn widened(&self) -> &Type {
        match self {
            Type::Domain(_, base) => base,
            other => other,
        }
    }

    /// Whether a domain appears anywhere in `self`.
    pub fn has_domain(&self) -> bool {
        match self {
            Type::Domain(..) => true,
            Type::Optional(inner) | Type::List(inner) => inner.has_domain(),
            Type::Map(key, value) | Type::Entry(key, value) => key.has_domain() || value.has_domain(),
            _ => false,
        }
    }
}

impl Goal {
    /// The bindings that stand for the names the `call` block makes, one per name in source order: a conditional
    /// block's names by its first arm's lines, since every arm binds the same names (R-GOAL-28). An
    /// [`ExprKind::Binding`] names one of these.
    pub fn names(&self) -> impl Iterator<Item = (usize, &Binding)> {
        self.bindings
            .iter()
            .enumerate()
            .filter(|(_, b)| b.arm.is_none_or(|a| a.arm == 0))
    }

    /// The type of the name the binding at `index` makes, as the lines after it see it: the callee's output, or for a
    /// conditional block's line its block's type for the name (R-GOAL-28).
    pub fn name_type(&self, index: usize) -> Option<&Type> {
        let binding = self.bindings.get(index)?;
        let Some(arm) = binding.arm else {
            return Some(&binding.ty);
        };
        let gate = self.gates.get(arm.gate)?;
        gate.names.iter().find(|(n, _)| *n == binding.name).map(|(_, ty)| ty)
    }

    /// The goal a domain condition is walked as: no inputs, calls, checks or examples, `name` and `span` of the
    /// declaration, so a finding lands there (R-CHK-13).
    pub fn condition_holder(name: &str, output: Type, span: Span) -> Goal {
        Goal {
            name: name.to_owned(),
            params: Vec::new(),
            output,
            kind: GoalKind::Leaf,
            effects: Vec::new(),
            budget: Budget::SYSTEM,
            bindings: Vec::new(),
            gates: Vec::new(),
            plan: None,
            checks: Vec::new(),
            examples: Vec::new(),
            span,
            name_span: span,
        }
    }
}

/// `goal Name(…) -> T:` (`language/12` §2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Goal {
    /// Its name.
    pub name: String,
    /// Its parameters, in order.
    pub params: Vec<Param>,
    /// Its output type.
    pub output: Type,
    /// What is synthesized for it (`language/12` §2, D-4).
    pub kind: GoalKind,
    /// Sorted declared capabilities (R-GOAL-24).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<String>,
    /// The limits of its own invocation (R-GOAL-20).
    pub budget: Budget,
    /// The `call` bindings, in block order, a conditional block's arms in turn with `otherwise` last; a wired goal's
    /// last one is `result` (R-GOAL-12), or, in a final conditional block, one in each arm (R-GOAL-23).
    pub bindings: Vec<Binding>,
    /// The `when` and `choose` blocks of the `call` block, in source order (`language/12` §4.1).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub gates: Vec<Gate>,
    /// The plan text, normalized (D-21), if it has one.
    pub plan: Option<String>,
    /// The `check` items, each a `Boolean` expression (`language/13` R-CHK-01).
    pub checks: Vec<Expr>,
    /// The `examples`, in order (`language/12` R-GOAL-21).
    pub examples: Vec<Example>,
    /// The whole declaration.
    pub span: Span,
    /// Its name, in the declaration.
    #[serde(skip)]
    pub name_span: Span,
}

/// What is synthesized for a goal (`language/12` §2, `compiler/20` §3 phase 6). An artifact manifest spells it with
/// its own `Kind` (`runtime/32` §3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalKind {
    /// No `call` block: the whole body is synthesized.
    Leaf,
    /// A `call` block without `result`: only the tail is synthesized (D-5).
    Composite,
    /// A `call` block ending in `result`: nothing is synthesized (D-4).
    Wired,
}

/// The effective limits of one goal's own invocation: the system caps, lowered by its `budget` line (R-GOAL-20,
/// `runtime/30` R-RUN-16).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Budget {
    /// Fuel for this invocation (`cpu=` × `FUEL_PER_MS`).
    pub max_fuel: u64,
    /// Bytes allocated by this invocation (`memory=`).
    pub max_memory: u64,
    /// Goal invocations in this goal's subtree, itself included (`calls=`).
    pub max_goal_calls: u64,
    /// Call depth below this goal (`depth=`).
    pub max_call_depth: u64,
}

impl Budget {
    /// The system caps (`runtime/30` §7), for a goal without a `budget` line.
    pub const SYSTEM: Budget = Budget {
        max_fuel: limits::MAX_FUEL,
        max_memory: limits::MAX_MEMORY,
        max_goal_calls: limits::MAX_GOAL_CALLS,
        max_call_depth: limits::MAX_CALL_DEPTH,
    };
}

/// `name = Goal(args)` in a `call` block (`language/12` §3, R-GOAL-14).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Binding {
    /// The bound name, `result` for a wired goal's last binding.
    pub name: String,
    /// The goal called.
    pub callee: GoalId,
    /// For a `for` binding, the list it iterates and the name of its item (R-GOAL-29).
    #[serde(rename = "for", skip_serializing_if = "Option::is_none")]
    pub each: Option<ForEach>,
    /// One argument per callee parameter: a path from an input or an earlier binding, or a literal (R-GOAL-08); in a
    /// `for` binding, the item too ([`ExprKind::Item`]).
    pub args: Vec<Expr>,
    /// The callee's output type (R-GOAL-12), or `List` of it for a `for` binding (R-GOAL-30).
    pub ty: Type,
    /// When it can run: 1 + the latest wave among the bindings it uses; inputs are wave 0 (R-GOAL-14). A conditional
    /// block's lines have the block's wave.
    pub wave: usize,
    /// Where it is in a conditional block, if it is in one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arm: Option<ArmLine>,
    /// The whole line.
    pub span: Span,
}

impl Binding {
    /// What it reads, in source order: a `for` binding's list, then its arguments.
    pub fn exprs(&self) -> impl Iterator<Item = &Expr> {
        self.each.iter().map(|each| &each.list).chain(&self.args)
    }
}

/// `for item in list:` of a `for` binding (`language/12` §4.2, D-181): the child is called once per item of `list`,
/// in list order, with the item as [`ExprKind::Item`] in its arguments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ForEach {
    /// The item's name.
    pub item: String,
    /// The list, a path of type `List<T>` from an input or an earlier binding (R-GOAL-08).
    pub list: Expr,
}

/// Where a binding is in a conditional block (`language/12` §4.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ArmLine {
    /// The block, an index into [`Goal::gates`].
    pub gate: usize,
    /// The arm, from 0 in source order, `otherwise` last.
    pub arm: usize,
    /// Its sub-wave in the arm, from 1: 1 + the latest sub-wave among the arm's bindings it uses (R-GOAL-14).
    pub step: usize,
}

/// A `when` or `choose` block of a `call` block (`language/12` R-GOAL-27–28, D-180). Its lines are in
/// [`Goal::bindings`], contiguous, each with its [`ArmLine`]; it stands where its first line is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Gate {
    /// How it was written.
    pub form: GateForm,
    /// One condition per `when` arm, in source order, each a `Boolean` check expression (`language/13` R-CHK-16).
    pub conds: Vec<Expr>,
    /// Whether it has an `otherwise` arm, its last.
    pub otherwise: bool,
    /// The names its arms bind, in its first arm's order, each with the join of its arms' types, optional without an
    /// `otherwise` arm (R-GOAL-28): what the name means after the block.
    pub names: Vec<(String, Type)>,
    /// 1 + the latest wave among everything it references, its conditions and every arm's arguments (R-GOAL-14).
    pub wave: usize,
    /// The whole block.
    pub span: Span,
}

impl Gate {
    /// How many arms it has, `otherwise` included.
    pub fn arms(&self) -> usize {
        self.conds.len() + usize::from(self.otherwise)
    }
}

/// Which conditional block a [`Gate`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GateForm {
    /// `when c:` with an optional `otherwise:`.
    When,
    /// `choose:` with `when` arms.
    Choose,
}

impl GateForm {
    /// The word that opens it, as the trace spells it (`runtime/30` §8 `gate`).
    pub fn as_str(self) -> &'static str {
        match self {
            GateForm::When => "when",
            GateForm::Choose => "choose",
        }
    }
}

/// A goal parameter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Param {
    /// Its name.
    pub name: String,
    /// Its type.
    pub ty: Type,
    /// `name: type`.
    pub span: Span,
}

/// `- Goal(args) == expected`, calling the goal it belongs to (R-GOAL-21).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Example {
    /// The inputs, one per parameter, each assignable to it.
    pub args: Vec<Expr>,
    /// The expected output, assignable to the goal's output.
    pub expected: Expr,
    /// Typed effect stubs, in source order (R-GOAL-31).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub given: Vec<GivenStub>,
    /// The whole line after `-`.
    pub span: Span,
}

/// A typed effect result supplied by one example (R-GOAL-31).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GivenStub {
    /// Operation name.
    pub op: String,
    /// Literal arguments typed against the catalog.
    pub args: Vec<Expr>,
    /// Literal result typed against the catalog.
    pub result: Expr,
    /// The stub line.
    pub span: Span,
}

/// A typed expression of a check, an example or a call argument (`language/13` §3, `language/12` R-GOAL-08).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Expr {
    /// What the expression is.
    #[serde(flatten)]
    pub kind: ExprKind,
    /// Its type. Operands of `==`, `!=` and `is empty` keep their declared type, not a narrowed one (`language/11` §9).
    pub ty: Type,
    /// The source it came from.
    pub span: Span,
}

impl Expr {
    /// Its direct subexpressions, in source order.
    pub fn children(&self) -> Vec<&Expr> {
        match &self.kind {
            ExprKind::Number { .. }
            | ExprKind::Text { .. }
            | ExprKind::Date { .. }
            | ExprKind::Bool { .. }
            | ExprKind::Nothing
            | ExprKind::Input { .. }
            | ExprKind::Binding { .. }
            | ExprKind::Result
            | ExprKind::Value
            | ExprKind::Item
            | ExprKind::Var { .. } => Vec::new(),
            ExprKind::Builtin { args: items, .. }
            | ExprKind::Record { fields: items, .. }
            | ExprKind::List { items } => items.iter().collect(),
            ExprKind::Field { base, .. } | ExprKind::Project { base, .. } => vec![base],
            ExprKind::Decode { text, .. } => vec![text],
            ExprKind::Unary { operand, .. } | ExprKind::IsEmpty { operand, .. } | ExprKind::IsWhole { operand, .. } => {
                vec![operand]
            }
            ExprKind::Binary { lhs, rhs, .. } => vec![lhs, rhs],
            ExprKind::If { condition, then } => vec![condition, then],
            ExprKind::Quantified { collection, body, .. } => vec![collection, body],
        }
    }
}

/// The forms of [`Expr`]. Surface forms with a built-in meaning are already calls: `x.length` is `length(x)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExprKind {
    /// A number, as its exact decimal text.
    Number {
        /// The text.
        text: String,
    },
    /// Text.
    Text {
        /// The text.
        value: String,
    },
    /// A source Text literal interpreted as a Date (R-TYP-37).
    Date {
        /// The original decoded Text used in source fingerprints.
        value: String,
        /// The calendar value checked at the source position.
        #[serde(skip_serializing)]
        date: velme_builtins::Date,
    },
    /// `true` or `false`.
    Bool {
        /// The value.
        value: bool,
    },
    /// `nothing`.
    Nothing,
    /// A goal input, by parameter index.
    Input {
        /// The index into [`Goal::params`].
        index: usize,
    },
    /// A `call` binding.
    Binding {
        /// The index into [`Goal::bindings`]: the binding that stands for the name ([`Goal::names`]), or in a
        /// conditional block's arm, the earlier line of that arm that makes it, whose `ty` the name then has.
        index: usize,
    },
    /// The item of a `for` binding, in its arguments only (`language/12` R-GOAL-29).
    Item,
    /// The goal's output.
    Result,
    /// `value`, the tested value in a domain condition (`language/13` R-CHK-13).
    Value,
    /// A quantifier variable, by nesting depth: `0` is the outermost quantifier around it.
    Var {
        /// The depth.
        depth: usize,
    },
    /// A built-in call (`language/14`).
    Builtin {
        /// The built-in's catalog name.
        name: &'static str,
        /// The arguments.
        args: Vec<Expr>,
    },
    /// `decode_json(text, T)`: the JSON in `text` read as `T`, or nothing (`language/14` R-BLT-13). The type is a
    /// record, `Number`, `Text` or `Boolean` in a check (R-BLT-15); this node's own type is `T?`.
    Decode {
        /// The `Text` holding the JSON.
        text: Box<Expr>,
        /// What it is read as.
        target: Type,
    },
    /// `Type(field: value, …)`, fields in declaration order.
    Record {
        /// The record type.
        record: TypeId,
        /// One value per field, in declaration order.
        fields: Vec<Expr>,
    },
    /// `[a, b]`.
    List {
        /// The items.
        items: Vec<Expr>,
    },
    /// `record.field`.
    Field {
        /// The record.
        base: Box<Expr>,
        /// The field's index in its record type.
        field: usize,
    },
    /// `records.field` on a list of records: the field of each (R-TYP-14).
    Project {
        /// The list.
        base: Box<Expr>,
        /// The field's index in the element's record type.
        field: usize,
    },
    /// `-x` or `not x`.
    Unary {
        /// The operator.
        op: UnaryOp,
        /// Its operand.
        operand: Box<Expr>,
    },
    /// `a op b`.
    Binary {
        /// The operator.
        op: BinaryOp,
        /// The left operand.
        lhs: Box<Expr>,
        /// The right operand.
        rhs: Box<Expr>,
    },
    /// `x is empty` or `x is not empty` (R-TYP-25).
    IsEmpty {
        /// What is tested.
        operand: Box<Expr>,
        /// `is not empty`.
        negated: bool,
    },
    /// `x is whole` or `x is not whole` on a Number (R-CHK-13).
    IsWhole {
        /// What is tested.
        operand: Box<Expr>,
        /// `is not whole`.
        negated: bool,
    },
    /// `if a then b`.
    If {
        /// The condition.
        condition: Box<Expr>,
        /// What must hold when it's true.
        then: Box<Expr>,
    },
    /// `every x in xs has p` or `some x in xs has p`.
    Quantified {
        /// `every` or `some`.
        quantifier: Quantifier,
        /// The variable's name, for reports.
        var: String,
        /// The list.
        collection: Box<Expr>,
        /// The condition, where the variable is [`ExprKind::Var`] at this quantifier's depth.
        body: Box<Expr>,
    },
}

/// The same type, where a type with an error matches anything (R-CMP-10).
fn same(a: &Type, b: &Type) -> bool {
    match (a, b) {
        (Type::Error, _) | (_, Type::Error) => true,
        (Type::Optional(a), Type::Optional(b)) | (Type::List(a), Type::List(b)) => same(a, b),
        _ => a == b,
    }
}

/// R-TYP-20, R-TYP-30: `from` is assignable to `to` iff it [widens] to `to`, or `to` is `U?` and `from` is
/// `Nothing` or widens to `U`. A base never becomes a domain here; source literals reach domains through the
/// expected-type pass (R-TYP-31).
pub fn assignable(from: &Type, to: &Type) -> bool {
    widens(from, to) || matches!(to, Type::Optional(inner) if *from == Type::Nothing || widens(from, inner))
}

/// `from` is `to`, or `to` with some of `from`'s domains widened to their bases, also under matching `List` and `?`
/// (R-TYP-30); lists stay otherwise invariant (R-TYP-13). A different domain never widens to `D`.
pub fn widens(from: &Type, to: &Type) -> bool {
    match (from, to) {
        (Type::Error, _) | (_, Type::Error) => true,
        (Type::Domain(a, _), Type::Domain(b, _)) => a == b,
        (Type::Domain(_, base), _) => widens(base, to),
        (Type::Optional(a), Type::Optional(b)) | (Type::List(a), Type::List(b)) => widens(a, b),
        (Type::Map(ak, av), Type::Map(bk, bv)) | (Type::Entry(ak, av), Type::Entry(bk, bv)) => {
            ak.erased() == bk.erased() && widens(av, bv)
        }
        _ => from == to,
    }
}

/// D-163's `compat`: [`assignable`], and also a value with no domain at the top filling a domain position of its
/// base, recursively under `List` and `?`. Optional values enter `?` only at the top, so `List<Number>` still doesn't
/// fit `List<Number?>` (R-TYP-13). Source uses it for literals, record fields and list items (R-TYP-31).
pub fn compat(from: &Type, to: &Type) -> bool {
    compat_at(from, to, true)
}

fn compat_at(from: &Type, to: &Type, top: bool) -> bool {
    match (from, to) {
        (Type::Error, _) | (_, Type::Error) => true,
        (Type::Domain(a, _), Type::Domain(b, _)) => a == b,
        (_, Type::Domain(_, base)) => compat_at(from, base, top),
        (Type::List(a), Type::List(b)) | (Type::Optional(a), Type::Optional(b)) => compat_at(a, b, false),
        (Type::Map(ak, av), Type::Map(bk, bv)) | (Type::Entry(ak, av), Type::Entry(bk, bv)) => {
            ak.erased() == bk.erased() && compat_at(av, bv, false)
        }
        // Before a source domain is widened, so a different domain never fits `D?` (R-TYP-30).
        (_, Type::Optional(inner)) if top => *from == Type::Nothing || compat_at(from, inner, true),
        (Type::Domain(_, base), _) => compat_at(base, to, top),
        _ => from == to,
    }
}

/// R-TYP-30, D-163: `found` is a direct expression of a different domain where `expected` is needed — it doesn't fit
/// `expected` ([`compat`]) though it would with every domain erased. Sema reports it as `VL0204`, the IR validator as
/// `VL0402` (R-IR-25); both call this so they can't drift.
pub fn domain_mismatch(found: &Type, expected: &Type) -> bool {
    !compat(found, expected) && compat(&found.erased(), &expected.erased())
}

/// R-TYP-26, R-TYP-30: the least type both `a` and `b` are assignable to, if there is one. Distinct domains, or a
/// domain and its base, join at the base.
pub fn join(a: &Type, b: &Type) -> Option<Type> {
    if assignable(a, b) {
        Some(b.clone())
    } else if assignable(b, a) {
        Some(a.clone())
    } else if *a == Type::Nothing {
        Some(Type::Optional(Box::new(b.clone())))
    } else if *b == Type::Nothing {
        Some(Type::Optional(Box::new(a.clone())))
    } else if a.has_domain() || b.has_domain() {
        join(&a.erased(), &b.erased())
    } else {
        None
    }
}

/// R-TYP-30: unifying distinct domains, or a domain and its base, yields the base, recursively through containers:
/// `b` if `a` widens to it, `a` if `b` does, else both erased when they erase alike. `None` when no domain is involved.
fn domain_join(a: &Type, b: &Type) -> Option<Type> {
    if !(a.has_domain() || b.has_domain()) || a.erased() != b.erased() {
        None
    } else if widens(a, b) {
        Some(b.clone())
    } else if widens(b, a) {
        Some(a.clone())
    } else {
        Some(a.erased())
    }
}

/// The output type of a call to a built-in with `signature` on arguments of types `args`, or `None` if they don't fit
/// it (`language/14`): shared by checks and the IR validator so both read the catalog alike (R-BLT-01).
pub fn signature_output(signature: &Signature, args: &[Type], types: &[RecordType]) -> Option<Type> {
    let mut vars = Vars::default();
    // A prelude record parameter takes that record and no other (`header`'s `HttpResponse`).
    let named = |shape: &Shape, arg: &Type| match (shape, arg) {
        (Shape::Record(name), Type::Record(id)) => types.get(id.0).is_some_and(|r| r.name == *name),
        _ => true,
    };
    (signature.params.len() == args.len()
        && signature
            .params
            .iter()
            .zip(args)
            .all(|(s, a)| vars.unify(s, a) && named(s, a)))
    .then(|| vars.instantiate(&signature.output).unwrap_or(Type::Error))
}

/// The next parameter's type shared by signatures that accept the arguments before it (R-TYP-37).
pub fn signature_parameter<'a>(signatures: impl Iterator<Item = &'a Signature>, earlier: &[Type]) -> Option<Type> {
    let mut viable = signatures.filter_map(|signature| {
        let shape = signature.params.get(earlier.len())?;
        let mut vars = Vars::default();
        signature
            .params
            .iter()
            .zip(earlier)
            .all(|(shape, ty)| vars.unify(shape, ty))
            .then(|| vars.instantiate(shape))
    });
    let first = viable.next()??;
    viable.all(|ty| ty.as_ref() == Some(&first)).then_some(first)
}

/// What `T` and `U` stand for in one call of a built-in.
#[derive(Default)]
pub(crate) struct Vars {
    t: Option<Type>,
    u: Option<Type>,
    v: Option<Type>,
}

impl Vars {
    fn slot(&mut self, shape: &Shape) -> Option<&mut Option<Type>> {
        match shape {
            Shape::T => Some(&mut self.t),
            Shape::U => Some(&mut self.u),
            Shape::V => Some(&mut self.v),
            _ => None,
        }
    }

    /// `shape` as a type, if everything in it is known.
    pub(crate) fn instantiate(&self, shape: &Shape) -> Option<Type> {
        Some(match shape {
            Shape::Number => Type::Number,
            Shape::Date => Type::Date,
            Shape::Text => Type::Text,
            Shape::Boolean => Type::Boolean,
            Shape::T => self.t.clone()?,
            Shape::U => self.u.clone()?,
            Shape::V => self.v.clone()?,
            Shape::List(element) => Type::List(Box::new(self.instantiate(element)?)),
            Shape::Optional(inner) => match self.instantiate(inner)? {
                ty @ Type::Optional(_) => ty,
                ty => Type::Optional(Box::new(ty)),
            },
            Shape::Map(key, value) => Type::Map(Box::new(self.instantiate(key)?), Box::new(self.instantiate(value)?)),
            Shape::Entry(key, value) => {
                Type::Entry(Box::new(self.instantiate(key)?), Box::new(self.instantiate(value)?))
            }
            Shape::Lambda(..) | Shape::MapLambda(..) | Shape::Record(_) => return None,
        })
    }

    /// Whether an argument of type `ty` fits `shape`, fixing `T` and `U` the first time they're seen.
    pub(crate) fn unify(&mut self, shape: &Shape, ty: &Type) -> bool {
        match (shape, ty) {
            (_, Type::Error) => true,
            (Shape::T | Shape::U | Shape::V, _) => match self.slot(shape) {
                Some(Some(bound)) if assignable(ty, bound) => true,
                Some(Some(bound)) => domain_join(ty, bound).map(|joined| *bound = joined).is_some(),
                Some(slot) => {
                    *slot = Some(ty.clone());
                    true
                }
                None => false,
            },
            (Shape::Optional(_), Type::Nothing) => true,
            _ => self.exact(shape, ty),
        }
    }

    /// Whether `ty` is exactly `shape`: inside a list, types are invariant (R-TYP-13).
    fn exact(&mut self, shape: &Shape, ty: &Type) -> bool {
        match (shape, ty) {
            // A fixed-shape parameter takes a domain as its base; `T` and `U` keep the domain (R-TYP-30).
            (Shape::Number | Shape::Text | Shape::Boolean | Shape::List(_), Type::Domain(_, base)) => {
                self.exact(shape, base)
            }
            (_, Type::Error)
            | (Shape::Number, Type::Number)
            | (Shape::Date, Type::Date)
            | (Shape::Text, Type::Text)
            | (Shape::Boolean, Type::Boolean)
            // Which record it is isn't known here; the caller holding the program checks the name.
            | (Shape::Record(_), Type::Record(_)) => true,
            (Shape::T | Shape::U | Shape::V, _) => match self.slot(shape) {
                Some(Some(bound)) if same(ty, bound) => true,
                Some(Some(bound)) => domain_join(ty, bound).map(|joined| *bound = joined).is_some(),
                Some(slot) => {
                    *slot = Some(ty.clone());
                    true
                }
                None => false,
            },
            (Shape::List(s), Type::List(t)) | (Shape::Optional(s), Type::Optional(t)) => self.exact(s, t),
            (Shape::Map(sk, sv), Type::Map(tk, tv)) | (Shape::Entry(sk, sv), Type::Entry(tk, tv)) => {
                self.exact(sk, tk) && self.exact(sv, tv)
            },
            _ => false,
        }
    }

    /// `shape` for a learner: its type if known, else what kind of value it is.
    pub(crate) fn describe(&self, shape: &Shape, types: &[RecordType], domains: &[DomainType]) -> String {
        if let Some(ty) = self.instantiate(shape) {
            return ty.display(types, domains);
        }
        match shape {
            Shape::List(_) => "a list".to_owned(),
            Shape::Record(name) => (*name).to_owned(),
            Shape::Optional(_) => "a value that may be `nothing`".to_owned(),
            _ => "a value".to_owned(),
        }
    }
}

/// Capabilities declared by the root or any of its transitive callees.
pub fn transitive_effects(program: &Program, root: GoalId) -> std::collections::BTreeSet<&str> {
    let mut pending = vec![root];
    let mut visited = std::collections::HashSet::new();
    let mut effects = std::collections::BTreeSet::new();
    while let Some(id) = pending.pop() {
        if !visited.insert(id.0) {
            continue;
        }
        if let Some(goal) = program.goals.get(id.0) {
            effects.extend(goal.effects.iter().map(String::as_str));
            pending.extend(goal.bindings.iter().map(|binding| binding.callee));
        }
    }
    effects
}
