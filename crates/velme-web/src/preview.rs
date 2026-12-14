//! Browser dry-run preparation. No transport, credential resolver or recording (R-RUN-44).

use std::collections::BTreeMap;
use std::sync::Mutex;

use serde::Serialize;
use velme_builtins::Value;
use velme_builtins::effect::InvocationStep;
use velme_builtins::execution::{Error, Failure, HostBudget};
use velme_builtins::send::{self, Method};
use velme_runtime_core::files::StagedFile;
use velme_runtime_core::send::{Route, SendConfig, Substitution, operands};

use crate::HostTag;
use crate::admission::screen_send;

#[derive(Serialize)]
#[serde(untagged)]
enum Step {
    Binding(String),
    Index(usize),
}

fn invocation_bytes(path: &[InvocationStep]) -> usize {
    path.iter()
        .map(|step| {
            size_of::<Step>()
                + match step {
                    InvocationStep::Binding(name) => name.len(),
                    InvocationStep::Index(_) => 0,
                }
        })
        .sum()
}

fn invocation(path: &[InvocationStep]) -> Vec<Step> {
    path.iter()
        .map(|step| match step {
            InvocationStep::Binding(name) => Step::Binding(name.clone()),
            InvocationStep::Index(index) => Step::Index(*index),
        })
        .collect()
}

#[derive(Serialize)]
pub(super) struct DataAccess {
    invocation: Vec<Step>,
    ordinal: u64,
    operation: &'static str,
}

#[derive(Serialize)]
pub(super) struct Prepared {
    encounter_index: usize,
    invocation: Vec<Step>,
    ordinal: u64,
    mode: &'static str,
    label: String,
    method: Method,
    origin: String,
    template: String,
    substitutions: BTreeMap<String, Substitution>,
    public_path: String,
    private_route_verified: bool,
    media_type: Option<&'static str>,
    body_bytes: usize,
    body: Option<String>,
}

#[derive(Serialize)]
struct Write<'a> {
    action: &'static str,
    path: &'a str,
    bytes: usize,
}

#[derive(Serialize)]
pub(super) struct Preview<'a> {
    pub(super) requests: &'a [Prepared],
    pub(super) data_access: &'a [DataAccess],
    local_files_staged: bool,
    prepared_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    overflow: Option<&'static str>,
    pub(super) incomplete: bool,
    pub(super) truncated: bool,
    would_write: Vec<Write<'a>>,
}

impl<'a> Preview<'a> {
    pub(super) fn mark_overflow(&mut self) {
        self.truncated = true;
        self.overflow = Some(HostTag::BrowserResourceLimit.as_str());
    }

    pub(super) fn new(
        log: &'a PreviewLog,
        batch: &'a [StagedFile],
        incomplete: bool,
        local_files_staged: bool,
    ) -> Self {
        Self {
            requests: &log.requests,
            data_access: &log.accesses,
            local_files_staged,
            prepared_count: log.requests.len(),
            overflow: None,
            incomplete,
            truncated: false,
            would_write: batch
                .iter()
                .map(|(path, text)| Write {
                    action: "Would write",
                    path,
                    bytes: text.len(),
                })
                .collect(),
        }
    }
}

#[derive(Default)]
pub(super) struct PreviewLog {
    requests: Vec<Prepared>,
    accesses: Vec<DataAccess>,
}

#[derive(Default)]
pub(super) struct Requests(Mutex<PreviewLog>);

impl std::fmt::Debug for Requests {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Requests")
    }
}

impl Requests {
    pub(super) fn take(&self) -> Result<PreviewLog, HostTag> {
        Ok(std::mem::take(
            &mut *self.0.lock().map_err(|_| HostTag::BrowserResourceLimit)?,
        ))
    }

    pub(super) fn access(
        &self,
        host: &HostBudget,
        path: &[InvocationStep],
        ordinal: u64,
        operation: &'static str,
    ) -> Result<(), Failure> {
        if !host.reserve((4 * size_of::<DataAccess>() + invocation_bytes(path)) as u64) {
            return Err(Error::RunStopped.into());
        }
        self.0
            .lock()
            .map_err(|_| velme_builtins::Error::Internal)?
            .accesses
            .push(DataAccess {
                invocation: invocation(path),
                ordinal,
                operation,
            });
        Ok(())
    }

    pub(super) fn prepare(
        &self,
        config: &SendConfig,
        host: &HostBudget,
        path: &[InvocationStep],
        ordinal: u64,
        op: &str,
        args: &[Value],
    ) -> Result<Value, Failure> {
        let (label, method, route, body) = operands(op, args)?;
        let refuse = |reason| Error::out_of_scope(send::CAPABILITY, label, reason, None);
        let destination = screen_send(config, label).map_err(refuse)?;
        let Route::Public(public_path) = config.prepare_route(label, method, route)? else {
            return Err(refuse("private routes are unavailable in the browser").into());
        };
        let body_bytes = body.map_or(0, str::len);
        // Include vector growth and the decoded map of typed substitutions.
        let reserve = 4 * size_of::<Prepared>()
            + invocation_bytes(path)
            + label.len()
            + destination.origin().len()
            + destination.path().len()
            + public_path.len()
            + body_bytes
            + 4 * route.len()
            + 512 * destination.params().len();
        if !host.reserve(reserve as u64) {
            return Err(Error::RunStopped.into());
        }
        let immediate = op == send::REQUEST;
        let mut log = self.0.lock().map_err(|_| velme_builtins::Error::Internal)?;
        let encounter_index = log.requests.len();
        log.requests.push(Prepared {
            encounter_index,
            invocation: invocation(path),
            ordinal,
            mode: if immediate { "immediate" } else { "staged" },
            label: label.to_owned(),
            method,
            origin: destination.origin().to_owned(),
            template: destination.path().to_owned(),
            substitutions: destination.substitutions(route)?,
            public_path,
            private_route_verified: false,
            media_type: body.map(|_| {
                if op == send::NOTIFY {
                    "text/plain; charset=utf-8"
                } else {
                    "application/json"
                }
            }),
            body_bytes,
            body: body.map(str::to_owned),
        });
        if immediate {
            Err(Error::PreviewImmediate.into())
        } else {
            Ok(Value::Boolean(true))
        }
    }
}
