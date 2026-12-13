//! Checked outbound grants and preparation, with DNS answers supplied by the tests.
#![allow(clippy::expect_used)]

use std::net::IpAddr;

use velme_builtins::{execution::Failure, send::Method};
use velme_runtime::{
    ProjectConfig, UserConfig,
    send::{Route, vet_addresses},
};

fn config(text: &str) -> ProjectConfig {
    ProjectConfig::parse(text, "velme.toml").expect("valid send grant")
}

fn route(origin: &str, path: &str, fields: &str) -> String {
    format!("[effects.send.target]\norigin = {origin:?}\npath = {path:?}\n{fields}")
}

fn rejects(text: &str) {
    assert_eq!(
        ProjectConfig::parse(text, "velme.toml").expect_err(text).code.as_str(),
        "VL0902",
        "{text}"
    );
}

const ORIGIN: &str = "https://api.example.net";

#[test]
fn ac_sec_19_send_route_and_path_injection() {
    for bad in [
        "http://api.example.net",
        "HTTPS://api.example.net",
        "https://API.example.net",
        "https://api.example.net:443",
        "https://127.0.0.1",
        "https://2130706433",
        "https://0x7f000001",
        "https://[::1]",
        "https://api.example.net.",
        "https://user@api.example.net",
        "https://*.example.net",
        "https://api.example.net?",
        "https://api.example.net#",
        "https://api.example.net/",
        "https://api.éxample.net",
        "https://-api.example.net",
        "https://api-.example.net",
        "https://api..example.net",
    ] {
        rejects(&route(bad, "/items", ""));
    }
    // Literal path injection must fail on the segment itself, with no unused parameters.
    let literal = "nonempty unreserved ASCII path segments other than . and ..";
    let placeholder = "at most 16 unique whole-segment placeholders with lowercase labels";
    for (bad, params, reason) in [
        ("/", "{}", literal),
        ("items", "{}", "an absolute path template"),
        ("/items/", "{}", literal),
        ("/items//x", "{}", literal),
        ("/items/.", "{}", literal),
        ("/items/..", "{}", literal),
        ("/items/%2F", "{}", literal),
        ("/items/a?b", "{}", literal),
        ("/items/a#b", "{}", literal),
        ("/items/a@b", "{}", literal),
        ("/items/a\\b", "{}", literal),
        ("/items/a\tb", "{}", literal),
        ("/items/é", "{}", literal),
        ("/items/{id}.json", "{}", literal),
        ("/items/{ID}", "{ ID = 'uint' }", placeholder),
        ("/items/{id}/{id}", "{ id = 'uint' }", placeholder),
        (
            "/items/{secret_path}",
            "{}",
            "a public template without the reserved {secret_path}",
        ),
    ] {
        let text = route(ORIGIN, bad, &format!("params = {params}"));
        let error = ProjectConfig::parse(&text, "velme.toml").expect_err(&text);
        assert_eq!(error.code.as_str(), "VL0902", "{text}");
        assert!(
            error.message.contains(reason),
            "expected {reason:?} for {bad:?}: {error:?}"
        );
    }
    for bad in [
        "params = {}",
        "params = { other = 'uint' }",
        "params = { id = 'string' }",
        "params = { id = 'uint', other = 'text' }",
    ] {
        rejects(&route(ORIGIN, "/items/{id}", bad));
    }

    let grant = config(&route(
        ORIGIN,
        "/items/{id}/{name}",
        "params = { id = 'uint', name = 'text' }\nmethods = ['PUT']",
    ));
    let prepare = |args: &str| grant.send.prepare_route("target", Method::Put, args);
    assert_eq!(
        prepare(r#"{"name":"a-Z_~. café","id":9007199254740991}"#).expect("wire URL"),
        Route::Public("/items/9007199254740991/a-Z_~.%20caf%C3%A9".into())
    );
    assert_eq!(
        prepare(r#"{"id":0,"na\u006de":"x"}"#).expect("decoded field name"),
        Route::Public("/items/0/x".into())
    );
    for value in [
        "/", "%2F", "\\", ".", "..", "?", "#", "@", ":", "[", "]", "!", "$", "&", "'", "(", ")", "*", "+", ",", ";",
        "=", "\n", "\u{7f}", "\u{85}", "",
    ] {
        assert!(
            prepare(&serde_json::json!({"id":7,"name":value}).to_string()).is_err(),
            "{value:?}"
        );
    }
    for id in [
        "-0",
        "-1",
        "01",
        "+1",
        "1e0",
        "1.0",
        "9007199254740992",
        "true",
        "\"7\"",
    ] {
        assert!(prepare(&format!(r#"{{"id":{id},"name":"x"}}"#)).is_err(), "{id}");
    }
    for args in [
        r#"{"id":7,"\u0069d":8,"name":"x"}"#,
        r#"{"id":7}"#,
        r#"{"id":7,"name":"x","extra":"x"}"#,
        r#"{"id":7,"name":17}"#,
        "[]",
        "{}",
    ] {
        assert_eq!(Failure::from(prepare(args).expect_err(args)).code().as_str(), "VL0803");
    }
    assert!(prepare(&serde_json::json!({"id":7,"name":"é".repeat(128)}).to_string()).is_ok());
    assert!(prepare(&serde_json::json!({"id":7,"name":"é".repeat(129)}).to_string()).is_err());
    let base = r#"{"id":7,"name":"x"}"#;
    assert!(prepare(&format!("{base}{}", " ".repeat(4096 - base.len()))).is_ok());
    assert!(prepare(&format!("{base}{}", " ".repeat(4097 - base.len()))).is_err());
    let path = format!("/{}", "a".repeat(2048 - ORIGIN.len() - 1));
    let grant = config(&route(ORIGIN, &path, "methods = ['PUT']"));
    assert_eq!(
        grant
            .send
            .prepare_route("target", Method::Put, "{}")
            .expect("2048 bytes"),
        Route::Public(path.clone())
    );
    let grant = config(&route(ORIGIN, &format!("{path}a"), "methods = ['PUT']"));
    assert!(grant.send.prepare_route("target", Method::Put, "{}").is_err());
    assert!(grant.send.prepare_route("other", Method::Put, "{}").is_err());
    assert!(grant.send.prepare_route("target", Method::Post, "{}").is_err());
}

#[test]
fn send_grant_shapes_and_private_routes() {
    for bad in [
        "methods = ['GET']",
        "methods = ['post']",
        "methods = ['POST', 'POST']",
        "other = true",
        "unattended = ['POST']",
        "secret = 'key'",
        "as = 'bearer'",
        "secret = 'Key'\nas = 'bearer'",
        "secret = 'key'\nas = 'query:key'",
        "secret = 'key'\nas = 'header:a b'",
        "secret = 'key'\nas = 'header:Host'",
        "secret = 'key'\nas = 'header:Content-Type'",
        "secret = 'key'\nas = 'header:iDEmpotency-KEY'",
    ] {
        rejects(&route(ORIGIN, "/items", bad));
    }
    config(&route(ORIGIN, "/items", "secret = 'key'\nas = 'header:Authorization'"));
    for methods in ["", "methods = []"] {
        let grant = config(&route(ORIGIN, "/items", methods));
        assert!(
            grant
                .send
                .destinations
                .get("target")
                .expect("route")
                .methods()
                .is_empty()
        );
    }
    let grants = ["a", "b"].map(|label| route(ORIGIN, "/items", "").replace("target", label));
    rejects(&grants.join("\n"));
    let [grant, _] = grants;
    rejects(&format!("{grant}\n{grant}"));
    rejects(&grant.replace("effects.send.a]", "effects.send.A]"));
    let destinations = |n| {
        (0..n)
            .map(|i| route(ORIGIN, &format!("/item{i}"), "").replace("target", &format!("a{i}")))
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert_eq!(config(&destinations(32)).send.destinations.len(), 32);
    rejects(&destinations(33));
    let placeholders = |n| {
        let path = (0..n).map(|i| format!("/{{p{i}}}")).collect::<String>();
        let fields = (0..n).map(|i| format!("p{i} = 'uint'")).collect::<Vec<_>>().join(", ");
        route(ORIGIN, &path, &format!("params = {{ {fields} }}"))
    };
    assert_eq!(
        config(&placeholders(16))
            .send
            .destinations
            .values()
            .next()
            .expect("route")
            .params()
            .len(),
        16
    );
    rejects(&placeholders(17));

    let binding = "secret = 'hook'\nas = 'url'\nmethods = ['POST']";
    for path in [
        "/{secret_path}",
        "/items",
        "/items/{id}/{secret_path}",
        "/items/{secret_path}/x",
    ] {
        rejects(&route(ORIGIN, path, binding));
    }
    rejects(&route(
        ORIGIN,
        "/items/{secret_path}",
        &format!("{binding}\nparams = {{ secret_path = 'text' }}"),
    ));
    let grant = config(&route(ORIGIN, "/items/{secret_path}", binding));
    let destination = grant.send.destinations.get("target").expect("route");
    assert_eq!(
        destination
            .canonical_private_url("HTTPS://API.EXAMPLE.NET:443/items/a/b")
            .as_deref(),
        Some("https://api.example.net/items/a/b")
    );
    let prepare = |args| grant.send.prepare_route("target", Method::Post, args);
    assert_eq!(prepare("{}").expect("opaque route marker"), Route::Private);
    assert!(prepare(r#"{"secret_path":"a"}"#).is_err());
    for bad in [
        "http://api.example.net/items/a",
        "https://other.example.net/items/a",
        "https://u@api.example.net/items/a",
        "https://api.example.net:444/items/a",
        "https://api.example.net/itemsX/a",
        "https://api.example.net/items",
        "https://api.example.net/items/",
        "https://api.example.net/items/a//b",
        "https://api.example.net/items/..",
        "https://api.example.net/items/a%2Fb",
        "https://api.example.net/items/a?x",
        "https://api.example.net/items/a#x",
    ] {
        assert!(destination.canonical_private_url(bad).is_none(), "{bad}");
    }
    assert!(
        destination
            .canonical_private_url(&format!("{ORIGIN}/items{}", "/a".repeat(16)))
            .is_some()
    );
    assert!(
        destination
            .canonical_private_url(&format!("{ORIGIN}/items{}", "/a".repeat(17)))
            .is_none()
    );
}

#[test]
fn send_limits_and_user_ceiling() {
    let grant = route(ORIGIN, "/items", "");
    let defaults = config(&grant);
    for (key, default, minimum, min_value, ceiling, max_value, over) in [
        ("send_max_ops", 10, "1", 1, "500", 500, "501"),
        ("send_unattended_max_ops", 10, "1", 1, "500", 500, "501"),
        ("send_max_bytes", 16384, "'1 B'", 1, "'64 KiB'", 65536, "65537"),
        ("send_max_response_bytes", 16384, "'1 B'", 1, "'64 KiB'", 65536, "65537"),
        ("send_timeout", 5000, "'1ms'", 1, "30", 30000, "'30001ms'"),
        ("send_max_wait", 30000, "'1ms'", 1, "120", 120000, "'120001ms'"),
    ] {
        let limits = |value| format!("[effects.limits]\n{key} = {value}\n");
        assert_eq!(defaults.send.limits.get(key), Some(&default));
        assert_eq!(
            config(&format!("{grant}\n{}", limits(minimum))).send.limits.get(key),
            Some(&min_value)
        );
        assert_eq!(
            config(&format!("{grant}\n{}", limits(ceiling))).send.limits.get(key),
            Some(&max_value)
        );
        rejects(&format!("{grant}\n{}", limits(over)));
        rejects(&format!("{grant}\n{}", limits("0")));
        rejects(&limits(minimum));
        rejects(&format!("[effects.send]\n{}", limits(minimum)));
    }
    let user = |text| UserConfig::parse(text, "config.toml");
    assert_eq!(user("").expect("config").send_allowed_origins, None);
    assert_eq!(
        user("[send]\nallowed_origins = []")
            .expect("config")
            .send_allowed_origins,
        Some(vec![])
    );
    assert!(user("[send]\nallowed_origins = ['https://api.example.net']").is_ok());
    assert!(user("[send]\nallowed_origins = ['https://api.example.net:443']").is_err());
    rejects("[send]\nallowed_origins = []");
}

#[test]
fn ac_sec_20_send_dns_floor() {
    let ip = |text: &str| text.parse::<IpAddr>().expect("test address");
    let public = ip("8.8.8.8");
    let public_v6 = ip("2606:4700:4700::1111");
    let vet = |answers: &[IpAddr]| vet_addresses("api.example.net", answers);
    assert_eq!(vet(&[public_v6, public]), Ok(public_v6));
    assert_eq!(vet(&[public; 32]), Ok(public));
    assert!(vet(&[]).is_err());
    assert!(vet(&[public; 33]).is_err());
    for bad in [
        "0.0.0.0",
        "10.0.0.1",
        "127.0.0.1",
        "169.254.0.1",
        "169.254.169.254",
        "100.64.0.1",
        "100.127.255.254",
        "172.16.0.1",
        "192.168.0.1",
        "192.0.0.1",
        "192.0.2.1",
        "198.18.0.1",
        "224.0.0.1",
        "240.0.0.1",
        "255.255.255.255",
        "::",
        "::1",
        "fe80::1",
        "ff02::1",
        "fd00:ec2::254",
        "::ffff:8.8.8.8",
        "::8.8.8.8",
        "64:ff9b::808:808",
        "64:ff9b:1::808:808",
        "2002:0808:0808::",
        "2001:0:4136:e378:8000:63bf:3fff:fdd2",
        "2606::5efe:808:808",
        "2001:db8::1",
    ] {
        assert_eq!(
            Failure::from(vet(&[public, ip(bad)]).expect_err(bad)).code().as_str(),
            "VL0803"
        );
    }
    for name in ["metadata", "metadata.google.internal", "metadata.goog"] {
        assert!(vet_addresses(name, &[public]).is_err());
        let grant = config(&route(&format!("https://{name}"), "/items", "methods = ['POST']"));
        assert!(grant.send.prepare_route("target", Method::Post, "{}").is_err());
    }
}
