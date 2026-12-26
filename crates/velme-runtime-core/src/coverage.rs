//! Which branch outcomes a run selects (R-RUN-40): the sites of a locked body and the hits on them, seen on the
//! interpreter without fuel. A mutation report observes one goal's body; the question finder every body of a run.

use std::collections::HashMap;
use std::ptr;
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde::Serialize;
use velme_builtins::Value;
use velme_diagnostics::Diagnostic;
use velme_interp::{BranchOutcome, Budget, Failure, Probe, Spent};
use velme_ir::mutate::walk_body;
use velme_ir::{BinaryOperator, Node, ValidIr, json_pointer};

use crate::leaf::{LeafCall, LeafInvoker, ObservedBody};

/// Branch outcomes selected on the original locked body's baseline suite (R-RUN-40).
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct BranchCoverage {
    /// Number of distinct outcomes selected.
    pub covered: usize,
    /// Number of possible outcomes, including unreachable ones.
    pub total: usize,
    /// Sites in the locked body's typed preorder.
    pub sites: Vec<BranchSite>,
}

/// A site in the report's original locked artifact (R-RUN-40).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BranchSite {
    /// JSON Pointer rooted at `/body`.
    pub path: String,
    /// The branch construct at this site.
    pub kind: BranchKind,
    /// Selected outcomes, in the site's outcome order.
    pub covered: Vec<&'static str>,
}

/// The constructs with reportable branch outcomes (R-RUN-40).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BranchKind {
    /// An expression conditional.
    If,
    /// A short-circuit conjunction.
    And,
    /// A short-circuit disjunction.
    Or,
    /// A narrowing with a default.
    UnwrapOr,
    /// A filter predicate.
    Filter,
    /// A find predicate.
    Find,
    /// A universal predicate.
    All,
    /// An existential predicate.
    Any,
}

impl BranchKind {
    /// The outcome names in branch coverage report order (R-RUN-40).
    pub fn outcome_names(self) -> [&'static str; 2] {
        self.outcomes().map(|(_, name)| name)
    }

    fn of(node: &Node) -> Option<Self> {
        match node {
            Node::Condition { .. } => Some(Self::If),
            Node::BinaryOp {
                op: BinaryOperator::And,
                ..
            } => Some(Self::And),
            Node::BinaryOp {
                op: BinaryOperator::Or, ..
            } => Some(Self::Or),
            Node::Narrow { default, .. } if !default.is_unreachable_default() => Some(Self::UnwrapOr),
            Node::Filter { .. } => Some(Self::Filter),
            Node::Find { .. } => Some(Self::Find),
            Node::All { .. } => Some(Self::All),
            Node::Any { .. } => Some(Self::Any),
            _ => None,
        }
    }

    fn outcomes(self) -> [(BranchOutcome, &'static str); 2] {
        use BranchOutcome::*;
        match self {
            Self::If => [(Then, "then"), (Else, "else")],
            Self::And | Self::Or => [(Rhs, "rhs"), (Skipped, "skipped")],
            Self::UnwrapOr => [(Present, "present"), (Default, "default")],
            Self::Filter | Self::Find | Self::All | Self::Any => [(True, "true"), (False, "false")],
        }
    }
}

/// Holds the exact IR instance every observed run evaluates, so node addresses stay stable.
#[derive(Debug)]
pub struct BranchObserver {
    ir: Box<ValidIr>,
    probe: Mutex<CoverageProbe>,
}

impl BranchObserver {
    /// Observes a copy of `ir`. `poll` can stop the walk over a large body.
    pub fn new(ir: &ValidIr, poll: impl Fn() -> Result<(), Diagnostic>) -> Result<Self, Diagnostic> {
        let ir = Box::new(ir.clone());
        let mut probe = CoverageProbe::default();
        walk_body(ir.body().node(), |node, path| -> Result<(), Diagnostic> {
            poll()?;
            if let Some(kind) = BranchKind::of(node) {
                probe.by_node.insert(ptr::from_ref(node).addr(), probe.sites.len());
                probe.sites.push(Site {
                    path: json_pointer(path),
                    kind,
                    hits: [false; 2],
                });
            }
            Ok(())
        })?;
        Ok(Self {
            ir,
            probe: Mutex::new(probe),
        })
    }

    fn probe(&self) -> MutexGuard<'_, CoverageProbe> {
        self.probe.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Every site, with the outcomes selected so far.
    pub fn report(&self) -> BranchCoverage {
        let sites: Vec<_> = self.probe().sites.iter().map(Site::report).collect();
        BranchCoverage {
            covered: sites.iter().map(|site| site.covered.len()).sum(),
            total: sites.len() * 2,
            sites,
        }
    }

    /// The outcomes selected since the last call, each as the place of its site and its place among the site's outcomes.
    pub(crate) fn take_hits(&self) -> Vec<(usize, usize)> {
        let mut probe = self.probe();
        let sites = probe.sites.iter_mut().enumerate();
        let hits = sites.flat_map(|(i, site)| {
            let taken = std::mem::take(&mut site.hits).into_iter().enumerate();
            taken.filter_map(move |(outcome, hit)| hit.then_some((i, outcome)))
        });
        hits.collect()
    }

    /// How many sites the body has.
    pub(crate) fn sites(&self) -> usize {
        self.probe().sites.len()
    }

    /// The path, kind and outcome name of a hit.
    pub(crate) fn outcome(&self, (site, outcome): (usize, usize)) -> Option<(String, BranchKind, &'static str)> {
        let probe = self.probe();
        let site = probe.sites.get(site)?;
        let name = site.kind.outcome_names().get(outcome).copied()?;
        Some((site.path.clone(), site.kind, name))
    }
}

impl LeafInvoker for BranchObserver {
    fn invoke(&self, call: LeafCall<'_>) -> (Result<Value, Diagnostic>, Spent) {
        let budget = Budget::new(call.limits).after(call.spent).watched(call.interrupt);
        let (value, spent) = velme_interp::run_measured_probed_with_effects(
            call.ir,
            call.inputs,
            call.bindings,
            budget,
            call.effects.as_deref(),
            &call.path,
            &mut *self.probe(),
        );
        (
            value.map_err(|error| error.diagnostic(&call.target.name, call.target.span)),
            spent,
        )
    }
}

impl ObservedBody for BranchObserver {
    fn ir(&self) -> &ValidIr {
        &self.ir
    }
}

#[derive(Debug)]
struct Site {
    path: String,
    kind: BranchKind,
    hits: [bool; 2],
}

impl Site {
    fn report(&self) -> BranchSite {
        BranchSite {
            path: self.path.clone(),
            kind: self.kind,
            covered: self
                .kind
                .outcomes()
                .into_iter()
                .zip(self.hits)
                .filter_map(|((_, name), hit)| hit.then_some(name))
                .collect(),
        }
    }
}

#[derive(Debug, Default)]
struct CoverageProbe {
    by_node: HashMap<usize, usize>,
    sites: Vec<Site>,
}

impl Probe for CoverageProbe {
    fn value(&mut self, _: &Node, _: &Value) {}

    fn element(&mut self, _: &Node, _: usize, _: &Value) {}

    fn failed(&mut self, _: &Node, _: &Failure) {}

    fn branch(&mut self, node: &Node, outcome: BranchOutcome) {
        if let Some(site) = self
            .by_node
            .get(&ptr::from_ref(node).addr())
            .and_then(|&index| self.sites.get_mut(index))
        {
            for ((possible, _), hit) in site.kind.outcomes().into_iter().zip(&mut site.hits) {
                *hit |= possible == outcome;
            }
        }
    }
}

#[cfg(test)]
mod tests;
