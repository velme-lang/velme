//! Prepared outbound requests. Only this module holds the exact wire URL.

use std::{borrow::Cow, collections::BTreeMap};

use serde::Serialize;

use velme_builtins::{
    execution::Error,
    send::{self, CAPABILITY, Method},
};
use velme_runtime::{
    FetchCredentials, ProjectConfig,
    send::{Param, Placement, Route},
};

use super::{OutboundSnapshot, SendHost};

pub(super) fn screening(project: &ProjectConfig, snapshot: &OutboundSnapshot) -> Option<FetchCredentials> {
    let mut additional: Vec<_> = snapshot.original.clone().into_iter().collect();
    for (label, url) in &snapshot.send {
        let destination = project.send.destinations.get(label)?;
        if !destination
            .binding()
            .is_some_and(|binding| binding.placement == Placement::Url)
        {
            continue;
        }
        let (prefix, _) = destination.path().rsplit_once('/')?;
        let suffix = url
            .strip_prefix(destination.origin())?
            .strip_prefix(prefix)?
            .strip_prefix('/')?;
        additional.extend(
            std::iter::once(url.as_str())
                .chain(std::iter::once(suffix))
                .chain(suffix.split('/'))
                .map(|spelling| ("private-route".to_owned(), spelling.to_owned())),
        );
    }
    snapshot
        .fetch
        .clone()
        .unwrap_or_else(|| FetchCredentials::new(BTreeMap::new(), BTreeMap::new()))
        .with_mixed_screening(additional)
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct SendDisplay {
    pub label: String,
    pub method: Method,
    pub origin: String,
    pub template: String,
    pub substitutions: BTreeMap<String, Substitution>,
    pub public_path: Option<String>,
    pub private_route_verified: bool,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Substitution {
    kind: Param,
    value: serde_json::Value,
}

#[derive(Clone, Copy)]
pub enum SendBody<'a> {
    Json(&'a str),
    Text(&'a str),
}

impl<'a> SendBody<'a> {
    pub fn as_str(self) -> &'a str {
        match self {
            Self::Json(text) | Self::Text(text) => text,
        }
    }

    pub fn media_type(self) -> &'static str {
        match self {
            Self::Json(_) => "application/json",
            Self::Text(_) => "text/plain; charset=utf-8",
        }
    }
}

pub struct PreparedSend<'a> {
    display: SendDisplay,
    #[allow(dead_code, reason = "live dispatch is a later slice")]
    wire_url: Cow<'a, str>,
}

impl PreparedSend<'_> {
    pub fn display(self) -> SendDisplay {
        self.display
    }
}

impl SendHost {
    pub fn prepare(
        &self,
        label: &str,
        method: Method,
        path_args: &str,
        body: Option<SendBody<'_>>,
    ) -> Result<PreparedSend<'_>, Error> {
        let config = &self.approval.project().send;
        let matched = |text: &str| self.screening.contains_in(text);
        let sensitive = || {
            Error::out_of_scope(
                CAPABILITY,
                "send operands",
                "the request contains sensitive material",
                None,
            )
        };
        let route = config.prepare_route(label, method, path_args);
        if [label, path_args].into_iter().any(matched) {
            return Err(sensitive());
        }
        if let Some(body) = body {
            let mut contains_sensitive = matched(body.as_str());
            if !contains_sensitive
                && let SendBody::Json(json) = body
                && !send::visit_json_strings(json, |text| contains_sensitive |= matched(text))
            {
                return Err(Error::Builtin(velme_builtins::Error::Internal));
            }
            if contains_sensitive {
                return Err(Error::out_of_scope(
                    CAPABILITY,
                    "send operands",
                    "the request contains sensitive material",
                    Some("Remove the sensitive value from the body.".to_owned()),
                ));
            }
        }
        let route = route?;
        let destination = config
            .destinations
            .get(label)
            .ok_or_else(|| Error::out_of_scope(CAPABILITY, "destination", "the label is not granted", None))?;
        let read_args: BTreeMap<String, serde_json::Value> =
            serde_json::from_str(path_args).map_err(|_| Error::Builtin(velme_builtins::Error::Internal))?;
        let substitutions = read_args
            .into_iter()
            .map(|(name, value)| {
                let kind = *destination
                    .params()
                    .get(&name)
                    .ok_or(Error::Builtin(velme_builtins::Error::Internal))?;
                Ok((name, Substitution { kind, value }))
            })
            .collect::<Result<BTreeMap<_, _>, Error>>()?;
        let origin = destination.origin();
        let template = destination.path();
        if [origin, template, &format!("{origin}{template}")]
            .into_iter()
            .any(matched)
            || substitutions
                .iter()
                .any(|(name, arg)| matched(name) || arg.value.as_str().is_some_and(matched))
        {
            return Err(sensitive());
        }
        let (wire_url, public_path) = match route {
            Route::Public(path) => {
                let url = format!("{origin}{path}");
                if matched(&path) || matched(&url) {
                    return Err(sensitive());
                }
                (Cow::Owned(url), Some(path))
            }
            Route::Private => {
                let url =
                    self.snapshot.send.get(label).map(String::as_str).ok_or_else(|| {
                        Error::out_of_scope(CAPABILITY, label, "the private route is unavailable", None)
                    })?;
                (Cow::Borrowed(url), None)
            }
        };
        let display = SendDisplay {
            label: label.to_owned(),
            method,
            origin: destination.origin().to_owned(),
            template: destination.path().to_owned(),
            substitutions,
            private_route_verified: public_path.is_none(),
            public_path,
        };
        Ok(PreparedSend { display, wire_url })
    }
}

#[cfg(all(test, unix))]
#[test]
fn verified_host_binds_transport_and_consent_to_one_snapshot_and_hides_private_url_from_display() {
    use std::cell::Cell;
    use std::path::PathBuf;

    use velme_runtime::ProjectConfig;

    use crate::approval::{self, SavedApproval};

    struct Scratch(PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let path = std::env::temp_dir()
        .canonicalize()
        .expect("canonical temporary directory")
        .join(format!("velme-send-host-{}", std::process::id()));
    std::fs::create_dir(&path).expect("scratch directory");
    let scratch = Scratch(path);
    let project_root = scratch.0.join("project");
    std::fs::create_dir(&project_root).expect("project directory");
    let store = scratch.0.join("user/approvals.toml");
    let config = ProjectConfig::parse(
        r#"[effects.send]
alerts = { origin = "https://hooks.example.net", path = "/hooks/{secret_path}", methods = ["POST", "PUT"], secret = "hook", as = "url" }
events = { origin = "https://api.example.net", path = "/events/{id}", params = { id = "uint" }, methods = ["POST", "DELETE"] }
"#,
        "velme.toml",
    )
    .expect("project");
    let original = "HTTPS://HOOKS.EXAMPLE.NET:443/hooks/private-test";
    let canonical = "https://hooks.example.net/hooks/private-test";
    let routes = BTreeMap::from([("alerts".into(), canonical.into())]);
    let pairs = approval::select_pairs(&["alerts:POST".into()], &config).expect("opt-in");
    approval::save(&store, &project_root, &config, pairs, &routes).expect("save approval");
    let approved = || {
        let Some(SavedApproval::Send(approval)) = approval::approved(&store, &project_root, &config).expect("store")
        else {
            panic!("send should have approval");
        };
        approval
    };

    let value = Cell::new(original);
    let count = Cell::new(0);
    let env = |name: &str| {
        assert_eq!(name, "VELME_SECRET_HOOK");
        count.set(count.get() + 1);
        Some(value.get().into())
    };
    let host = SendHost::preflight(approved(), false, None, env)
        .expect("credentials")
        .expect("matching pin");
    value.set("https://hooks.example.net/hooks/rotated");
    assert!(host.is_unattended("alerts", Method::Post));
    assert!(!host.is_unattended("alerts", Method::Put));
    assert!(!host.is_unattended("events", Method::Post));
    let request = host
        .prepare("alerts", Method::Post, "{}", Some(SendBody::Json("{}")))
        .expect("prepare from pinned snapshot");
    assert_eq!(request.wire_url, canonical);
    let display = request.display();
    assert_eq!(display.origin, "https://hooks.example.net");
    assert_eq!(display.template, "/hooks/{secret_path}");
    assert!(display.private_route_verified);
    assert!(!format!("{display:?}").contains("private-test"));

    for body in [original, canonical, "private-test", "%70rivate-test"] {
        let Err(Error::EffectOutOfScope(failure)) =
            host.prepare("alerts", Method::Post, "{}", Some(SendBody::Text(body)))
        else {
            panic!("preview accepted sensitive material");
        };
        assert_eq!(failure.reason, "the request contains sensitive material");
        assert_eq!(failure.at.target, "send operands");
    }

    #[derive(Debug)]
    struct TrapTransport;

    impl velme_builtins::effect::EffectHandler for TrapTransport {
        fn perform_with_stop(
            &self,
            _: &[velme_builtins::effect::InvocationStep],
            _: u64,
            _: &str,
            _: &[velme_builtins::Value],
            _: &velme_builtins::effect::StopCheck<'_>,
        ) -> velme_builtins::effect::EffectOutcome {
            panic!("preview dispatched an outbound request");
        }
    }

    let public = host
        .prepare("events", Method::Post, r#"{"id":3}"#, Some(SendBody::Json("{}")))
        .expect("public route");
    assert_eq!(public.wire_url, "https://api.example.net/events/3");
    assert_eq!(public.display().public_path.as_deref(), Some("/events/3"));

    // The screening inputs retain the original spelling while pinning and transport use the canonical URL.
    assert_eq!(host.snapshot.original["hook"], original);
    assert_eq!(host.snapshot.send["alerts"], canonical);
    assert_eq!(count.get(), 1);
    use velme_builtins::{Value, effect::EffectHandler};
    let preview = crate::preview::Preview::new(host, std::sync::Arc::new(TrapTransport));
    assert_eq!(
        preview.perform(
            &[],
            0,
            "notify",
            &[Value::text("alerts"), Value::text("{}"), Value::text("hello")]
        ),
        Ok(Value::Boolean(true))
    );
    assert_eq!(
        preview.perform(&[], 1, "delete", &[Value::text("events"), Value::text(r#"{"id":3}"#)]),
        Ok(Value::Boolean(true))
    );
    let immediate = preview.perform(
        &[],
        2,
        "request",
        &[
            Value::text("alerts"),
            Value::text("POST"),
            Value::text("{}"),
            Value::text("{}"),
        ],
    );
    assert!(matches!(
        immediate.expect_err("no immediate response").error,
        Error::PreviewImmediate
    ));
    assert!(
        SendHost::preflight(approved(), false, None, env)
            .expect("credentials")
            .is_none()
    );
}
