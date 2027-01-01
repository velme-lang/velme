//! RFC 0009 §6. Authority comes from the independently supplied policy.
#![allow(clippy::indexing_slicing)] // Immutable serde_json::Value indexing returns Null for absent tuple members.
use super::*;
use crate::lock::Lock;
use crate::transitive_effects;
use serde_json::{Value as Json, json};
use std::collections::{BTreeMap, BTreeSet};
use velme_sema::hir::{Expr, Type};

type Mapping = (String, String, String, Option<String>);
/// Application selection, in trusted order.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    /// Selected entry points.
    roots: Vec<String>,
    #[serde(default)]
    events: Vec<Mapping>,
}

impl Policy {
    /// Selected entry points in policy order.
    pub fn roots(&self) -> &[String] {
        &self.roots
    }
    /// Event mappings in policy order.
    pub fn events(&self) -> &[Mapping] {
        &self.events
    }
    /// Parse exactly one JSON object without accepting a positional struct.
    pub fn parse(bytes: &[u8]) -> Result<Self, Failure> {
        if bytes.len() as u64 > Bounds::SYSTEM.message {
            return Err(resource());
        }
        let text =
            std::str::from_utf8(bytes).map_err(|e| malformed().with_detail(BindingDetail::Policy(e.to_string())))?;
        let count = limits::slots(text, limits::MAX_FRAMES).ok_or_else(malformed)?;
        if count.saturating_mul(SLOT) + bytes.len() as u64 > Bounds::SYSTEM.live {
            return Err(resource());
        }
        let p: Self =
            serde_json::from_slice(bytes).map_err(|e| malformed().with_detail(BindingDetail::Policy(e.to_string())))?;
        if bytes.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
            return Err(malformed().with_detail(BindingDetail::Policy("policy must be an object".into())));
        }
        if p.roots.is_empty() {
            return Err(malformed().with_detail(BindingDetail::Policy("roots must not be empty".into())));
        }
        let mut roots = BTreeSet::new();
        for root in &p.roots {
            if !roots.insert(root) {
                return Err(malformed().with_detail(BindingDetail::Policy(format!("duplicate root {root:?}"))));
            }
        }
        let mut kinds = BTreeSet::new();
        for event in &p.events {
            if !kinds.insert(&event.0) {
                return Err(
                    malformed().with_detail(BindingDetail::Policy(format!("duplicate event kind {:?}", event.0)))
                );
            }
        }
        Ok(p)
    }
}

/// Generated expectation, never a source of authority.
#[derive(Debug, Clone)]
pub struct Binding {
    /// Length-prefixed canonical descriptor.
    pub bytes: Vec<u8>,
    /// BLAKE3 of the complete frame.
    pub digest: String,
    /// Numeric slot and goal in selection order.
    pub slots: Vec<(usize, String)>,
}

pub(super) type Reader<'a> = dyn FnMut(Fingerprint, usize) -> Result<Option<Vec<u8>>, Diagnostic> + 'a;

pub(super) struct Request<'a> {
    pub(super) read: Option<&'a mut Reader<'a>>,
    expected: Option<&'a Binding>,
    actual: Option<Binding>,
}

/// Admit a policy with an optional generated expectation, returning the verified identity.
pub fn load(
    snapshot: Snapshot<'_>,
    policy: &Policy,
    expected: Option<&Binding>,
    limits: &[(&str, &str)],
    clock: Arc<dyn Clock>,
) -> Result<(Handle, Binding), Failure> {
    admit_policy(
        snapshot,
        policy,
        limits,
        clock,
        Request {
            read: None,
            expected,
            actual: None,
        },
    )
}

/// Generate offline from selected pins (D-335, D-345). Read at most the requested
/// bytes, including the overflow probe, and return None for a missing artifact.
pub fn generate(
    snapshot: Snapshot<'_>,
    policy: &Policy,
    clock: Arc<dyn Clock>,
    mut read: impl FnMut(Fingerprint, usize) -> Result<Option<Vec<u8>>, Diagnostic>,
) -> Result<Binding, Failure> {
    let request = Request {
        read: Some(&mut read),
        expected: None,
        actual: None,
    };
    admit_policy(snapshot, policy, &[], clock, request).map(|(_, binding)| binding)
}

fn admit_policy(
    snapshot: Snapshot<'_>,
    policy: &Policy,
    limits: &[(&str, &str)],
    clock: Arc<dyn Clock>,
    mut request: Request<'_>,
) -> Result<(Handle, Binding), Failure> {
    let roots = policy.roots.iter().map(String::as_str).collect::<Vec<_>>();
    let events = policy
        .events
        .iter()
        .map(|(kind, goal, state, payload)| Event {
            kind,
            goal,
            state,
            payload: payload.as_deref(),
        })
        .collect::<Vec<_>>();
    let handle = load_inner(snapshot, &roots, &events, limits, clock, Some(&mut request))?;
    Ok((handle, request.actual.ok_or_else(malformed)?))
}

fn hash(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}
fn canonical(v: &Json) -> Result<String, Failure> {
    velme_ir::to_canonical_string(v).map_err(|_| malformed())
}
// The descriptor contains only arrays, strings, null and small integers.
// Count their compact encoding without allocating the serialized bytes.
struct Capacity(u64);
impl std::io::Write for Capacity {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 = self
            .0
            .checked_sub(bytes.len() as u64)
            .ok_or_else(|| std::io::Error::other("descriptor limit"))?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
fn frame(v: &Json, max: u64) -> Result<Vec<u8>, Failure> {
    let mut available = Capacity(max.checked_sub(4).ok_or_else(resource)?);
    serde_json::to_writer(&mut available, v).map_err(|_| resource())?;
    let body = canonical(v)?;
    if body.len() as u64 + 4 > max {
        return Err(resource());
    }
    let mut bytes = Vec::with_capacity(body.len() + 4);
    bytes.extend_from_slice(&(body.len() as u32).to_le_bytes());
    bytes.extend_from_slice(body.as_bytes());
    Ok(bytes)
}

fn ty(t: &Json) -> Json {
    match t["t"].as_str() {
        Some("Record" | "Domain") => json!(["ref", t["name"]]),
        Some("List") => json!(["list", ty(&t["of"])]),
        Some("Optional") => json!(["optional", ty(&t["of"])]),
        _ => t["t"].clone(),
    }
}
fn fields(f: &Json, use_wire_keys: bool) -> Json {
    let mut out = Vec::new();
    for x in f.as_array().into_iter().flatten() {
        let name = &x[0];
        let wire = x.get(2).filter(|v| v.is_string()).unwrap_or(name);
        let key = if use_wire_keys { wire } else { name };
        out.push(json!([key, ty(&x[1])]));
    }
    Json::Array(out)
}

/// Goals in selection order and the types they reach in name order. `condition` gives the last member of a `where`
/// node.
fn describe(
    p: &Program,
    roots: &[GoalId],
    use_wire_keys: bool,
    condition: impl Fn(&Expr) -> Option<Json>,
) -> Result<(Vec<Json>, Vec<Json>), Failure> {
    let mut nodes = BTreeMap::new();
    let mut selected = Vec::new();
    let graph = velme_ir::signature_documents(p, roots, condition).ok_or_else(malformed)?;
    for doc in graph["goals"].as_array().ok_or_else(malformed)? {
        selected.push(json!([doc["goal"], fields(&doc["inputs"], false), ty(&doc["output"])]));
    }
    for (name, r) in graph["types"].as_object().ok_or_else(malformed)? {
        if !nodes.contains_key(name) {
            let projected = fields(&r["fields"], use_wire_keys);
            nodes.insert(name.clone(), json!([name, "record", projected]));
        }
    }
    for d in graph["domains"].as_array().into_iter().flatten() {
        let name = d["name"].as_str().ok_or_else(malformed)?;
        if nodes.contains_key(name) {
            continue;
        }
        let node = if let Some(set) = d.get("one_of") {
            json!([name, "oneOf", set])
        } else {
            let base = if let Some(f) = d.get("fields") {
                json!(["record", fields(f, use_wire_keys)])
            } else {
                ty(&d["base"])
            };
            json!([name, "where", base, d["where"]])
        };
        nodes.insert(name.to_owned(), node);
    }
    Ok((selected, nodes.into_values().collect()))
}

type Projection = (Vec<Json>, Vec<Json>, Vec<Json>);
fn project(p: &Program, roots: &[GoalId], events: &[Event<'_>]) -> Result<Projection, Failure> {
    let normal = |e: &Expr| {
        Some(json!(hash(
            canonical(&velme_ir::normalized_condition(p, e)?).ok()?.as_bytes()
        )))
    };
    let (selected, nodes) = describe(p, roots, false, normal)?;
    let mut mappings = BTreeMap::new();
    for goal in &selected {
        let inputs = &goal[1];
        for event in events.iter().filter(|e| Some(e.goal) == goal[0].as_str()) {
            mappings.insert(event.kind, json!([event.kind, event.goal, inputs[0][1], inputs[1][1]]));
        }
    }
    Ok((selected, nodes, mappings.into_values().collect()))
}

/// The working memory [`describe`] may take for `roots`, whose calls reach `goals` goals of a `source`-byte program.
/// Charge it before building the IR JSON graph. A list or optional occupies a map in both the source and cloned graph
/// plus a projected pair and its copies. Budget four 1 KiB blocks per node.
pub(super) fn projection_bytes(p: &Program, roots: &[GoalId], source: usize, goals: usize) -> u64 {
    let mut scratch = source as u64 * 96 + goals as u64 * 1024;
    let signatures = roots
        .iter()
        .filter_map(|id| p.goals.get(id.0))
        .flat_map(|g| g.params.iter().map(|p| &p.ty).chain([&g.output]));
    let fields = p.types.iter().flat_map(|r| r.fields.iter().map(|f| &f.ty));
    for mut ty in signatures.chain(fields) {
        scratch += 4096;
        while let Type::List(inner) | Type::Optional(inner) | Type::Domain(_, inner) = ty {
            scratch += 4096;
            ty = inner;
        }
    }
    scratch
}

/// The signature of every goal of the checked `p`, whose source is `source`, for display (R-WEB-16). `goals` holds
/// `[name, [[parameter, type], …], output, pure]` and `types` the descriptor's nodes, a `where` node ending in its
/// condition as written. `reserve` admits the working memory first, or there is no signature.
pub fn signature(p: &Program, source: &str, reserve: impl FnOnce(u64) -> bool) -> Option<Json> {
    let roots: Vec<_> = (0..p.goals.len()).map(GoalId).collect();
    if !reserve(projection_bytes(p, &roots, source.len(), roots.len())) {
        return None;
    }
    let written = |e: &Expr| source.get(e.span.start..e.span.end).map(|text| json!(text));
    // Playground form uses wire keys so it never emits wrong JSON for aliased fields (separate labels land in P16j).
    let (mut goals, types) = describe(p, &roots, true, written).ok()?;
    for (row, id) in goals.iter_mut().zip(&roots) {
        row.as_array_mut()?.push(json!(transitive_effects(p, *id).is_empty()));
    }
    Some(json!({"goals": goals, "types": types}))
}

impl Request<'_> {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn verify(
        &mut self,
        s: Snapshot<'_>,
        p: &Program,
        roots: &[GoalId],
        events: &[Event<'_>],
        lock: &Lock,
        seen: &BTreeSet<GoalId>,
        bounds: Bounds,
        host: &HostBudget,
    ) -> Result<(), Failure> {
        let mut pins = BTreeMap::new();
        for id in seen {
            let name = &p.goals.get(id.0).ok_or_else(malformed)?.name;
            let e = lock.entries.entry(s.path, name).ok_or_else(malformed)?;
            pins.insert(
                name,
                json!([name, e.signature.hex(), e.contract_key.hex(), e.artifact.hex()]),
            );
        }
        let (selected, nodes, mappings) = project(p, roots, events)?;
        let slots = selected
            .iter()
            .enumerate()
            .map(|(i, r)| (i, r[0].as_str().unwrap_or_default().to_owned()))
            .collect();
        let doc = json!([
            "velme-bindings/1",
            1,
            s.path,
            hash(s.source),
            hash(s.lock),
            pins.into_values().collect::<Vec<_>>(),
            selected,
            nodes,
            mappings
        ]);
        let bytes = frame(&doc, bounds.message)?;
        let actual = Binding {
            digest: hash(&bytes),
            bytes,
            slots,
        };
        if let Some(old) = self.expected {
            if old.bytes.len() as u64 > bounds.message {
                return Err(resource());
            }
            let body = old.bytes.get(4..).ok_or_else(malformed)?;
            let text = std::str::from_utf8(body).map_err(|_| malformed())?;
            let count = limits::slots(text, bounds.frames as usize).ok_or_else(|| {
                if limits::slots(text, limits::MAX_FRAMES).is_some() {
                    resource()
                } else {
                    malformed()
                }
            })?;
            reserve(host, old.bytes.len() as u64 * 4 + count * SLOT)?;
            // Native callers supply the slot table independently of the frame.
            let slots = old.slots.len() as u64;
            reserve(host, slots.checked_mul(SLOT).ok_or_else(resource)?)?;
            let mut remaining = bounds.message;
            for (_, name) in &old.slots {
                remaining = remaining
                    .checked_sub(crate::memory::SECTION_BYTES as u64 + name.len() as u64)
                    .ok_or_else(resource)?;
            }
            reserve(host, bounds.message - remaining)?;
            old.validate()?;
            if old.bytes != actual.bytes || old.digest != actual.digest || old.slots != actual.slots {
                let mut failure = malformed();
                failure.kind = Kind::StaleBinding;
                failure.reason = None;
                failure.identities = Some(Box::new(Identities {
                    expected: old.digest.clone(),
                    actual: actual.digest,
                }));
                return Err(failure);
            }
        }
        self.actual = Some(actual);
        Ok(())
    }
}

fn digest(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}
fn seq(v: &Json, check: impl Fn(&Json) -> bool) -> bool {
    let mut names = BTreeSet::new();
    v.as_array().is_some_and(|a| {
        a.iter()
            .all(|x| x[0].is_string() && names.insert(x[0].as_str()) && check(x))
    })
}
fn arity(x: &Json, n: usize) -> bool {
    x.as_array().is_some_and(|a| a.len() == n)
}
fn valid_type(x: &Json) -> bool {
    matches!(x.as_str(), Some("Number" | "Text" | "Boolean" | "Date"))
        || arity(x, 2)
            && match x[0].as_str() {
                Some("ref") => x[1].is_string(),
                Some("list" | "optional") => valid_type(&x[1]),
                _ => false,
            }
}
fn valid_fields(x: &Json) -> bool {
    seq(x, |f| arity(f, 2) && valid_type(&f[1]))
}
fn valid_node(x: &Json) -> bool {
    match x[1].as_str() {
        Some("record") => arity(x, 3) && valid_fields(&x[2]),
        Some("oneOf") => arity(x, 3) && x[2].as_array().is_some_and(|a| a.iter().all(Json::is_string)),
        Some("where") => {
            arity(x, 4)
                && x[3].as_str().is_some_and(digest)
                && (matches!(x[2].as_str(), Some("Number" | "Text"))
                    || arity(&x[2], 2) && x[2][0] == "record" && valid_fields(&x[2][1]))
        }
        _ => false,
    }
}
impl Binding {
    fn validate(&self) -> Result<(), Failure> {
        let body = self.bytes.get(4..).ok_or_else(malformed)?;
        let d: Json = serde_json::from_slice(body).map_err(|_| malformed())?;
        let sorted = |v: &Json| {
            v.as_array().is_some_and(|items| {
                items
                    .windows(2)
                    .all(|pair| matches!(pair,[a,b] if a[0].as_str()<b[0].as_str()))
            })
        };
        if self.bytes.get(..4) != Some(&(body.len() as u32).to_le_bytes()[..])
            || canonical(&d)?.as_bytes() != body
            || self.digest != hash(&self.bytes)
        {
            return Err(malformed());
        }
        // Unknown versions have their own tuple grammar. The caller compares
        // this intact frame with the verified v1 frame and reports both digests.
        let version = d[0]
            .as_str()
            .and_then(|s| s.strip_prefix("velme-bindings/"))
            .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            .ok_or_else(malformed)?;
        if version != "1" || d[1].as_u64().ok_or_else(malformed)? != 1 {
            let mut names = BTreeSet::new();
            if self
                .slots
                .iter()
                .enumerate()
                .any(|(i, (slot, name))| i != *slot || !names.insert(name))
            {
                return Err(malformed());
            }
            return Ok(());
        }
        // seq checks unique goal names, then each slot must match its goal.
        if !arity(&d, 9)
            || !arity(&d[6], self.slots.len())
            || !d[2].is_string()
            || !d[3].as_str().is_some_and(digest)
            || !d[4].as_str().is_some_and(digest)
            || !sorted(&d[5])
            || !sorted(&d[7])
            || !sorted(&d[8])
            || !seq(&d[5], |x| {
                arity(x, 4) && (1..4).all(|i| x[i].as_str().is_some_and(digest))
            })
            || !seq(&d[6], |x| arity(x, 3) && valid_fields(&x[1]) && valid_type(&x[2]))
            || !seq(&d[7], valid_node)
            || !seq(&d[8], |x| {
                arity(x, 4)
                    && x[1].is_string()
                    && valid_type(&x[2])
                    && x[2][0] == "ref"
                    && (x[3].is_null() || valid_type(&x[3]))
            })
            || self
                .slots
                .iter()
                .enumerate()
                .any(|(i, (slot, name))| *slot != i || d[6][i][0] != *name)
        {
            return Err(malformed());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn framing_and_predicate_vectors() {
        for (file, name, source, len, digest) in [
            (
                "order.velme",
                "Total",
                "type Order:\n    amount: Number\ngoal Total(order: Order) -> Number:\n    plan: \"Total.\"\n",
                478,
                "ce7554701ea9df912b31614054553ff2c6e94b7510e27ae1770eb531096cc984",
            ),
            (
                "customer.velme",
                "Eligible",
                "type AdultAge = Number where value >= 18\ngoal Eligible(age: AdultAge) -> Boolean:\n    plan: \"Eligible.\"\n",
                545,
                "7343bb944e35179ca24a3e6a9a02ac9217a4022adfea3a76eb818bac2b034954",
            ),
        ] {
            let make = |source: &str| {
                let p = velme_test_support::program(&format!("language: velme/0.3\n{source}"));
                let (roots, nodes, events) = project(&p, &[GoalId(0)], &[]).unwrap();
                frame(
                    &json!([
                        "velme-bindings/1",
                        1,
                        file,
                        "0".repeat(64),
                        "1".repeat(64),
                        [[name, "2".repeat(64), "3".repeat(64), "4".repeat(64)]],
                        roots,
                        nodes,
                        events
                    ]),
                    1024,
                )
                .unwrap()
            };
            let bytes = make(source);
            let expected = include_str!("../../../../rfc/0009-embedding.md")
                .lines()
                .find(|l| l.starts_with("[\"velme-bindings/1\"") && l.contains(file))
                .unwrap();
            assert_eq!(bytes, [u32::to_le_bytes(len).as_slice(), expected.as_bytes()].concat());
            assert_eq!(hash(&bytes), digest);
            let payload: Json = serde_json::from_slice(&bytes[4..]).unwrap();
            assert_eq!(frame(&payload, bytes.len() as u64 - 1).unwrap_err().kind, Kind::Limit);
            if name == "Eligible" {
                let changed = make(&source.replace("18", "19"));
                assert_ne!(hash(&changed), digest);
                assert!(
                    !String::from_utf8_lossy(&changed)
                        .contains("520b56081e46036c30ec656f715c03bfec28f5ef7fd4c1d4ee0c39b290dbce6d")
                );
            }
        }
    }
    #[test]
    fn p9_gate_a1_cursor_and_diagnostic_charges() {
        // Isolate the walk from earlier artifact and projection reservations.
        let name = "p".repeat(64 * 1024);
        let fields = (0..2048).map(|i| format!("    f{i}: Number\n")).collect::<String>();
        let p = velme_test_support::program(&format!(
            "language: velme/0.4\ntype Row:\n{fields}    bad: List<Nothing>\ngoal A({name}: Row) -> Number:\n    plan: \"Read.\"\n"
        ));
        let reason = |bytes, detailed| {
            let host = HostBudget::new(bytes, Bounds::SYSTEM.frames as usize);
            admission::check_types(&p, &[GoalId(0)], detailed, &host)
                .unwrap_err()
                .reason
        };
        for detailed in [false, true] {
            assert_eq!(reason(1, detailed), Some(HostReason::ResourceLimit));
        }
        assert_eq!(reason(1024, false), Some(HostReason::UnsupportedType));
        assert_eq!(reason(1024, true), Some(HostReason::ResourceLimit));
        assert_eq!(reason(128 * 1024, true), Some(HostReason::UnsupportedType));
    }

    #[test]
    fn strict_policy() {
        for bad in [
            r#"{"roots":["A","A"]}"#,
            r#"{"roots":["A"],"roots":["A"]}"#,
            r#"{"roots":["A"],"events":[["k","A","S",null],["k","A","S",null]]}"#,
            r#"{"roots":["A"],"other":false}"#,
            r#"[["A"]]"#,
            r#"{"roots":["A"],"events":[["k","A","S"]]}"#,
        ] {
            assert!(Policy::parse(bad.as_bytes()).is_err(), "{bad}");
        }
        assert!(Policy::parse(&[255]).is_err());
    }

    #[test]
    fn ac_emb_09_r1_shared_domains_and_constructor_dependencies() {
        let source = r#"language: velme/0.4
type Pt:
    x: Number
type Age = Number where Pt(x: 1).x < value
type Level = Text one of "Z", "A"
type Pair:
    z: Age
    a: Level
goal A(x: Age) -> Age:
    plan: "First."
goal Z(z: Pair, a: Age?) -> Pair:
    plan: "Last."
"#;
        let p = velme_test_support::program(source);
        let (roots, nodes, _) = project(&p, &[GoalId(1), GoalId(0)], &[]).unwrap();
        assert_eq!(
            roots[0],
            json!([
                "Z",
                [["z", ["ref", "Pair"]], ["a", ["optional", ["ref", "Age"]]]],
                ["ref", "Pair"]
            ])
        );
        admission::check_types(&p, &[GoalId(1), GoalId(0)], true, &Bounds::SYSTEM.budget(0).unwrap()).unwrap();
        assert_eq!(roots[1], json!(["A", [["x", ["ref", "Age"]]], ["ref", "Age"]]));
        assert_eq!(nodes.len(), 4);
        assert_eq!(nodes[0][1], "where");
        assert_eq!(nodes[0][2], "Number");
        assert!(nodes[0][3].as_str().is_some_and(digest));
        assert_eq!(nodes[0][0], "Age");
        assert_eq!(nodes[1], json!(["Level", "oneOf", ["Z", "A"]]));
        assert_eq!(
            nodes[2],
            json!(["Pair", "record", [["z", ["ref", "Age"]], ["a", ["ref", "Level"]]]])
        );
        assert_eq!(nodes[3], json!(["Pt", "record", [["x", "Number"]]]));
    }
}
