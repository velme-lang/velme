//! Evaluate approved outbound preparation without an outbound transport or publication.

use std::fmt::{self, Write as _};
use std::sync::{Arc, Mutex};

use serde::Serialize;
use velme_builtins::{
    Value,
    effect::{EffectHandler, EffectOutcome, InvocationStep, StopCheck},
    execution::{Error, Failure},
    send::{self, Method},
};
use velme_runtime::{FetchCredentials, GoalRun};

use crate::secrets::{SendBody, SendDisplay, SendHost};

pub struct Preview {
    host: SendHost,
    credentials: FetchCredentials,
    ordinary: Arc<dyn EffectHandler>,
    requests: Mutex<Vec<Request>>,
    accesses: Mutex<Vec<DataAccess>>,
}

impl Preview {
    pub fn new(host: SendHost, ordinary: Arc<dyn EffectHandler>) -> Self {
        Self {
            credentials: host.credentials(),
            host,
            ordinary,
            requests: Mutex::default(),
            accesses: Mutex::default(),
        }
    }

    pub fn report(&self, run: &GoalRun) -> Report {
        Report {
            requests: std::mem::take(&mut *self.requests.lock().unwrap_or_else(|e| e.into_inner())),
            data_access: std::mem::take(&mut *self.accesses.lock().unwrap_or_else(|e| e.into_inner())),
            incomplete: run.outcome.is_err(),
            local_files_staged: run.had_staged_files,
        }
    }

    fn invocation(&self, path: &[InvocationStep]) -> Vec<PathStep> {
        invocation(path, &self.credentials)
    }

    fn prepare(&self, path: &[InvocationStep], ordinal: u64, op: &str, args: &[Value]) -> Result<Value, Failure> {
        let (label, method, route, body) = decode_send(op, args)?;
        let display = self.host.prepare(label, method, route, body)?.display().clone();
        let immediate = op == send::REQUEST;
        let mut requests = self.requests.lock().unwrap_or_else(|e| e.into_inner());
        let encounter_index = requests.len();
        requests.push(Request {
            encounter_index,
            invocation: self.invocation(path),
            ordinal,
            mode: if immediate { "immediate" } else { "staged" },
            destination: display,
            media_type: body.map(SendBody::media_type),
            body_bytes: body.map_or(0, |body| body.as_str().len()),
            body: body.map(|body| body.as_str().to_owned()),
        });
        if immediate {
            Err(Error::PreviewImmediate.into())
        } else {
            Ok(Value::Boolean(true))
        }
    }
}

impl fmt::Debug for Preview {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Preview")
    }
}

impl EffectHandler for Preview {
    fn send_body_limit(&self) -> Option<u64> {
        self.host.body_limit()
    }

    fn perform_with_stop(
        &self,
        path: &[InvocationStep],
        ordinal: u64,
        op: &str,
        args: &[Value],
        stopped: &StopCheck<'_>,
    ) -> EffectOutcome {
        if send::is_operation(op) {
            let result = if stopped() {
                Err(Error::RunStopped.into())
            } else {
                self.prepare(path, ordinal, op, args)
            };
            EffectOutcome {
                result,
                retries: 0,
                proxied: false,
            }
        } else {
            let (answer, accessed) = self.ordinary.perform_with_access(path, ordinal, op, args, stopped);
            let operation = match op {
                "read_text" => Some("read_text"),
                "list_files" => Some("list_files"),
                "fetch_text" | "fetch" => Some("GET"),
                _ => None,
            };
            if let Some(operation) = operation.filter(|_| accessed) {
                // Transitive send runs are serial, so this is the scheduler's encounter order.
                self.accesses
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(DataAccess {
                        invocation: self.invocation(path),
                        ordinal,
                        operation,
                    });
            }
            answer
        }
    }
}

#[derive(Serialize)]
pub struct Report {
    pub requests: Vec<Request>,
    data_access: Vec<DataAccess>,
    pub incomplete: bool,
    pub local_files_staged: bool,
}

impl Report {
    pub fn render(&self, goal: &str) -> String {
        let mut shown = String::new();
        for access in &self.data_access {
            let invocation = invocation_name(goal, &access.invocation);
            let _ = writeln!(
                shown,
                "Preview {} ({invocation}, operation {})",
                access.operation, access.ordinal
            );
        }
        for request in &self.requests {
            let SendDisplay {
                label,
                method,
                origin,
                template,
                substitutions,
                public_path,
                ..
            } = &request.destination;
            let invocation = invocation_name(goal, &request.invocation);
            let _ = writeln!(
                shown,
                "Preview {} {} ({} {}, encounter {}, operation {})",
                method.as_str(),
                label,
                invocation,
                request.mode,
                request.encounter_index,
                request.ordinal
            );
            let _ = writeln!(shown, "  Origin {origin}, template {template}");
            for (name, substitution) in substitutions {
                let _ = writeln!(
                    shown,
                    "  {name} = {}",
                    serde_json::to_string(substitution).unwrap_or_default()
                );
            }
            if let Some(path) = public_path {
                let _ = writeln!(shown, "  Path {path}");
            } else {
                shown.push_str("  Private route verified\n");
            }
            if let (Some(media_type), Some(body)) = (request.media_type, &request.body) {
                let _ = writeln!(shown, "  {media_type}, {} bytes", request.body_bytes);
                let _ = writeln!(shown, "  | \"{}\"", body.escape_debug());
            } else {
                shown.push_str("  No body\n");
            }
        }
        if !self.requests.is_empty() || self.local_files_staged {
            let _ = writeln!(
                shown,
                "Preview local files staged: {}",
                if self.local_files_staged { "yes" } else { "no" }
            );
        }
        shown
    }
}

pub fn invocation(path: &[InvocationStep], credentials: &FetchCredentials) -> Vec<PathStep> {
    path.iter()
        .map(|step| match step {
            InvocationStep::Binding(name) => PathStep::Binding(credentials.redact(name).into_owned()),
            InvocationStep::Index(index) => PathStep::Index(*index),
        })
        .collect()
}

pub fn decode_send<'a>(
    op: &str,
    args: &'a [Value],
) -> Result<(&'a str, Method, &'a str, Option<SendBody<'a>>), Failure> {
    let internal = || Error::Builtin(velme_builtins::Error::Internal);
    let args = args
        .iter()
        .map(|value| match value {
            Value::Text(text) => Ok(text.as_ref()),
            _ => Err(internal()),
        })
        .collect::<Result<Vec<_>, _>>()?;
    let (label, method, route, body) = match (op, args.as_slice()) {
        (send::REQUEST, [label, method, route, body]) => {
            let method = Method::parse(method).ok_or_else(internal)?;
            (
                *label,
                method,
                *route,
                (method != Method::Delete).then_some(SendBody::Json(body)),
            )
        }
        (send::POST_JSON, [label, route, body]) => (*label, Method::Post, *route, Some(SendBody::Json(body))),
        (send::NOTIFY, [label, route, body]) => (*label, Method::Post, *route, Some(SendBody::Text(body))),
        (send::PUT_JSON, [label, route, body]) => (*label, Method::Put, *route, Some(SendBody::Json(body))),
        (send::PATCH_JSON, [label, route, body]) => (*label, Method::Patch, *route, Some(SendBody::Json(body))),
        (send::DELETE, [label, route]) => (*label, Method::Delete, *route, None),
        _ => return Err(internal().into()),
    };
    Ok((label, method, route, body))
}

pub fn invocation_name(goal: &str, steps: &[PathStep]) -> String {
    let mut path = goal.to_owned();
    for step in steps {
        match step {
            PathStep::Binding(name) => {
                let _ = write!(path, ".{name}");
            }
            PathStep::Index(index) => {
                let _ = write!(path, "[{index}]");
            }
        }
    }
    path
}

#[derive(Serialize)]
#[serde(untagged)]
pub enum PathStep {
    Binding(String),
    Index(usize),
}

#[derive(Serialize)]
struct DataAccess {
    invocation: Vec<PathStep>,
    ordinal: u64,
    operation: &'static str,
}

#[derive(Serialize)]
pub struct Request {
    encounter_index: usize,
    invocation: Vec<PathStep>,
    ordinal: u64,
    mode: &'static str,
    #[serde(flatten)]
    destination: SendDisplay,
    media_type: Option<&'static str>,
    body_bytes: usize,
    body: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cap_renderer_keeps_distinct_indices_and_complete_escape_heavy_bodies() {
        let body = "café\n\r\t\"\\\u{1b}".repeat(4);
        let requests = (0..send::MAX_OPS as usize)
            .map(|encounter_index| Request {
                encounter_index,
                invocation: vec![PathStep::Binding("«redacted»".into())],
                ordinal: 0,
                mode: "staged",
                destination: SendDisplay {
                    label: "events".into(),
                    method: Method::Post,
                    origin: "https://api.example".into(),
                    template: "/events".into(),
                    substitutions: Default::default(),
                    public_path: Some("/events".into()),
                    private_route_verified: false,
                },
                media_type: Some("text/plain; charset=utf-8"),
                body_bytes: body.len(),
                body: Some(body.clone()),
            })
            .collect();
        let report = Report {
            requests,
            data_access: Vec::new(),
            incomplete: false,
            local_files_staged: true,
        };
        let human = report.render("G");
        let requests = human.lines().filter(|line| line.starts_with("Preview POST"));
        assert_eq!(requests.clone().count(), send::MAX_OPS as usize);
        for (index, line) in requests.enumerate() {
            assert!(line.ends_with(&format!("encounter {index}, operation 0)")), "{line}");
        }
        let body_line = format!("  | \"{}\"", body.escape_debug());
        assert_eq!(
            human.lines().filter(|line| *line == body_line).count(),
            send::MAX_OPS as usize
        );

        let report = serde_json::to_value(report).expect("report");
        let requests = report["requests"].as_array().expect("requests");
        assert_eq!(requests.len(), send::MAX_OPS as usize);
        for (index, request) in requests.iter().enumerate() {
            assert_eq!(request["encounter_index"], index);
            assert_eq!(request["invocation"], json!(["«redacted»"]));
            assert_eq!(request["body_bytes"], body.len());
            assert_eq!(request["body"], body);
        }
    }
}
