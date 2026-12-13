//! Prepared outbound requests. Only this module holds the exact wire URL.

use std::borrow::Cow;

use velme_builtins::{
    execution::Error,
    send::{CAPABILITY, Method},
};
use velme_runtime::send::Route;

use super::SendHost;

#[derive(Debug, PartialEq, Eq)]
pub struct SendDisplay<'a> {
    pub label: &'a str,
    pub method: Method,
    pub origin: &'a str,
    pub template: &'a str,
    pub private_route_verified: bool,
}

pub struct PreparedSend<'a> {
    display: SendDisplay<'a>,
    wire_url: Cow<'a, str>,
}

impl PreparedSend<'_> {
    pub fn display(&self) -> &SendDisplay<'_> {
        &self.display
    }
}

impl SendHost {
    pub fn prepare(&self, label: &str, method: Method, path_args: &str) -> Result<PreparedSend<'_>, Error> {
        let config = &self.approval.project().send;
        let route = config.prepare_route(label, method, path_args)?;
        let (label, destination) = config
            .destinations
            .get_key_value(label)
            .ok_or_else(|| Error::out_of_scope(CAPABILITY, "destination", "the label is not granted", None))?;
        let private_route_verified = route == Route::Private;
        let wire_url =
            match route {
                Route::Public(path) => Cow::Owned(format!("{}{path}", destination.origin())),
                Route::Private => {
                    Cow::Borrowed(self.snapshot.send.get(label).map(String::as_str).ok_or_else(|| {
                        Error::out_of_scope(CAPABILITY, label, "the private route is unavailable", None)
                    })?)
                }
            };
        let display = SendDisplay {
            label,
            method,
            origin: destination.origin(),
            template: destination.path(),
            private_route_verified,
        };
        Ok(PreparedSend { display, wire_url })
    }
}

#[cfg(all(test, unix))]
#[test]
fn verified_host_binds_transport_and_consent_to_one_snapshot_and_hides_private_url_from_display() {
    use std::cell::Cell;
    use std::collections::BTreeMap;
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
events = { origin = "https://api.example.net", path = "/events/{id}", params = { id = "uint" }, methods = ["POST"] }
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
        .prepare("alerts", Method::Post, "{}")
        .expect("prepare from pinned snapshot");
    assert_eq!(request.wire_url, canonical);
    assert_eq!(request.display().origin, "https://hooks.example.net");
    assert_eq!(request.display().template, "/hooks/{secret_path}");
    assert!(request.display().private_route_verified);
    assert!(!format!("{:?}", request.display()).contains("private-test"));
    let public = host
        .prepare("events", Method::Post, r#"{"id":3}"#)
        .expect("public route");
    assert_eq!(public.wire_url, "https://api.example.net/events/3");
    assert!(!public.display().private_route_verified);

    // The screening inputs retain the original spelling while pinning and transport use the canonical URL.
    assert_eq!(host.snapshot.original["hook"], original);
    assert_eq!(host.snapshot.send["alerts"], canonical);
    assert_eq!(count.get(), 1);
    assert!(
        SendHost::preflight(approved(), false, None, env)
            .expect("credentials")
            .is_none()
    );
}
