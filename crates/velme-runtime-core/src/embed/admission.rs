//! Ordered selection and bounded locked Run verification (D-335).
use std::collections::{BTreeMap, BTreeSet};

use velme_builtins::execution::HostBudget;
use velme_diagnostics::{Code, Diagnostic};
use velme_ir::Fingerprint;
use velme_sema::SourceFile;
use velme_sema::hir::{Budget, FieldDef, Goal, GoalId, Program, Type};

use super::BindingDetail;
use super::limits::{Bounds, MAX_CONFIG, MAX_SOURCE, SLOT, reserve, resource, slots};
use super::{Admitted, Event, Failure, HostReason, Snapshot, malformed};
use crate::artifact::{Artifact, Manifest};
use crate::config::{PROJECT_FILE, ProjectConfig};
use crate::files::{MAX_PATH_BYTES, fold};
use crate::input::find_goal_while;
use crate::lock::{Lock, MAX_LOCK_BYTES};
use crate::memory::{ARTIFACT_HEADER_BYTES, PROJECT_HEADER_BYTES, SECTION_BYTES, path_fits, valid_source_path};
use crate::registry::{Registry, reachable_goals};
use crate::store::{self, ArtifactReader, LoadError, MAX_ARTIFACT_BYTES};
use crate::{locked, transitive_effects};

type Check<'a> = &'a dyn Fn() -> Result<(), Failure>;

fn utf8(bytes: &[u8]) -> Result<&str, Failure> {
    std::str::from_utf8(bytes).map_err(|_| malformed())
}

pub(super) struct SnapshotBudget {
    bytes: u64,
    retained: u64,
    pub(super) host: HostBudget,
}

pub(super) fn snapshot_budget(
    snapshot: Snapshot<'_>,
    bounds: Bounds,
    check: Check<'_>,
) -> Result<SnapshotBudget, Failure> {
    let Snapshot {
        path,
        source,
        config,
        lock,
        artifacts,
    } = snapshot;
    let config_len = config.map_or(0, <[u8]>::len);
    if !path_fits(path.as_bytes())
        || source.len() > MAX_SOURCE
        || config_len > MAX_CONFIG
        || lock.len() as u64 > MAX_LOCK_BYTES
    {
        return Err(resource());
    }
    let mut bytes = (PROJECT_HEADER_BYTES + path.len() + source.len() + config_len + lock.len()) as u64;
    for (_, data) in artifacts {
        check()?;
        if data.len() as u64 > MAX_ARTIFACT_BYTES {
            return Err(resource());
        }
        bytes += (ARTIFACT_HEADER_BYTES + data.len()) as u64;
        if bytes > bounds.snapshot {
            return Err(resource());
        }
    }
    if bytes > bounds.snapshot || bytes > bounds.message {
        return Err(resource());
    }
    let host = bounds.budget(0)?;
    let retained = source.len() as u64 * 32 + path.len() as u64;
    reserve(
        &host,
        bytes + retained + 4096 + config_len as u64 * 8 + lock.len() as u64 * 4 + artifacts.len() as u64 * SLOT,
    )?;
    Ok(SnapshotBudget { bytes, retained, host })
}

pub(super) fn admit(
    snapshot: Snapshot<'_>,
    roots: &[&str],
    events: &[Event<'_>],
    bounds: Bounds,
    budget: SnapshotBudget,
    check: Check<'_>,
    mut binding: Option<&mut super::bindings::Request<'_>>,
) -> Result<Admitted, Failure> {
    let Snapshot {
        path,
        source,
        config,
        lock,
        artifacts,
    } = snapshot;
    let SnapshotBudget { bytes, retained, host } = budget;
    let mut remaining = bounds.message.checked_sub(bytes).ok_or_else(resource)?;
    let mut charge = |field: &str| {
        remaining = remaining
            .checked_sub((field.len() + SECTION_BYTES) as u64)
            .ok_or_else(resource)?;
        Ok::<_, Failure>(())
    };
    for name in roots.iter().copied().chain(events.iter().map(|e| e.goal)) {
        check()?;
        if name.len() > MAX_PATH_BYTES {
            return Err(resource());
        }
        charge(name)?;
    }
    for event in events {
        check()?;
        charge(event.kind)?;
        charge(event.state)?;
        charge(event.payload.unwrap_or_default())?;
    }
    let policy = bounds.message - bytes - remaining + (events.len() + roots.len()) as u64 * SLOT;
    reserve(&host, policy)?;
    let retained = retained + policy;
    if roots.is_empty() || !valid_source_path(path) || roots.iter().collect::<BTreeSet<_>>().len() != roots.len() {
        return Err(malformed());
    }
    let source = utf8(source)?.to_owned();
    let lock = utf8(lock)?;
    let config = config.map(utf8).transpose()?;
    let mut store = Store {
        bytes: BTreeMap::new(),
        host: &host,
        frames: bounds.frames as usize,
    };
    for &(id, data) in artifacts {
        check()?;
        if store.bytes.insert(id, data.into()).is_some() {
            return Err(malformed());
        }
    }
    check()?;
    let config = config.map(|text| ProjectConfig::parse(text, PROJECT_FILE)).transpose();
    let defaults = config
        .as_ref()
        .ok()
        .and_then(Option::as_ref)
        .map_or(Budget::SYSTEM, |c| c.budget.effective());
    let file = SourceFile::new(path, &source);
    let (program, mut diagnostics) = velme_sema::analyze_with(&file, defaults);
    check()?;
    if let Some(program) = &program
        && !diagnostics.iter().any(Diagnostic::is_error)
    {
        diagnostics.extend(velme_synth::domain_passes(program, &source));
    }
    if let Err(error) = config {
        diagnostics.push(error);
    }
    if diagnostics.iter().any(Diagnostic::is_error) {
        diagnostics.retain(Diagnostic::is_error);
        return Err(Failure::language(diagnostics));
    }
    let program = program.ok_or_else(Diagnostic::internal_error)?;
    let roots = roots
        .iter()
        .map(|name| {
            resolve(&program, name, check).map_err(|e| {
                if binding.is_some() {
                    e.with_detail(BindingDetail::Roots(vec![name.to_string()]))
                } else {
                    e
                }
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    check()?;
    let lock = Lock::parse(lock).map_err(|error| error.diagnostic())?;
    let selected = fold(path);
    if lock
        .entries
        .entries()
        .iter()
        .any(|entry| entry.file != path && fold(&entry.file) == selected)
    {
        return Err(malformed());
    }
    // Finish charging the entire selected snapshot before validating the first pin.
    let mut remaining = remaining.min(bounds.snapshot - bytes);
    let mut order = Vec::new();
    let mut seen = BTreeSet::new();
    for &root in &roots {
        check()?;
        for (id, target) in reachable_goals(&program, root) {
            if !seen.insert(id) {
                continue;
            }
            check()?;
            let target = target.ok_or_else(Diagnostic::internal_error)?;
            if let Some(read) = binding.as_mut().and_then(|request| request.read.as_deref_mut())
                && let Some(entry) = lock.entries.entry(path, &target.name)
            {
                store.fetch(entry.artifact, read, &mut remaining)?;
            }
            reserve(&host, SLOT)?;
            order.push((root, id, target));
        }
    }
    let order_bytes = order.len() as u64 * SLOT;
    let before = host.remaining() + order_bytes;
    let mut goals = BTreeMap::new();
    let mut failures = Vec::new();
    let mut owners = Vec::new();
    for (root, id, target) in order {
        check()?;
        match locked::load(&program, id, path, &lock.entries, &store) {
            Ok(loaded) => {
                goals.insert(id, loaded);
            }
            Err(error) => {
                owners.push(
                    program
                        .goals
                        .get(root.0)
                        .ok_or_else(Diagnostic::internal_error)?
                        .name
                        .clone(),
                );
                failures.push(error.diagnostic(&target.name, target.span));
            }
        }
        if host.exhausted() {
            return Err(resource());
        }
    }
    host.release(order_bytes);
    let detailed = binding.is_some();
    let root_failure = |failures, owners| {
        let failure = Failure::language(failures);
        if detailed {
            failure.with_detail(BindingDetail::Roots(owners))
        } else {
            failure
        }
    };
    if !failures.is_empty() {
        return Err(root_failure(failures, owners));
    }
    for &root in &roots {
        check()?;
        if let Some(effect) = transitive_effects(&program, root).first() {
            let goal = program.goals.get(root.0).ok_or_else(Diagnostic::internal_error)?;
            owners.push(goal.name.clone());
            failures.push(
                Diagnostic::new(
                    Code::EffectNotAllowed,
                    goal.span,
                    format!("This project doesn't let goals use `{effect}`."),
                )
                .with_help("Only pure goals can run here. Select a pure entry goal."),
            );
        }
    }
    if !failures.is_empty() {
        return Err(root_failure(failures, owners));
    }
    let slots = policy_slots(&program, &roots, events, check, detailed)?;
    if let Some(request) = binding {
        let available = host.remaining();
        let scratch = super::bindings::projection_bytes(&program, &roots, source.len(), seen.len());
        reserve(&host, scratch + policy * 4)?;
        let result = request.verify(snapshot, &program, &roots, events, &lock, &seen, bounds, &host);
        host.release(available - host.remaining());
        result?;
    }
    let available = host.remaining();
    check_types(&program, &roots, detailed, &host)?;
    host.release(available - host.remaining());
    Ok(Admitted {
        path: path.to_owned(),
        source,
        roots,
        program: program.into(),
        events: slots,
        registry: Registry::of(goals),
        held: retained + (before - host.remaining()),
    })
}

fn resolve(program: &Program, name: &str, check: Check<'_>) -> Result<GoalId, Failure> {
    check()?;
    let mut deadline = Ok(());
    let found = find_goal_while(program, name, || {
        deadline = check();
        deadline.is_ok()
    });
    deadline?;
    Ok(found?)
}

fn policy_slots(
    program: &Program,
    roots: &[GoalId],
    events: &[Event<'_>],
    check: Check<'_>,
    detailed: bool,
) -> Result<BTreeMap<String, usize>, Failure> {
    let mut slots = BTreeMap::new();
    for event in events {
        // Stage 1 distinguishes signature mismatches from malformed selections.
        let reject =
            |reason| malformed().with_detail(BindingDetail::Event(event.goal.into(), event.kind.into(), reason));
        let selection = |reason| if detailed { reject(reason) } else { malformed() };
        let id = resolve(program, event.goal, check).map_err(|e| {
            if detailed && e.reason.is_none() {
                reject("unknown goal")
            } else {
                e
            }
        })?;
        let slot = roots
            .iter()
            .position(|root| *root == id)
            .ok_or_else(|| selection("target not selected"))?;
        let goal = program.goals.get(id.0).ok_or_else(Diagnostic::internal_error)?;
        if slots.insert(event.kind.to_owned(), slot).is_some() {
            return Err(selection("duplicate kind"));
        }
        let Some(first) = goal.params.first() else {
            return Err(reject("missing state parameter"));
        };
        let record = matches!(first.ty, Type::Record(_))
            || matches!(&first.ty, Type::Domain(_, base) if matches!(base.as_ref(), Type::Record(_)));
        if !record || program.type_name(&first.ty) != event.state {
            return Err(reject("state is not a matching record"));
        }
        if goal.params.len() > 2 || goal.params.get(1).map(|p| program.type_name(&p.ty)).as_deref() != event.payload {
            return Err(reject("payload mismatch"));
        }
        if !step_shape(program, goal, &first.ty) {
            return Err(reject("invalid Step shape"));
        }
    }
    Ok(slots)
}

fn step_shape(program: &Program, goal: &Goal, first: &Type) -> bool {
    let Type::Record(step) = goal.output else { return false };
    let Some([state, intents]) = program.types.get(step.0).map(|r| r.fields.as_slice()) else {
        return false;
    };
    if state.name != "state" || &state.ty != first || intents.name != "intents" {
        return false;
    }
    let Type::List(item) = &intents.ty else { return false };
    let Type::Record(intent) = item.as_ref() else {
        return false;
    };
    matches!(program.types.get(intent.0).map(|r| r.fields.as_slice()), Some([kind, target])
        if kind.name == "kind" && kind.ty == Type::Text && target.name == "target" && target.ty == Type::Text)
}

// Keep one cursor per active record. Siblings share the path to their parent (INV-5).
struct Cursor<'a> {
    name: &'a str,
    lists: usize,
    fields: std::slice::Iter<'a, FieldDef>,
}

fn type_path(
    host: &HostBudget,
    goal: &Goal,
    stack: &[Cursor<'_>],
    name: &str,
    lists: usize,
) -> Result<String, Failure> {
    let segments = stack.iter().map(|c| (c.name, c.lists)).chain([(name, lists)]);
    let len = goal.name.len() + segments.clone().map(|(s, n)| 1 + s.len() + 2 * n).sum::<usize>();
    reserve(host, (len + goal.name.len()) as u64 + SLOT)?;
    let mut path = String::with_capacity(len);
    path.push_str(&goal.name);
    for (part, count) in segments {
        path.push('.');
        path.push_str(part);
        for _ in 0..count {
            path.push_str("[]");
        }
    }
    Ok(path)
}

pub(super) fn check_types<'p>(
    program: &'p Program,
    roots: &[GoalId],
    detailed: bool,
    host: &HostBudget,
) -> Result<(), Failure> {
    reserve(host, program.types.len() as u64)?;
    let mut seen = vec![false; program.types.len()];
    let mut stack = Vec::<Cursor<'p>>::new();
    let mut charged = false;
    for root in roots {
        let goal = program.goals.get(root.0).ok_or_else(Diagnostic::internal_error)?;
        let mut visit = |mut name: &'p str, ty: &Type| {
            let mut ty = ty;
            let mut domain = false;
            'visit: loop {
                let mut lists = 0;
                while let Type::Optional(item) | Type::Domain(_, item) | Type::List(item) = ty {
                    domain |= matches!(ty, Type::Domain(..));
                    lists += usize::from(matches!(ty, Type::List(_)));
                    ty = item;
                }
                match ty {
                    Type::Number | Type::Text | Type::Date | Type::Boolean => {}
                    Type::Record(id) => {
                        let visited = seen.get_mut(id.0).ok_or_else(Diagnostic::internal_error)?;
                        if !*visited {
                            *visited = true;
                            let record = program.types.get(id.0).ok_or_else(Diagnostic::internal_error)?;
                            if stack.len() == stack.capacity() {
                                let extra = stack.len().max(1);
                                reserve(host, extra as u64 * SLOT)?;
                                stack.reserve_exact(extra);
                            }
                            stack.push(Cursor {
                                name,
                                lists,
                                fields: record.fields.iter(),
                            });
                        }
                    }
                    _ => {
                        let mut failure = Failure::host(HostReason::UnsupportedType);
                        if detailed {
                            let path = type_path(host, goal, &stack, name, lists)?;
                            failure = failure.with_detail(BindingDetail::Unsupported(
                                goal.name.clone(),
                                path,
                                program.type_name(ty),
                                goal.span,
                            ));
                        }
                        return Err(failure);
                    }
                }
                while let Some(cursor) = stack.last_mut() {
                    if let Some(field) = cursor.fields.next() {
                        // Descriptor v1 has no slot for explicit JSON keys, even `y as "y"` (runtime/33, P16j).
                        if field.json_key.is_some() {
                            let mut failure = Failure::host(HostReason::UnsupportedType);
                            if detailed {
                                let path = type_path(host, goal, &stack, &field.name, 0)?;
                                failure = failure.with_detail(BindingDetail::Unsupported(
                                    goal.name.clone(),
                                    path,
                                    "explicit JSON key".to_owned(),
                                    goal.span,
                                ));
                            }
                            return Err(failure);
                        }
                        name = &field.name;
                        ty = &field.ty;
                        continue 'visit;
                    }
                    stack.pop();
                }
                return Ok(domain);
            }
        };
        let inputs = goal.params.iter().map(|p| (p.name.as_str(), &p.ty));
        let mut has_domain = false;
        for (name, ty) in inputs.chain([("output", &goal.output)]) {
            has_domain |= visit(name, ty)?;
        }
        if has_domain {
            // Predicate constructors can introduce records with no path through
            // the goal's fields. Reuse the projection's contract reachability.
            if !charged {
                reserve(host, (program.types.len() + program.domains.len()) as u64 * SLOT)?;
                charged = true;
            }
            let types = goal.params.iter().map(|p| &p.ty).chain([&goal.output]);
            let deps = velme_ir::declarations(program, types, velme_ir::Reachability::Contract)
                .ok_or_else(Diagnostic::internal_error)?;
            for id in deps.records {
                let record = program.record(id).ok_or_else(Diagnostic::internal_error)?;
                visit(&record.name, &Type::Record(id))?;
            }
            for id in deps.domains {
                let domain = program.domain(id).ok_or_else(Diagnostic::internal_error)?;
                visit(&domain.name, &domain.base)?;
            }
        }
    }
    Ok(())
}

struct Store<'a> {
    bytes: BTreeMap<Fingerprint, Box<[u8]>>,
    host: &'a HostBudget,
    frames: usize,
}

// Keep the validation workspace charged through key and IR checks. Only a
// successfully admitted goal keeps its decoded representation in the registry.
struct Validation<'a> {
    host: &'a HostBudget,
    bytes: u64,
    retained: u64,
}

impl Drop for Validation<'_> {
    fn drop(&mut self) {
        self.host.release(self.bytes);
    }
}

impl store::ValidationReservation for Validation<'_> {
    fn retain(mut self: Box<Self>) {
        self.bytes -= self.retained;
    }
}

impl Store<'_> {
    fn fetch(
        &mut self,
        id: Fingerprint,
        read: &mut super::bindings::Reader<'_>,
        remaining: &mut u64,
    ) -> Result<(), Failure> {
        if self.bytes.contains_key(&id) {
            return Ok(());
        }
        let header = ARTIFACT_HEADER_BYTES as u64;
        let max = MAX_ARTIFACT_BYTES.min(remaining.saturating_sub(header));
        // Cover the bounded read (including Vec growth) and one overflow byte.
        let scratch = 2 * (max + 1) + header + SLOT;
        reserve(self.host, scratch)?;
        let Some(data) = read(id, (max + 1) as usize)? else {
            self.host.release(scratch);
            return Ok(());
        };
        if data.len() as u64 > max {
            return Err(resource());
        }
        let bytes = header + data.len() as u64;
        *remaining = remaining.checked_sub(bytes).ok_or_else(resource)?;
        self.bytes.insert(id, data.into_boxed_slice());
        self.host.release(scratch - bytes - SLOT);
        Ok(())
    }

    fn text(&self, id: Fingerprint) -> Result<&str, LoadError> {
        let bytes = self.bytes.get(&id).ok_or(LoadError::Unavailable { id })?;
        store::checked_text(id, bytes)
    }
}

impl ArtifactReader for Store<'_> {
    fn reserve_validation(
        &self,
        id: Fingerprint,
    ) -> Result<Option<Box<dyn store::ValidationReservation + '_>>, LoadError> {
        let text = self.text(id)?;
        let Some(count) = slots(text, self.frames) else {
            self.host.enter(self.frames + 1);
            return Err(LoadError::Unavailable { id });
        };
        let retained = count * SLOT + text.len() as u64 * 4;
        let bytes = retained * 4 + text.len() as u64 * 4;
        if !self.host.reserve(bytes) {
            return Err(LoadError::Unavailable { id });
        }
        Ok(Some(Box::new(Validation {
            host: self.host,
            bytes,
            retained,
        })))
    }

    fn get(&self, id: Fingerprint) -> Result<Artifact, LoadError> {
        store::decode(id, self.text(id)?)
    }

    fn manifest(&self, id: Fingerprint) -> Result<Manifest, LoadError> {
        store::decode_manifest(id, self.text(id)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn p9_gate_a4_aggregate_bound_and_shared_pin() {
        let host = Bounds::SYSTEM.budget(0).unwrap();
        let mut store = Store {
            bytes: BTreeMap::new(),
            host: &host,
            frames: Bounds::SYSTEM.frames as usize,
        };
        let mut remaining = 2 * (ARTIFACT_HEADER_BYTES + 1) as u64;
        let first = Fingerprint::of_bytes(b"a");
        let second = Fingerprint::of_bytes(b"b");
        store
            .fetch(first, &mut |_, _| Ok(Some(vec![b'a'])), &mut remaining)
            .unwrap();
        store
            .fetch(first, &mut |_, _| panic!("duplicate read"), &mut remaining)
            .unwrap();
        assert_eq!(remaining, (ARTIFACT_HEADER_BYTES + 1) as u64);
        let overflow = store.fetch(
            second,
            &mut |_, limit| {
                assert_eq!(limit, 2);
                Ok(Some(vec![b'b'; limit]))
            },
            &mut remaining,
        );
        assert_eq!(overflow.unwrap_err().reason, Some(HostReason::ResourceLimit));
        assert!(!store.bytes.contains_key(&second));
        store
            .fetch(second, &mut |_, _| Ok(Some(vec![b'b'])), &mut remaining)
            .unwrap();
        assert_eq!(remaining, 0);
    }
}
