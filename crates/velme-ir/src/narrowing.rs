//! Proofs used only while inferring notation types (R-SYNTH-89, D-388). IR checking never assumes a proof.

use std::collections::{BTreeSet, HashMap};
use std::ops::Range;
use std::rc::Rc;

use velme_sema::hir::DomainId;

use super::{
    BinaryOperator as Op, HirType as Ty, Inference, Node, Type, UnaryOperator, Validator, body_type, compat, known,
    pointer,
};

/// One notation rewrite, in operand-before-use order (R-SYNTH-58).
#[derive(Debug, Clone)]
pub enum Rewrite {
    /// Join two lists at this JSON pointer.
    Join(String),
    /// Read a present value at this pointer, with its body type (R-IR-25).
    Unwrap(String, Type),
    /// Read the present items of this list, with their body type.
    Items(String, Type),
}

type Facts = Rc<BTreeSet<String>>;

#[derive(Clone, Default)]
struct Test {
    yes: Facts,
    no: Facts,
}

// A name or a slice can hide a join that widened its arms to the base. A use
// requiring one domain can accept either no named domain or just that one.
#[derive(Clone, Copy, Default)]
enum Domains {
    #[default]
    None,
    One(DomainId),
    Mixed,
}

impl Domains {
    fn of(ty: &Ty) -> Self {
        match ty {
            Ty::List(t) | Ty::Optional(t) => Self::of(t),
            Ty::Domain(id, _) => Self::One(*id),
            _ => Self::None,
        }
    }

    fn join(self, other: Self) -> Self {
        match (self, other) {
            (Self::None, d) | (d, Self::None) => d,
            (Self::One(a), Self::One(b)) if a == b => self,
            _ => Self::Mixed,
        }
    }
}

// A join may need an unwrap before a later use of its name tells us the
// required domain. Share the history across aliases and cancel each join at
// most once, even when both arms name the same earlier join.
#[derive(Clone, Copy, Default)]
struct Sources {
    domains: Domains,
    pending: Option<usize>,
}

#[derive(Default)]
pub(super) struct Joins {
    history: Vec<([Option<usize>; 2], Range<usize>)>,
    cancelled: BTreeSet<usize>,
}

impl Joins {
    fn merge(&mut self, a: Sources, b: Sources, range: Range<usize>) -> Sources {
        let pending = if range.is_empty() && (a.pending.is_none() || b.pending.is_none() || a.pending == b.pending) {
            a.pending.or(b.pending)
        } else {
            self.history.push(([a.pending, b.pending], range));
            Some(self.history.len() - 1)
        };
        Sources {
            domains: a.domains.join(b.domains),
            pending,
        }
    }

    fn cancel(&mut self, pending: Option<usize>) {
        let mut open = Vec::from_iter(pending);
        while let Some(index) = open.pop() {
            if let Some(entry) = self.history.get_mut(index) {
                let (parents, range) = std::mem::take(entry);
                open.extend(parents.into_iter().flatten());
                self.cancelled.extend(range);
            }
        }
    }
}

#[derive(Clone, Default)]
struct Value {
    sources: Sources,
    path: Option<String>,
    test: Test,
    present: bool,
    items: bool,
}

#[derive(Default)]
pub(super) struct Flow {
    values: HashMap<usize, Value>,
    places: HashMap<usize, String>,
    before: HashMap<usize, Facts>,
    active: Vec<Facts>,
    params: HashMap<usize, Value>,
    guards: HashMap<usize, Vec<Test>>,
}

fn id(n: &Node) -> usize {
    std::ptr::from_ref(n) as usize
}

// A binding's spelling can occur again in another lambda. Its declaration identifies the value.
fn binding(name: &str) -> usize {
    name.as_ptr() as usize
}

fn number(node: &Node) -> Option<u64> {
    match node {
        Node::Literal {
            ty: Type::Number {},
            value,
        } => value.json().as_u64(),
        _ => None,
    }
}

impl Flow {
    fn sources(&self, node: &Node) -> Sources {
        self.values.get(&id(node)).map(|v| v.sources).unwrap_or_default()
    }

    fn value(&self, n: &Node) -> Value {
        self.values.get(&id(n)).cloned().unwrap_or_default()
    }

    fn holds(&self, path: &str) -> bool {
        self.active.iter().any(|facts| facts.contains(path))
    }

    pub(super) fn enter(&mut self, node: &Node) -> bool {
        if let Some(facts) = self.before.remove(&id(node)) {
            self.active.push(facts);
            true
        } else {
            false
        }
    }

    pub(super) fn leave(&mut self) {
        self.active.pop();
    }

    pub(super) fn branch(&mut self, cond: &Node, taken: bool, body: &Node) {
        let test = self.value(cond).test;
        let facts = if taken { test.yes } else { test.no };
        if !facts.is_empty() {
            self.before.insert(id(body), facts);
        }
    }

    // The lowerer's numbered guard is an if-chain returning 0, 1, ... in order. Only after
    // excluding 0..i does guard != i prove that the i-th test too was false.
    #[inline(never)]
    pub(super) fn guard(&mut self, name: &str, mut value: &Node) {
        if !name.starts_with("__v") {
            return;
        }
        let mut tests = Vec::new();
        while let Node::Condition { cond, then, otherwise } = value {
            if number(then) != Some(tests.len() as u64) {
                return;
            }
            tests.push(self.value(cond).test);
            value = otherwise;
        }
        if !tests.is_empty() && number(value) == Some(tests.len() as u64) {
            self.guards.insert(binding(name), tests);
        }
    }

    fn test(&self, op: Op, left: &Node, right: &Node) -> Test {
        let a = self.value(left);
        let b = self.value(right);
        match op {
            Op::And | Op::Or => {
                let combine = |x: Facts, y: Facts, either| Rc::new(if either { &*x | &*y } else { &*x & &*y });
                Test {
                    yes: combine(a.test.yes, b.test.yes, op == Op::And),
                    no: combine(a.test.no, b.test.no, op == Op::Or),
                }
            }
            Op::Eq | Op::Ne
                if matches!(
                    right,
                    Node::Literal {
                        ty: Type::Nothing {},
                        ..
                    }
                ) =>
            {
                let paths = Rc::new(a.path.into_iter().collect());
                if op == Op::Eq {
                    Test {
                        no: paths,
                        ..Test::default()
                    }
                } else {
                    Test {
                        yes: paths,
                        ..Test::default()
                    }
                }
            }
            Op::Eq
                if let Some(path) = a.path
                    && let Ok(key) = path.parse::<usize>()
                    && let Some(i) = number(right).and_then(|n| usize::try_from(n).ok())
                    && let Some(test) = self.guards.get(&key).and_then(|tests| tests.get(i))
                    && (i == 0 || self.holds(&format!("{key}:{i}"))) =>
            {
                let mut test = test.clone();
                Rc::make_mut(&mut test.no).insert(format!("{key}:{}", i + 1));
                test
            }
            _ => Test::default(),
        }
    }

    #[inline(never)]
    fn param_path(&self, name: &str) -> String {
        let key = binding(name);
        self.params
            .get(&key)
            .and_then(|v| v.path.clone())
            .unwrap_or_else(|| key.to_string())
    }

    pub(super) fn collection(&mut self, node: &Node, list: &Node) {
        let (param, body, other) = match node {
            Node::Map { func, .. }
            | Node::Filter { func, .. }
            | Node::All { func, .. }
            | Node::Any { func, .. }
            | Node::Find { func, .. }
            | Node::Sort { key: func, .. }
            | Node::GroupBy { func, .. } => (&func.param, &*func.body, None),
            Node::Reduce { func, .. } => (&func.param, &*func.body, None),
            Node::ToMap { func, .. } => (&func.param, &*func.key, Some(&*func.value)),
            _ => return,
        };
        let mut value = Value {
            present: self.value(list).items,
            sources: self.sources(list),
            ..Value::default()
        };
        if let Node::Filter { func, .. } = list {
            value.path = Some(self.param_path(&func.param));
            self.branch(&func.body, true, body);
            if let Some(other) = other {
                self.branch(&func.body, true, other);
            }
        }
        self.params.insert(binding(param), value);
    }
}

impl Inference {
    fn present(&self, node: &Node) -> bool {
        match self.types.get(&id(node)) {
            Some(Ty::Optional(_)) => self.flow.value(node).present,
            Some(Ty::Nothing | Ty::Error) | None => false,
            _ => true,
        }
    }

    fn items(&self, node: &Node) -> bool {
        matches!(self.types.get(&id(node)), Some(Ty::List(t)) if !matches!(**t, Ty::Optional(_) | Ty::Nothing | Ty::Error))
            || self.flow.value(node).items
    }

    pub(super) fn remember(&mut self, node: &Node, ty: &Ty, local: Option<(usize, Option<&Node>)>, path: &[String]) {
        let flow = &self.flow;
        let mut v = Value::default();
        match node {
            Node::Input { name } => v.path = Some(format!("@{name}")),
            Node::Local { .. } => {
                if let Some((key, bound)) = local {
                    v = bound.map_or_else(|| flow.params.get(&key).cloned().unwrap_or_default(), |n| flow.value(n));
                    v.path.get_or_insert_with(|| key.to_string());
                }
            }
            Node::FieldGet { of, field } => v.path = flow.value(of).path.map(|p| format!("{p}.{field}")),
            // A list join lowers to a map selecting an item from one of its two lists.
            Node::BinaryOp {
                op: Op::Add,
                left,
                right,
            } if matches!(ty, Ty::List(_)) => {
                v.sources = self.joins.merge(flow.sources(left), flow.sources(right), 0..0);
                v.items = self.items(left) && self.items(right);
            }
            Node::BinaryOp { op, left, right } => v.test = flow.test(*op, left, right),
            Node::UnaryOp {
                op: UnaryOperator::Not,
                arg,
            } => {
                let Test { yes, no } = flow.value(arg).test;
                v.test = Test { yes: no, no: yes };
            }
            Node::Let { body, .. } | Node::LetFn { body, .. } => v = flow.value(body),
            Node::Condition { then, otherwise, .. } => {
                v.sources = self.joins.merge(flow.sources(then), flow.sources(otherwise), 0..0);
                v.present = self.present(then) && self.present(otherwise);
                v.items = self.items(then) && self.items(otherwise);
            }
            Node::List { items, .. } => {
                v.items = items.iter().all(|item| self.present(item));
                for item in items {
                    v.sources = self.joins.merge(v.sources, flow.sources(item), 0..0);
                }
            }
            Node::Map { func, .. } => {
                v.items = self.present(&func.body);
                v.sources = flow.sources(&func.body);
            }
            Node::Filter { list, func } => {
                let path = flow.param_path(&func.param);
                v.sources = flow.sources(list);
                v.items = self.items(list) || flow.value(&func.body).test.yes.contains(&path);
            }
            Node::Sort { list, .. } => {
                v.items = self.items(list);
                v.sources = flow.sources(list);
            }
            Node::Builtin { name, args } if name == "slice" => {
                v.sources = args.first().map(|list| flow.sources(list)).unwrap_or_default();
                v.items = args.first().is_some_and(|list| self.items(list))
            }
            Node::Builtin { name, args } if name == "at" => {
                v.sources = args.first().map(|list| flow.sources(list)).unwrap_or_default();
                v.present = args.first().is_some_and(|list| self.items(list))
            }
            _ => {}
        }
        v.sources.domains = v.sources.domains.join(Domains::of(ty));
        v.present |= v.path.as_deref().is_some_and(|p| flow.holds(p));
        if (v.present && matches!(ty, Ty::Optional(_))) || (v.items && matches!(ty, Ty::List(_))) {
            self.flow.places.insert(id(node), pointer(path));
        }
        self.flow.values.insert(id(node), v);
    }

    pub(super) fn candidate(&self, node: &Node, ty: &Ty) -> Option<Ty> {
        if !known(ty) {
            return None;
        }
        match ty {
            Ty::Optional(inner) if self.present(node) => Some(*inner.clone()),
            Ty::List(item)
                if let Ty::Optional(inner) = &**item
                    && self.items(node) =>
            {
                Some(Ty::List(inner.clone()))
            }
            _ => None,
        }
    }

    // Both arms feed the same join, so one link from the left reaches
    // all rewrites of the pair, including the join itself for list addition.
    pub(super) fn remember_join(&mut self, left: &Node, start: usize) {
        if let Some(value) = self.flow.values.get_mut(&id(left)) {
            value.sources = self
                .joins
                .merge(value.sources, Sources::default(), start..self.rewrites.len());
        }
    }

    pub(super) fn finish_joins(&mut self) {
        if !self.joins.cancelled.is_empty() {
            let mut indices = 0..self.rewrites.len();
            self.rewrites
                .retain(|_| !indices.next().is_some_and(|i| self.joins.cancelled.contains(&i)));
        }
    }

    pub(super) fn operands(&self, left: &Node, l: &Ty, right: &Node, r: &Ty) -> Option<(Ty, Ty)> {
        if !known(l) || !known(r) {
            return None;
        }
        match (self.candidate(left, l), self.candidate(right, r)) {
            (None, None) => None,
            (a, b) => Some((a.unwrap_or_else(|| l.clone()), b.unwrap_or_else(|| r.clone()))),
        }
    }

    // A join can erase two different domains. Check each arm where the unwrap will actually go.
    #[inline(never)]
    fn fits_reads(&self, node: &Node, fits: &dyn Fn(&Ty) -> bool) -> bool {
        let Some(ty) = self.types.get(&id(node)) else {
            return false;
        };
        match node {
            Node::Let { body, .. } | Node::LetFn { body, .. } => self.fits_reads(body, fits),
            Node::Condition { then, otherwise, .. } => self.fits_reads(then, fits) && self.fits_reads(otherwise, fits),
            Node::BinaryOp {
                op: Op::Add,
                left,
                right,
            } if matches!(ty, Ty::List(_)) => self.fits_reads(left, fits) && self.fits_reads(right, fits),
            _ => fits(self.candidate(node, ty).as_ref().unwrap_or(ty)),
        }
    }

    pub(super) fn rewrite(&mut self, program: &super::Program, node: &Node) {
        let key = id(node);
        let Some(ty) = self.types.get(&key) else { return };
        let Some(next) = self.candidate(node, ty) else { return };
        let Some(path) = self.flow.places.remove(&key) else {
            return;
        };
        match (ty, node) {
            (_, Node::Let { body, .. } | Node::LetFn { body, .. }) => self.rewrite(program, body),
            (Ty::Optional(_), Node::Condition { then, otherwise, .. }) => {
                for arm in [then, otherwise] {
                    if matches!(self.types.get(&id(arm)), Some(Ty::Optional(_))) {
                        self.rewrite(program, arm);
                    }
                }
            }
            (Ty::List(_), Node::Map { func, .. }) => self.rewrite(program, &func.body),
            (Ty::List(_), _) => {
                if let Ty::List(item) = &next
                    && let Some(of) = body_type(program, item)
                {
                    self.rewrites.push(Rewrite::Items(path.clone(), of));
                }
            }
            _ => {
                if let Some(of) = body_type(program, &next) {
                    self.rewrites.push(Rewrite::Unwrap(path.clone(), of));
                }
            }
        }
        if let Some(requested) = self.requested_types.get_mut(&path) {
            *requested = next.clone();
        }
        self.types.insert(key, next);
    }
}

impl Validator<'_> {
    #[inline(never)]
    pub(super) fn remember(&mut self, node: &Node, ty: &Ty) {
        let local = match node {
            Node::Local { name } => self.local_binding(name).map(|b| (binding(b.name), b.value)),
            _ => None,
        };
        if let Some(i) = &mut self.inference {
            i.remember(node, ty, local, &self.path);
        }
    }

    #[inline(never)]
    pub(super) fn require(&mut self, node: &Node, ty: Ty, fits: &dyn Fn(&Ty) -> bool) -> Ty {
        if let Some(i) = &mut self.inference
            && !fits(&ty)
            && let Some(next) = i.candidate(node, &ty)
            && fits(&next)
            && i.fits_reads(node, fits)
        {
            i.rewrite(self.program, node);
            return next;
        }
        ty
    }

    pub(super) fn require_type(&mut self, node: &Node, ty: Ty, expected: Option<&Ty>) -> Ty {
        // Only a domain-typed use constrains the arms of an earlier join.
        // Local signatures already use their base types (R-SYNTH-69).
        if let (Some(i), Some(expected)) = (&mut self.inference, expected)
            && let required @ Domains::One(_) = Domains::of(expected)
        {
            let sources = i.flow.sources(node);
            if matches!(sources.domains.join(required), Domains::Mixed) {
                i.joins.cancel(sources.pending);
                return ty;
            }
        }
        self.require(node, ty, &|t| expected.is_none_or(|e| compat(t, e)))
    }

    #[inline(never)]
    pub(super) fn retry(&mut self, args: &[Node], found: &[Ty], result: &dyn Fn(&[Ty]) -> Option<Ty>) -> Option<Ty> {
        if let Some(ty) = result(found) {
            return Some(ty);
        }
        let i = self.inference.as_mut()?;
        if !found.iter().all(known) {
            return None;
        }
        let next: Vec<_> = args
            .iter()
            .zip(found)
            .map(|(n, t)| i.candidate(n, t).unwrap_or_else(|| t.clone()))
            .collect();
        let ty = result(&next)?;
        for (n, (a, b)) in args.iter().zip(found.iter().zip(&next)) {
            if a != b {
                i.rewrite(self.program, n);
            }
        }
        Some(ty)
    }
}
