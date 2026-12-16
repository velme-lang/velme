//! Release-bound provider evidence admission (R-SEC-22, D-303).
//! Tuples stay hidden until real browser CORS preflight and capped generation evidence
//! matches the exact immutable release digests. Fixture evidence is refused on publication.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, fs, path::Path};

/// Revalidated evidence in the public tree, pinned by the publication record (R-REL-21).
pub(super) const FILE: &str = "evidence.json";
pub(super) const EVIDENCE_SCHEMA: &str = "velme-provider-evidence/1";
const MAX_OUTPUT_TOKENS: u64 = 4096;

#[derive(Clone, Copy)]
pub(crate) struct TupleSpec {
    pub id: &'static str,
    pub provider: &'static str,
    pub origin: &'static str,
    pub url: &'static str,
    pub model: &'static str,
    pub codec: &'static str,
    pub headers: &'static [(&'static str, &'static str)],
    pub credential: &'static str,
    pub prerequisites: &'static str,
}

const ANTHROPIC_HEADERS: &[(&str, &str)] = &[
    ("anthropic-version", "2023-06-01"),
    ("anthropic-dangerous-direct-browser-access", "true"),
    ("content-type", "application/json"),
];
const OPENAI_HEADERS: &[(&str, &str)] = &[("content-type", "application/json")];

pub(crate) const TUPLES: &[TupleSpec] = &[
    TupleSpec {
        id: "anthropic-messages-haiku-5-5",
        provider: "anthropic",
        origin: "https://api.anthropic.com",
        url: "https://api.anthropic.com/v1/messages",
        model: "claude-haiku-5-5",
        codec: "messages",
        headers: ANTHROPIC_HEADERS,
        credential: "api_key",
        prerequisites: "Anthropic API key with browser-direct access enabled on your workspace.",
    },
    TupleSpec {
        id: "anthropic-messages-sonnet-5-5",
        provider: "anthropic",
        origin: "https://api.anthropic.com",
        url: "https://api.anthropic.com/v1/messages",
        model: "claude-sonnet-5-5",
        codec: "messages",
        headers: ANTHROPIC_HEADERS,
        credential: "api_key",
        prerequisites: "Anthropic API key with browser-direct access enabled on your workspace.",
    },
    TupleSpec {
        id: "openai-responses-gpt-6.3-astra",
        provider: "openai",
        origin: "https://api.openai.com",
        url: "https://api.openai.com/v1/responses",
        model: "gpt-6.3-astra",
        codec: "responses",
        headers: OPENAI_HEADERS,
        credential: "bearer",
        prerequisites: "OpenAI API key with Responses API access.",
    },
    TupleSpec {
        id: "openai-responses-gpt-6.1-sol",
        provider: "openai",
        origin: "https://api.openai.com",
        url: "https://api.openai.com/v1/responses",
        model: "gpt-6.1-sol",
        codec: "responses",
        headers: OPENAI_HEADERS,
        credential: "bearer",
        prerequisites: "OpenAI API key with Responses API access.",
    },
];

#[derive(Clone, Copy)]
pub(crate) struct ReleaseDigests<'a> {
    pub release_id: &'a str,
    pub glue: &'a str,
    pub worker: &'a str,
    pub controller: &'a str,
}

#[derive(Clone)]
pub(crate) enum EvidenceInput<'a> {
    /// No release evidence: every tuple stays hidden and page `connect-src` stays `'self'`.
    None,
    /// Optional production evidence file: strictly refuses fixture-marked entries.
    Publish(&'a Path),
    /// Non-publishable test-only evidence (for AC-SEC-21 gate verification only).
    Fixture(Value),
    /// Non-publishable single-tuple candidate probe (for the live evidence collector only).
    CandidateProbe(&'a str),
}

impl EvidenceInput<'_> {
    pub(super) fn is_publishable(&self) -> bool {
        matches!(self, Self::None | Self::Publish(_))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TupleStatus {
    pub id: &'static str,
    pub status: &'static str,
    pub reason: &'static str,
}

#[derive(Debug)]
pub(super) struct ResolvedProviders {
    pub bytes: Option<Vec<u8>>,
    pub manifest_section: Value,
    pub origins: Vec<String>,
    pub publishable: bool,
    pub tuple_report: Vec<TupleStatus>,
}

impl ResolvedProviders {
    pub(super) fn tuple_report_json(&self) -> Vec<Value> {
        self.tuple_report
            .iter()
            .map(|s| json!({ "id": s.id, "status": s.status, "reason": s.reason }))
            .collect()
    }
}

fn tuple_json(spec: &TupleSpec, evidence: Value) -> Value {
    let headers: Vec<Value> = spec.headers.iter().map(|(k, v)| json!([k, v])).collect();
    json!({
        "id": spec.id,
        "provider": spec.provider,
        "url": spec.url,
        "model": spec.model,
        "codec": spec.codec,
        "headers": headers,
        "credential": spec.credential,
        "prerequisites": spec.prerequisites,
        "evidence": evidence,
    })
}

fn entry_digest(entry: &Value) -> String {
    let bytes = serde_json::to_vec(entry).expect("evidence JSON");
    format!("{:x}", Sha256::digest(bytes))
}

fn matches_digests(entry: &Value, digests: ReleaseDigests<'_>) -> bool {
    let assets = &entry["assets"];
    assets["release_id"].as_str() == Some(digests.release_id)
        && assets["glue"].as_str() == Some(digests.glue)
        && assets["worker"].as_str() == Some(digests.worker)
        && assets["controller"].as_str() == Some(digests.controller)
}

fn valid_origin(value: &str) -> bool {
    let Some((scheme, host_port)) = value.split_once("://") else {
        return false;
    };
    matches!(scheme, "http" | "https")
        && !host_port.is_empty()
        && !host_port.contains('/')
        && host_port
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b":.-".contains(&b))
}

fn evaluate_evidence_entry(
    entry: &Value,
    spec: &TupleSpec,
    digests: ReleaseDigests<'_>,
) -> Result<Value, &'static str> {
    if entry["tuple"].as_str() != Some(spec.id) {
        return Err("tuple");
    }
    if !matches_digests(entry, digests) {
        return Err("digest");
    }
    let Some(page_origin) = entry["page_origin"].as_str().filter(|s| valid_origin(s)) else {
        return Err("page_origin");
    };
    let preflight = &entry["preflight"];
    let allow_origin = preflight["access_control_allow_origin"]
        .as_str()
        .filter(|ao| *ao == "*" || *ao == page_origin);
    if preflight["ok"].as_bool() != Some(true)
        || preflight["origin"].as_str() != Some(spec.origin)
        || allow_origin.is_none()
    {
        return Err("preflight");
    }
    let generation = &entry["generation"];
    if generation["ok"].as_bool() != Some(true) {
        return Err("generation");
    }
    let Some(cap) = generation["output_tokens_cap"]
        .as_u64()
        .filter(|cap| (1..=MAX_OUTPUT_TOKENS).contains(cap))
    else {
        return Err("cap");
    };
    let Some(recorded_at) = entry["recorded_at"].as_str().filter(|s| !s.is_empty()) else {
        return Err("metadata");
    };
    let Some(chromium) = entry["chromium"].as_str().filter(|s| !s.is_empty()) else {
        return Err("metadata");
    };
    let Some(fixture) = entry["fixture"].as_bool() else {
        return Err("metadata");
    };
    Ok(json!({
        "sha256": entry_digest(entry),
        "recorded_at": recorded_at,
        "chromium": chromium,
        "page_origin": page_origin,
        "preflight_ok": true,
        "access_control_allow_origin": allow_origin.expect("checked"),
        "generation_ok": true,
        "output_tokens_cap": cap,
        "fixture": fixture,
    }))
}

pub(super) fn resolve(input: &EvidenceInput<'_>, digests: ReleaseDigests<'_>) -> ResolvedProviders {
    match input {
        EvidenceInput::None => ResolvedProviders {
            bytes: None,
            manifest_section: json!({ "tuples": [] }),
            origins: Vec::new(),
            publishable: true,
            tuple_report: TUPLES
                .iter()
                .map(|t| TupleStatus {
                    id: t.id,
                    status: "hidden",
                    reason: "no_evidence",
                })
                .collect(),
        },
        EvidenceInput::CandidateProbe(tuple_id) => {
            let spec = TUPLES
                .iter()
                .find(|t| t.id == *tuple_id)
                .expect("known candidate tuple");
            let probe = json!({
                "sha256": format!("{:x}", Sha256::digest(format!("probe:{}:{}", spec.id, digests.release_id))),
                "recorded_at": "probe",
                "chromium": "probe",
                "page_origin": "probe",
                "preflight_ok": true,
                "access_control_allow_origin": "*",
                "generation_ok": true,
                "output_tokens_cap": 256,
                "fixture": true,
            });
            ResolvedProviders {
                bytes: None,
                manifest_section: json!({ "tuples": [tuple_json(spec, probe)] }),
                origins: vec![spec.origin.to_owned()],
                publishable: false,
                tuple_report: TUPLES
                    .iter()
                    .map(|t| TupleStatus {
                        id: t.id,
                        status: if t.id == *tuple_id { "enabled" } else { "hidden" },
                        reason: "candidate_probe",
                    })
                    .collect(),
            }
        }
        EvidenceInput::Publish(path) => {
            let bytes = fs::read(path).expect("read evidence");
            let doc: Value = serde_json::from_slice(&bytes).expect("valid evidence");
            let mut resolved = resolve_doc(&doc, digests, true);
            resolved.bytes = Some(bytes);
            resolved
        }
        EvidenceInput::Fixture(doc) => resolve_doc(doc, digests, false),
    }
}

fn assert_not_fixture_entry(entry: &Value, context: &str) {
    let fixture = entry.get("fixture").and_then(Value::as_bool);
    assert!(fixture.is_some(), "{context} missing boolean `fixture` field");
    assert_eq!(fixture, Some(false), "fixture evidence cannot be published");
}

fn resolve_doc(doc: &Value, digests: ReleaseDigests<'_>, publishing: bool) -> ResolvedProviders {
    assert_eq!(
        doc["schema"].as_str(),
        Some(EVIDENCE_SCHEMA),
        "unsupported provider evidence schema"
    );
    let entries = doc["entries"].as_array().expect("evidence entries array");
    if publishing {
        for entry in entries {
            assert_not_fixture_entry(entry, "evidence entry");
        }
    }
    let mut enabled = Vec::new();
    let mut origins = BTreeSet::new();
    let mut tuple_report = Vec::with_capacity(TUPLES.len());
    for spec in TUPLES {
        let mut matched = None;
        let mut hidden_reason = "tuple";
        for entry in entries.iter().filter(|e| e["tuple"].as_str() == Some(spec.id)) {
            match evaluate_evidence_entry(entry, spec, digests) {
                Ok(evidence) => {
                    matched = Some(evidence);
                    break;
                }
                Err(reason) => hidden_reason = reason,
            }
        }
        if let Some(evidence) = matched {
            if publishing {
                assert_not_fixture_entry(&evidence, "evidence entry");
            }
            enabled.push(tuple_json(spec, evidence));
            origins.insert(spec.origin.to_owned());
            tuple_report.push(TupleStatus {
                id: spec.id,
                status: "enabled",
                reason: "ok",
            });
        } else {
            tuple_report.push(TupleStatus {
                id: spec.id,
                status: "hidden",
                reason: hidden_reason,
            });
        }
    }
    if publishing {
        for status in &tuple_report {
            println!("provider tuple {}: {} ({})", status.id, status.status, status.reason);
        }
        assert!(
            !enabled.is_empty(),
            "VELME_PROVIDER_EVIDENCE is set but resolved zero enabled tuples (unset it to publish without providers): {:?}",
            tuple_report
                .iter()
                .map(|s| format!("{}={}:{}", s.id, s.status, s.reason))
                .collect::<Vec<_>>()
        );
    }
    ResolvedProviders {
        bytes: None,
        manifest_section: json!({ "tuples": enabled }),
        origins: origins.into_iter().collect(),
        publishable: publishing,
        tuple_report,
    }
}

/// Build a non-publishable fixture evidence document bound to the supplied digests (AC-SEC-21 gate only).
pub(crate) fn fixture_document(digests: ReleaseDigests<'_>, tuple_ids: &[&str]) -> Value {
    let entries: Vec<Value> = tuple_ids
        .iter()
        .map(|id| {
            let spec = TUPLES.iter().find(|t| t.id == *id).expect("known tuple");
            json!({
                "tuple": spec.id,
                "fixture": true,
                "page_origin": "http://127.0.0.1:0",
                "assets": {
                    "release_id": digests.release_id,
                    "glue": digests.glue,
                    "worker": digests.worker,
                    "controller": digests.controller,
                },
                "chromium": "156.0.8078.4",
                "recorded_at": "2026-12-15T00:00:00Z",
                "preflight": {
                    "ok": true,
                    "status": 200,
                    "origin": spec.origin,
                    "access_control_allow_origin": "*",
                },
                "generation": {
                    "ok": true,
                    "output_tokens_cap": 256,
                    "goal": "Double",
                    "artifact": "b3:0000000000000000000000000000000000000000000000000000000000000000",
                }
            })
        })
        .collect();
    json!({
        "schema": EVIDENCE_SCHEMA,
        "entries": entries,
    })
}

/// Verify a release manifest contains no fixture-marked provider evidence before publication.
pub(super) fn assert_publishable_manifest(manifest: &Value) {
    if let Some(tuples) = manifest["providers"]["tuples"].as_array() {
        for tuple in tuples {
            assert_not_fixture_entry(&tuple["evidence"], "manifest provider evidence");
        }
    }
}

/// Record candidate URLs and header names for keyless OPTIONS even when all tuples are hidden (R-REL-21).
pub(super) fn preflight_targets() -> Vec<Value> {
    TUPLES
        .iter()
        .map(|spec| {
            let mut headers: Vec<_> = spec.headers.iter().map(|(name, _)| *name).collect();
            headers.push(if spec.credential == "api_key" {
                "x-api-key"
            } else {
                assert_eq!(spec.credential, "bearer");
                "authorization"
            });
            headers.sort_unstable();
            json!({"url": spec.url, "headers": headers})
        })
        .collect()
}

const DAY_MS: i64 = 86_400_000;

// The collector writes UTC ISO timestamps with milliseconds. Also accept whole seconds.
fn recorded_ms(text: &str) -> Option<i64> {
    let (date, time) = text.strip_suffix('Z')?.split_once('T')?;
    let day = velme_builtins::Date::parse(date).ok()?.day_number();
    let (time, ms) = time.split_once('.').unwrap_or((time, "000"));
    let [hour, minute, second]: [&str; 3] = time.split(':').collect::<Vec<_>>().try_into().ok()?;
    let number = |s: &str, width: usize, limit: i64| {
        (s.len() == width && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse::<i64>().ok().filter(|n| *n < limit))?
    };
    Some(
        i64::from(day) * DAY_MS
            + number(hour, 2, 24)? * 3_600_000
            + number(minute, 2, 60)? * 60_000
            + number(second, 2, 60)? * 1000
            + number(ms, 3, 1000)?,
    )
}

/// Bind the exact staged bytes and check every published entry at the exchange gate (R-REL-21).
pub(super) fn check_publication(bytes: &[u8], manifest: &Value, now_ms: i64) {
    assert_eq!(
        manifest["sha256"][FILE],
        format!("{:x}", Sha256::digest(bytes)),
        "published evidence digest"
    );
    let doc: Value = serde_json::from_slice(bytes).expect("valid evidence");
    let entries = doc["entries"].as_array().expect("evidence entries");
    assert!(!entries.is_empty(), "empty evidence");
    for entry in entries {
        let recorded = entry["recorded_at"]
            .as_str()
            .and_then(recorded_ms)
            .expect("UTC evidence timestamp");
        assert!(
            (0..=30 * DAY_MS).contains(&(now_ms - recorded)),
            "stale or future evidence"
        );
    }
}

#[test]
fn evidence_expires_after_gate_before_exchange() {
    // P8e review 6. The last browser check consumes the remaining millisecond.
    let target = tempfile::tempdir().expect("publication root");
    let published = target.path().join("browser-release");
    std::fs::create_dir(&published).expect("previous publication");
    let now = std::cell::Cell::new(30 * DAY_MS);
    let gate = |generation: &std::path::Path| {
        let bytes = br#"{"entries":[{"recorded_at":"1970-01-01T00:00:00Z"}]}"#;
        let manifest = json!({"sha256":{(FILE):format!("{:x}", Sha256::digest(bytes))}});
        std::fs::create_dir(generation.join("site")).expect("site");
        std::fs::write(generation.join("site").join(FILE), bytes).expect("evidence");
        super::write(&generation.join("manifest.json"), &manifest);
        check_publication(bytes, &manifest, now.get());
        now.set(now.get() + 1);
    };
    let error = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        super::publish_at(target.path(), gate, || now.get());
    }))
    .expect_err("expired before exchange");
    assert_eq!(error.downcast_ref::<&str>(), Some(&"stale or future evidence"));
    assert!(published.read_dir().expect("previous publication").next().is_none());
}

#[test]
fn ac_rel_13_evidence_age_and_published_bytes() {
    let bytes = br#"{ "entries": [{"recorded_at":"2026-12-15T01:02:03.004Z"}] }
"#;
    let manifest = json!({"sha256":{(FILE):format!("{:x}", Sha256::digest(bytes))}});
    let recorded = recorded_ms("2026-12-15T01:02:03.004Z").unwrap();
    assert_eq!(recorded_ms("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(recorded_ms("2026-02-29T24:00:00Z"), None);
    for age in [29 * DAY_MS, 30 * DAY_MS] {
        check_publication(bytes, &manifest, recorded + age);
    }
    for age in [-1, 30 * DAY_MS + 1, 31 * DAY_MS] {
        assert!(std::panic::catch_unwind(|| check_publication(bytes, &manifest, recorded + age)).is_err());
    }
    assert!(std::panic::catch_unwind(|| check_publication(bytes.trim_ascii_end(), &manifest, recorded)).is_err());
}
