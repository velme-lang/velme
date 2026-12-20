use std::fmt::Write as _;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};

use serde_json::json;
use velme_builtins::effect::{EffectHandler, EffectOutcome};

use super::*;
use crate::{ProjectConfig, ProxyEnvironment, RealEffectHandler};

const OK: &str = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";

#[test]
fn mixed_query_fetch_screens_fragment_location_against_wire_url() {
    let (_, snapshot) = configured(&[("dev.localhost", "query:token", "FixtureKey")]);
    let snapshot = snapshot.with_mixed_screening([]).expect("matcher");
    let url = "https://dev.localhost/data?public=yes";
    let uri = url.parse().expect("fixture URI");
    let credential = super::Credential::for_initial_url(&snapshot, &uri).expect("query binding");
    let wire =
        super::WireRequest::build(url, uri.clone(), Some(&credential), Some(&snapshot)).expect("query attachment");
    let guard = super::response_guard(url, &uri, &wire, Some(credential.value), Some(&snapshot))
        .expect("guard URI")
        .expect("mixed guard");
    let header = |location| format!("HTTP/1.1 302 Found\r\nLocation: {location}\r\n\r\n");
    assert!(
        guard.reflected_in(header("#next").as_bytes()),
        "fragment retains the attached query"
    );
    assert!(
        !guard.reflected_in(header("?public=next").as_bytes()),
        "replacement query discards the attachment"
    );
}

#[test]
fn mixed_get_screens_private_route_spellings_before_returning_data() {
    let (listener, port) = listen();
    let host = format!("localhost:{port}");
    let (mut grants, snapshot) = configured(&[(&host, "bearer", "FetchKey")]);
    grants.config.limits.insert("fetch_retries".into(), 0);
    let snapshot = snapshot
        .with_mixed_screening([("private-route".into(), "q7".into())])
        .expect("matcher");
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gzip.write_all(b"body %71%37").expect("fixture body");
    let gzip = gzip.finish().expect("gzip fixture");
    let mut compressed = format!(
        "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        gzip.len()
    )
    .into_bytes();
    compressed.extend(gzip);
    let worker = capture_bytes(
        listener,
        vec![
            format!("HTTP/1.1 103 Early Hints\r\nSet-Cookie: hint=%717\r\n\r\n{OK}").into_bytes(),
            redirect("?hint=ok").into_bytes(),
            compressed,
            OK.as_bytes().to_vec(),
        ],
    );
    let resolver = Arc::new(Loopback::default());
    let handler = enabled(grants, snapshot).with_fetch_resolver(resolver.clone());
    for path in ["/header", "/q7", "/compressed"] {
        let failure = get(&handler, &format!("http://{host}{path}"))
            .result
            .expect_err("mixed reflection");
        let Error::EffectFailed(effect) = failure.error else {
            panic!("expected fetch failure");
        };
        assert_eq!(effect.reason, super::REFLECTION);
        assert!(!effect.at.target.contains("q7"));
    }
    assert_eq!(
        get(&handler, &format!("http://{host}/public")).result,
        Ok(Value::text("ok"))
    );
    assert_eq!(resolver.calls.load(Ordering::Relaxed), 4);
    for request in worker.join().expect("fixture requests") {
        assert!(request.contains("authorization: Bearer FetchKey"));
    }
}

fn configured(entries: &[(&str, &str, &str)]) -> (Grants, FetchCredentials) {
    let hosts: Vec<_> = entries.iter().map(|&(host, _, _)| host).collect();
    let mut config = format!(
        "[effects]\nfetch = {hosts:?}\n[effects.options]\nfetch_redirects = \"granted-hosts\"\n[effects.fetch_auth]\n"
    );
    let mut values = std::collections::BTreeMap::new();
    for (index, (host, placement, value)) in entries.iter().enumerate() {
        let name = format!("key_{index}");
        writeln!(config, "{host:?} = {{ secret = {name:?}, as = {placement:?} }}").expect("config");
        values.insert(name, (*value).to_owned());
    }
    let project = ProjectConfig::parse(&config, "test.toml").expect("valid fixture config");
    (
        Grants::new(project.effects, PathBuf::from(".")),
        FetchCredentials::new(project.fetch_auth, values),
    )
}

fn enabled(grants: Grants, snapshot: FetchCredentials) -> RealEffectHandler {
    RealEffectHandler::for_run(Arc::new(grants), 0, 0).with_credentials(Some(snapshot))
}

fn get(handler: &RealEffectHandler, url: &str) -> EffectOutcome {
    handler.perform_with_outcome(&[], 0, "fetch_text", &[Value::text(url)])
}

#[derive(Debug, Default)]
struct Loopback {
    calls: AtomicUsize,
    mixed: bool,
}

impl FetchResolver for Loopback {
    fn resolve(&self, _host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        let mut addresses = vec![SocketAddr::from((Ipv4Addr::LOCALHOST, port))];
        if self.mixed {
            addresses.push(SocketAddr::from(([192, 0, 2, 1], port)));
        }
        Ok(addresses)
    }
}

fn listen() -> (TcpListener, u16) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind fixture");
    listener.set_nonblocking(true).expect("nonblocking listener");
    let port = listener.local_addr().expect("fixture address").port();
    (listener, port)
}

fn accept(listener: &TcpListener) -> TcpStream {
    let until = Instant::now() + Duration::from_secs(5);
    let stream = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < until => {
                thread::sleep(Duration::from_millis(1));
            }
            Err(error) => panic!("fixture accept: {error}"),
        }
    };
    stream.set_nonblocking(false).expect("blocking fixture socket");
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("read timeout");
    stream
        .set_write_timeout(Some(Duration::from_secs(2)))
        .expect("write timeout");
    stream
}

fn read_head(stream: &mut impl Read) -> String {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        assert!(head.len() < 32 * 1024, "fixture request header bound");
        let mut byte = [0];
        stream.read_exact(&mut byte).expect("fixture request");
        head.push(byte[0]);
    }
    String::from_utf8(head).expect("ASCII wire fixture")
}

fn capture(listener: TcpListener, responses: Vec<String>) -> JoinHandle<Vec<String>> {
    capture_bytes(listener, responses.into_iter().map(String::into_bytes).collect())
}

fn capture_bytes(listener: TcpListener, responses: Vec<Vec<u8>>) -> JoinHandle<Vec<String>> {
    thread::spawn(move || {
        responses
            .into_iter()
            .map(|response| {
                let mut stream = accept(&listener);
                let head = read_head(&mut stream);
                stream.write_all(&response).expect("fixture response");
                head
            })
            .collect()
    })
}

fn redirect(location: &str) -> String {
    format!("HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
}

#[test]
fn r_sec_19_origin_matching_and_explicit_default_port() {
    let (_, snapshot) = configured(&[
        ("example.test", "bearer", "bare-token"),
        ("dev.localhost:443", "bearer", "dev-token"),
        ("localhost:8765", "bearer", "fixture-token"),
    ]);
    for (url, matches) in [
        ("https://EXAMPLE.test/a", true),
        ("https://example.test:443/a", true),
        ("https://example.test:444/a", false),
        ("https://example.test:65536/a", false),
        ("https://example.test:bogus/a", false),
        ("http://example.test:443/a", false),
        ("https://example.test./a", false),
        ("https://%65xample.test/a", false),
        ("https://éxample.test/a", false),
        ("https://DEV.localhost:443/a", true),
        ("https://dev.localhost/a", false),
        ("http://dev.localhost:443/a", false),
        ("http://LOCALHOST:8765/a", true),
        ("http://localhost/a", false),
        ("http://localhost:8766/a", false),
    ] {
        let credential = url
            .parse::<Uri>()
            .ok()
            .and_then(|uri| Credential::for_initial_url(&snapshot, &uri));
        assert_eq!(credential.is_some(), matches, "{url}");
    }
    let current = "https://dev.localhost:443/path?keep=%2f";
    let base = url::Url::parse(current).expect("base");
    let uri = current.parse().expect("explicit base URI");
    for (reference, target, safe) in [
        ("next", "https://dev.localhost:443/next", true),
        ("#fragment", "https://dev.localhost:443/path?keep=%2f#fragment", true),
        ("//DEV.localhost:443/next", "https://dev.localhost:443/next", true),
        ("https://dev.localhost/next", "https://dev.localhost/next", true),
        ("//%64ev.localhost:443/next", "https://dev.localhost:443/next", false),
    ] {
        assert_eq!(
            resolve_redirect(&base, &uri, reference).expect("redirect"),
            (target.into(), safe)
        );
    }
}

#[test]
fn r_sec_19_http_fixture_requires_all_loopback_answers() {
    let (listener, port) = listen();
    let host = format!("localhost:{port}");
    let url = format!("http://{host}/path");
    let (grants, snapshot) = configured(&[(&host, "bearer", "fixture-token")]);
    let resolver = Arc::new(Loopback {
        mixed: true,
        ..Loopback::default()
    });
    let handler = enabled(grants, snapshot).with_fetch_resolver(resolver.clone());
    let outcome = get(&handler, &url);
    assert!(matches!(
        outcome.result.expect_err("mixed DNS answers").error,
        Error::EffectOutOfScope(_)
    ));
    assert_eq!(outcome.retries, 0);
    assert_eq!(resolver.calls.load(Ordering::Relaxed), 1);

    let worker = capture(listener, vec![OK.into()]);
    let (grants, snapshot) = configured(&[(&host, "bearer", "fixture-token")]);
    let handler = enabled(grants, snapshot).with_fetch_resolver(Arc::new(Loopback::default()));
    assert_eq!(get(&handler, &url).result.expect("all-loopback DNS"), Value::text("ok"));
    let heads = worker.join().expect("all-loopback fixture");
    assert_origin_headers(&heads[0], &host, Some("authorization: Bearer fixture-token"));
}

fn assert_origin_headers(head: &str, host: &str, credential: Option<&str>) {
    let mut headers = head
        .lines()
        .skip(1)
        .take_while(|line| !line.is_empty())
        .collect::<Vec<_>>();
    headers.sort_unstable();
    let host = format!("host: {host}");
    let agent = format!("user-agent: {USER_AGENT_VALUE}");
    let mut expected = vec![host.as_str(), agent.as_str()];
    expected.extend(credential);
    expected.sort_unstable();
    assert_eq!(headers, expected);
}

#[test]
fn r_sec_19_query_encoding_and_redirect_credentials_stop_at_first_origin_change() {
    let (initial, a) = listen();
    let (other, b) = listen();
    let a_host = format!("localhost:{a}");
    let b_host = format!("localhost:{b}");
    let b_bound = format!("127.0.0.1:{b}");
    let (mut grants, snapshot) = configured(&[
        (&a_host, "query:token", "!#$%&+='~ A"),
        (&b_host, "bearer", "other-token"),
        (&b_bound, "header:x-key", "fixture-key"),
    ]);
    let log = velme_runtime_core::trust::Observations::default();
    grants = grants.with_evidence(Some(log.clone()));
    grants.config.options.insert("fetch_proxy".into(), json!("env"));
    let a_worker = capture(
        initial,
        vec![
            redirect("#server-fragment"),
            redirect(&format!("http://{b_host}/other")),
            OK.into(),
        ],
    );
    let b_worker = capture(
        other,
        vec![
            redirect(&format!("http://{b_bound}/bound")),
            redirect(&format!("http://{a_host}/returned")),
            OK.into(),
        ],
    );
    let handler = enabled(grants, snapshot)
        .with_fetch_resolver(Arc::new(Loopback::default()))
        .with_proxy_environment(ProxyEnvironment {
            https_proxy: Some("http://127.0.0.1:1".into()),
            no_proxy: None,
        });
    let first = get(
        &handler,
        &format!("http://{a_host}?Token=A+%2f&keep='&bad-value=%zz#client-fragment"),
    );
    assert_eq!(first.result.expect("redirect chain"), Value::text("ok"));
    let mut evidence = velme_runtime_core::trust::Trust::default();
    log.finish(&mut evidence);
    let mut expected = [&a_host, &b_host, &b_bound].map(|host| format!("fetch:{host}:live"));
    expected.sort();
    assert_eq!(evidence.grants.expect("all redirect hops"), expected);
    assert!(!first.proxied, "loopback HTTP bypasses proxy");
    assert_eq!(
        get(&handler, &format!("http://{b_bound}/separate"))
            .result
            .expect("separate binding"),
        Value::text("ok")
    );
    let a = a_worker.join().expect("initial fixture");
    let b = b_worker.join().expect("other fixture");
    for request in &a[..2] {
        assert!(
            request
                .starts_with("GET /?Token=A+%2f&keep='&bad-value=%zz&token=%21%23%24%25%26%2B%3D%27~%20A HTTP/1.1\r\n"),
            "{request}"
        );
        assert_origin_headers(request, &a_host, None);
    }
    for (request, path) in [(&b[0], "/other"), (&b[1], "/bound"), (&a[2], "/returned")] {
        assert!(request.starts_with(&format!("GET {path} HTTP/1.1\r\n")), "{request}");
        assert!(!request.contains("authorization:") && !request.contains("x-key:"));
    }
    assert!(b[2].starts_with("GET /separate HTTP/1.1\r\n"));
    assert_eq!(b[2].matches("\r\nx-key: fixture-key\r\n").count(), 1);
}

#[test]
fn r_sec_19_query_refusals_and_request_caps_precede_dns() {
    let host = "localhost:8765";
    let (grants, snapshot) = configured(&[(host, "query:token", "fixture-token")]);
    let resolver = Arc::new(Loopback::default());
    let handler = enabled(grants, snapshot).with_fetch_resolver(resolver.clone());
    for query in ["token", "token=", "x=1&token=&token=x", "%74oken=1", "%zz=x", "x=a;b"] {
        let result = get(&handler, &format!("http://{host}/?{query}"));
        let failure = result.result.expect_err("unsafe query");
        assert!(matches!(failure.error, Error::EffectOutOfScope(_)));
        assert!(
            format!("{:?}", failure.error).contains("`token` is set by Velme for this host"),
            "{query}: {failure:?}"
        );
        assert_eq!(result.retries, 0);
    }
    let over_floor = format!("http://{host}/#{}", "a".repeat(2048));
    assert!(matches!(
        get(&handler, &over_floor).result.expect_err("input URL floor").error,
        Error::EffectOutOfScope(_)
    ));
    for (placement, value, reason) in [
        ("bearer", "a".repeat(8192), "request headers exceed"),
        ("query:token", "/".repeat(5500), "request URL exceeds"),
    ] {
        let (grants, snapshot) = configured(&[(host, placement, &value)]);
        let handler = enabled(grants, snapshot).with_fetch_resolver(resolver.clone());
        let outcome = get(&handler, &format!("http://{host}/"));
        let failure = outcome.result.expect_err("attached request exceeds wire cap");
        assert!(matches!(failure.error, Error::EffectOutOfScope(_)));
        assert!(format!("{:?}", failure.error).contains(reason), "{failure:?}");
        assert_eq!(outcome.retries, 0);
    }
    assert_eq!(resolver.calls.load(Ordering::Relaxed), 0);
}

#[test]
fn r_sec_19_request_caps_accept_the_boundary() {
    let (listener, port) = listen();
    let host = format!("localhost:{port}");
    let worker = capture(listener, vec![OK.into(); 2]);
    let header_overhead =
        "host: \r\nuser-agent: \r\nauthorization: Bearer \r\n\r\n".len() + host.len() + USER_AGENT_VALUE.len();
    let header_value = "v".repeat(8192 - header_overhead);
    let header_base = format!("http://{host}/#");
    let header_url = format!("{header_base}{}", "f".repeat(2048 - header_base.len()));
    let (grants, snapshot) = configured(&[(&host, "bearer", &header_value)]);
    let handler = enabled(grants, snapshot).with_fetch_resolver(Arc::new(Loopback::default()));
    assert_eq!(
        get(&handler, &header_url).result.expect("header boundary"),
        Value::text("ok")
    );

    let query_url = format!("http://{host}");
    let query_value = "v".repeat(16 * 1024 - query_url.len() - "/?token=".len());
    let (grants, snapshot) = configured(&[(&host, "query:token", &query_value)]);
    let resolver = Arc::new(Loopback::default());
    let handler = enabled(grants, snapshot).with_fetch_resolver(resolver.clone());
    assert_eq!(
        get(&handler, &query_url).result.expect("URL boundary"),
        Value::text("ok")
    );
    let outcome = get(&handler, &format!("{query_url}/x"));
    assert_eq!(
        outcome.result.expect_err("one byte above URL cap").code(),
        velme_diagnostics::Code::EffectOutOfScope
    );
    assert_eq!(resolver.calls.load(Ordering::Relaxed), 1);
    let heads = worker.join().expect("request cap fixture");
    let (_, headers) = heads[0].split_once("\r\n").expect("header block");
    assert_eq!(headers.len(), 8192);
    let target = heads[1].split_ascii_whitespace().nth(1).expect("request target");
    assert_eq!(query_url.len() + target.len(), 16 * 1024);
}

#[test]
fn r_sec_19_location_reflection_is_checked_before_any_hop() {
    let (listener, port) = listen();
    let host = format!("localhost:{port}");
    let (grants, snapshot) = configured(&[(&host, "bearer", "Secr-et")]);
    let (other, other_port) = listen();
    let outside = format!("http://localhost:{other_port}");
    drop(other);
    let worker = capture(
        listener,
        vec![
            redirect(&format!("{outside}/Secr-et")),
            redirect(&format!("{outside}/%53ecr%2det")),
            redirect("?resolved=only"),
        ],
    );
    let resolver = Arc::new(Loopback::default());
    let handler = RealEffectHandler::for_run(Arc::new(grants), 0, 0)
        .with_credentials(Some(snapshot))
        .with_fetch_resolver(resolver.clone());
    for path in ["/one", "/two", "/Secr-et"] {
        let outcome = get(&handler, &format!("http://{host}{path}"));
        let failure = outcome.result.expect_err("credential reflected by Location");
        let Error::EffectFailed(effect) = failure.error else {
            panic!("expected effect failure");
        };
        assert_eq!(effect.reason, super::REFLECTION);
        assert_eq!(effect.at.target, format!("http://{host}{path}"));
        assert_eq!(outcome.retries, 0);
    }
    assert_eq!(resolver.calls.load(Ordering::Relaxed), 3);
    assert!(
        worker
            .join()
            .expect("reflection fixture")
            .iter()
            .all(|head| head.contains("authorization: Bearer Secr-et"))
    );
}

#[test]
fn r_sec_19_refuses_utf8_location_reflecting_after_host_normalization() {
    let (listener, port) = listen();
    let host = format!("localhost:{port}");
    let (mut grants, snapshot) = configured(&[(&host, "bearer", "token")]);
    grants.config.options.insert("fetch_redirects".into(), json!("none"));
    grants.config.limits.insert("fetch_retries".into(), 1);
    let worker = capture(listener, vec![redirect("https://ｔｏｋｅｎ.example/")]);
    let resolver = Arc::new(Loopback::default());
    let handler = enabled(grants, snapshot).with_fetch_resolver(resolver.clone());
    let outcome = handler.perform_with_outcome(&[], 0, "fetch", &[Value::text(&format!("http://{host}/"))]);
    let failure = outcome.result.expect_err("credential reflected in the normalized host");
    assert_eq!(failure.code(), velme_diagnostics::Code::EffectFailed);
    assert!(format!("{failure:?}").contains("sent this request's credential back"));
    assert_eq!(outcome.retries, 0);
    assert_eq!(resolver.calls.load(Ordering::Relaxed), 1);
    assert_origin_headers(
        &worker.join().expect("reflection fixture")[0],
        &host,
        Some("authorization: Bearer token"),
    );
}

#[test]
fn r_sec_18_refuses_header_cap_overflow_before_unterminated_response_can_time_out() {
    for headers in ["x: 1\r\n".repeat(65), format!("x: {}", "v".repeat(16 * 1024))] {
        let (listener, port) = listen();
        let host = format!("localhost:{port}");
        let (mut grants, snapshot) = configured(&[(&host, "bearer", "fixture-token")]);
        grants.config.limits.insert("fetch_retries".into(), 1);
        grants.config.limits.insert("fetch_timeout".into(), 4_000);
        let (sent, sent_rx) = std::sync::mpsc::channel();
        let (release, release_rx) = std::sync::mpsc::channel::<()>();
        let server = thread::spawn(move || {
            let mut stream = accept(&listener);
            read_head(&mut stream);
            write!(stream, "HTTP/1.1 503 Unavailable\r\n{headers}").expect("unterminated response headers");
            sent.send(()).expect("headers sent");
            let _ = release_rx.recv_timeout(Duration::from_secs(5));
        });
        let resolver = Arc::new(Loopback::default());
        let handler = enabled(grants, snapshot).with_fetch_resolver(resolver.clone());
        let (finished, finished_rx) = std::sync::mpsc::channel();
        let client = thread::spawn(move || {
            let _ = finished.send(get(&handler, &format!("http://{host}/")));
        });
        sent_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("server sent headers");
        let outcome = finished_rx.recv_timeout(Duration::from_secs(2));
        drop(release);
        server.join().expect("header fixture");
        client.join().expect("fetch client");
        let outcome = outcome.expect("header refusal before timeout");
        let failure = outcome.result.expect_err("header cap overflow");
        assert_eq!(failure.code(), velme_diagnostics::Code::EffectFailed);
        assert!(format!("{failure:?}").contains(HEADERS_OVER_LIMIT), "{failure:?}");
        assert_eq!(outcome.retries, 0);
        assert_eq!(resolver.calls.load(Ordering::Relaxed), 1);
    }
}

fn tls_fixture() -> (Arc<rustls::ServerConfig>, ureq::tls::Certificate<'static>) {
    let rcgen::CertifiedKey { cert, signing_key } =
        rcgen::generate_simple_self_signed(vec!["dev.localhost".into()]).expect("fixture certificate");
    let root = ureq::tls::Certificate::from_pem(cert.pem().as_bytes()).expect("fixture root");
    let key = rustls::pki_types::PrivatePkcs8KeyDer::from(signing_key.serialize_der());
    let tls = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .expect("fixture protocols")
        .with_no_client_auth()
        .with_single_cert(vec![cert.der().clone()], key.into())
        .expect("fixture TLS config");
    (Arc::new(tls), root)
}

#[test]
fn r_sec_19_whitespace_in_fresh_redirect_authority_does_not_inherit_explicit_port() {
    let (listener, proxy_port) = listen();
    let (tls, root) = tls_fixture();
    let worker = thread::spawn(move || {
        // A tab is legal in a field value. Exercise it with both line endings accepted by the HTTP parser.
        let redirect = redirect("/\t/dev.localhost/next");
        let mut heads = Vec::new();
        for response in [redirect.clone(), OK.into(), redirect.replace("\r\n", "\n"), OK.into()] {
            let mut socket = accept(&listener);
            assert!(read_head(&mut socket).starts_with("CONNECT "));
            socket
                .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                .expect("tunnel response");
            let session = rustls::ServerConnection::new(tls.clone()).expect("TLS session");
            let mut stream = rustls::StreamOwned::new(session, socket);
            heads.push(read_head(&mut stream));
            stream.write_all(response.as_bytes()).expect("TLS fixture response");
            stream.flush().expect("TLS fixture flush");
        }
        heads
    });
    let start = "https://dev.localhost:443/start";
    let (mut grants, snapshot) = configured(&[("dev.localhost:443", "bearer", "fixture-token")]);
    grants.config.fetch.push("dev.localhost".into());
    grants.config.options.insert("fetch_proxy".into(), json!("env"));
    grants.test_fetch_roots.push(root);
    let handler = enabled(grants, snapshot)
        .with_fetch_resolver(Arc::new(Loopback::default()))
        .with_proxy_environment(ProxyEnvironment {
            https_proxy: Some(format!("http://127.0.0.1:{proxy_port}")),
            no_proxy: None,
        });
    for _ in 0..2 {
        assert_eq!(get(&handler, start).result.expect("redirect chain"), Value::text("ok"));
    }
    let heads = worker.join().expect("redirect fixture");
    let (pairs, remainder) = heads.as_chunks::<2>();
    assert!(remainder.is_empty());
    for [start, next] in pairs {
        assert!(start.starts_with("GET /start HTTP/1.1\r\n"));
        assert!(start.contains("\r\nauthorization: Bearer fixture-token\r\n"));
        assert!(next.starts_with("GET /next HTTP/1.1\r\n"));
        assert_origin_headers(next, "dev.localhost", None);
    }

    // CR and LF inside a field value are rejected by HTTP framing. Exercise those directly at the URL parser.
    let base = url::Url::parse(start).expect("base");
    let uri = start.parse().expect("explicit base URI");
    assert_eq!(
        resolve_redirect(&base, &uri, " \r/\r\n/dev.localhost/next\n ").expect("CR/LF redirect"),
        ("https://dev.localhost/next".into(), true)
    );
}

#[test]
fn r_sec_19_connect_carries_only_tunnel_metadata_and_verifies_origin_tls() {
    let (listener, proxy_port) = listen();
    let (tls, root) = tls_fixture();
    let worker = thread::spawn(move || {
        let mut requests = Vec::new();
        for index in 0..3 {
            let mut socket = accept(&listener);
            requests.push(read_head(&mut socket));
            socket
                .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                .expect("tunnel response");
            let session = rustls::ServerConnection::new(tls.clone()).expect("TLS session");
            let mut stream = rustls::StreamOwned::new(session, socket);
            if index == 2 {
                assert!(
                    stream.conn.complete_io(&mut stream.sock).is_err(),
                    "wrong origin certificate"
                );
                break;
            }
            let request = read_head(&mut stream);
            assert_eq!(stream.conn.server_name(), Some("dev.localhost"));
            stream.write_all(OK.as_bytes()).expect("TLS fixture response");
            stream.flush().expect("TLS fixture flush");
            requests.push(request);
        }
        requests
    });
    let proxy = ProxyEnvironment {
        https_proxy: Some(format!("http://proxyuser:proxypass@127.0.0.1:{proxy_port}")),
        no_proxy: None,
    };
    for (host, placement, request_url, succeeds) in [
        ("dev.localhost:443", "bearer", "https://dev.localhost:443/path", true),
        (
            "dev.localhost:443",
            "query:token",
            "https://dev.localhost:443/path",
            true,
        ),
        (
            "wrong.localhost:443",
            "query:token",
            "https://wrong.localhost:443/path",
            false,
        ),
    ] {
        let (mut grants, snapshot) = configured(&[(host, placement, "origin-credential")]);
        grants.config.options.insert("fetch_proxy".into(), json!("env"));
        grants.test_fetch_roots.push(root.clone());
        let handler = enabled(grants, snapshot)
            .with_fetch_resolver(Arc::new(Loopback::default()))
            .with_proxy_environment(proxy.clone());
        let outcome = get(&handler, request_url);
        assert_eq!(outcome.result.is_ok(), succeeds, "{:?}", outcome.result);
        assert!(outcome.proxied);
        assert_eq!(outcome.retries, 0);
    }
    let requests = worker.join().expect("CONNECT fixture");
    for head in [&requests[0], &requests[2], &requests[4]] {
        let head = head.to_ascii_lowercase();
        assert!(head.starts_with("connect 127.0.0.1:443 http/1.1\r\n"), "{head}");
        assert!(head.contains("\r\nproxy-authorization: basic "), "{head}");
        assert!(
            !head.contains("origin-credential") && !head.contains("\r\nauthorization:") && !head.contains("token=")
        );
    }
    assert!(requests[1].starts_with("GET /path HTTP/1.1\r\n"));
    assert_eq!(
        requests[1]
            .matches("\r\nauthorization: Bearer origin-credential\r\n")
            .count(),
        1
    );
    assert!(!requests[1].contains("proxy-authorization:"));
    assert!(requests[3].starts_with("GET /path?token=origin-credential HTTP/1.1\r\n"));
}

#[test]
fn r_run_32_retry_restarts_at_the_original_url_with_same_snapshot() {
    let (initial, port) = listen();
    let (other, other_port) = listen();
    let host = format!("localhost:{port}");
    let other_host = format!("localhost:{other_port}");
    let (mut grants, snapshot) = configured(&[
        (&host, "query:token", "retry-token"),
        (&other_host, "bearer", "other-token"),
    ]);
    grants.config.limits.insert("fetch_retries".into(), 2);
    let a = capture(initial, vec![redirect(&format!("http://{other_host}/other")); 2]);
    let b = capture(
        other,
        vec![
            "HTTP/1.1 503 Unavailable\r\nRetry-After: 0\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into(),
            OK.into(),
        ],
    );
    let resolver = Arc::new(Loopback::default());
    let handler = enabled(grants, snapshot).with_fetch_resolver(resolver.clone());
    let outcome = get(&handler, &format!("http://{host}/start?existing=1"));
    assert_eq!(outcome.result.expect("retried"), Value::text("ok"));
    assert_eq!(outcome.retries, 1);
    let initial = a.join().expect("initial fixture");
    assert_eq!(initial[0], initial[1]);
    assert!(initial[0].starts_with("GET /start?existing=1&token=retry-token HTTP/1.1\r\n"));
    for request in b.join().expect("retry fixture") {
        assert!(request.starts_with("GET /other HTTP/1.1\r\n"));
        assert!(!request.contains("authorization:"));
    }
    assert_eq!(resolver.calls.load(Ordering::Relaxed), 4);
}

#[test]
fn r_run_32_auth_denials_with_timed_out_bodies_are_not_retried() {
    for status in [401, 403] {
        let (listener, port) = listen();
        let host = format!("localhost:{port}");
        let (mut grants, snapshot) = configured(&[(&host, "bearer", "fixture-token")]);
        grants.config.limits.insert("fetch_retries".into(), 1);
        grants.config.limits.insert("fetch_timeout".into(), 400);
        let worker = thread::spawn(move || {
            let mut stream = accept(&listener);
            let request = read_head(&mut stream);
            write!(stream, "HTTP/1.1 {status} Denied\r\nContent-Length: 2\r\n\r\nx").expect("auth refusal");
            thread::sleep(Duration::from_millis(650));
            request
        });
        let resolver = Arc::new(Loopback::default());
        let handler = enabled(grants, snapshot).with_fetch_resolver(resolver.clone());
        let outcome = handler.perform_with_outcome(&[], 0, "fetch", &[Value::text(&format!("http://{host}/"))]);
        let failure = outcome.result.expect_err("stalled response body");
        assert_eq!(failure.code(), velme_diagnostics::Code::EffectFailed);
        assert!(
            format!("{failure:?}").contains("response body read failed"),
            "{failure:?}"
        );
        assert_eq!(outcome.retries, 0);
        assert_eq!(resolver.calls.load(Ordering::Relaxed), 1);
        assert!(
            worker
                .join()
                .expect("auth refusal fixture")
                .contains("authorization: Bearer fixture-token")
        );
    }
}

#[test]
fn r_sec_19_and_r_sec_18_refusals_have_interpreter_and_wasm_parity() {
    use velme_builtins::execution::{Interrupt, Limits};
    use velme_test_support::{goal_id, program, valid_ir};
    use velme_wasm::{Sandbox, emit};

    let p = program("goal G(url: Text) -> Text?:\n    effects fetch\n    plan: \"Fetch.\"\n");
    let (types, domains) = velme_ir::goal_tables(&p, goal_id(&p, "G")).expect("goal tables");
    let ir = valid_ir(
        &p,
        &json!({
            "ir_version": velme_ir::IR_VERSION, "builtins_version": velme_builtins::BUILTINS_VERSION,
            "goal": "G", "effects": ["fetch"], "types": types, "domains": domains,
            "inputs": [["url", {"t": "Text"}]], "output": {"t": "Optional", "of": {"t": "Text"}},
            "body": {"kind": "effect", "op": "fetch_text", "args": [velme_test_support::ir_json::input("url")]}
        })
        .to_string(),
    );
    let module = emit(&ir).expect("WASM module");
    let sandbox = Sandbox::new(None).expect("sandbox").load(&module).expect("module");
    let over_limit = format!(
        "HTTP/1.1 302 Found\r\nLocation: /same\r\nx-large: {}\r\n\r\n",
        "x".repeat(16 * 1024)
    );
    for (response, expected, reason) in [
        (
            redirect("/same?%74oken="),
            velme_diagnostics::Code::EffectOutOfScope,
            "is set by Velme",
        ),
        (
            redirect("/reflected?value=%66ixture-token"),
            velme_diagnostics::Code::EffectFailed,
            "credential back",
        ),
        (
            over_limit,
            velme_diagnostics::Code::EffectFailed,
            "response headers exceed",
        ),
    ] {
        let (listener, port) = listen();
        let host = format!("localhost:{port}");
        let (mut grants, snapshot) = configured(&[(&host, "query:token", "fixture-token")]);
        grants.config.limits.insert("fetch_retries".into(), 1);
        let worker = capture(listener, vec![response; 2]);
        let resolver = Arc::new(Loopback::default());
        let handler = Arc::new(enabled(grants, snapshot).with_fetch_resolver(resolver.clone()));
        let inputs = vec![Value::text(&format!("http://{host}/start"))];
        let (interp, _) = velme_interp::run_measured_with_effects(
            &ir,
            inputs.clone(),
            Vec::new(),
            velme_interp::Budget::new(Limits::SYSTEM),
            Some(handler.as_ref()),
            &[],
        );
        let wasm = sandbox
            .run_with_effects(
                &inputs,
                Limits::SYSTEM,
                &Interrupt::new(|| false),
                (Some(handler), Vec::new()),
            )
            .result;
        let interp = interp.expect_err("interpreted refusal");
        let wasm = wasm.expect_err("WASM refusal");
        assert_eq!(interp.code(), expected);
        assert_eq!(interp, wasm);
        assert!(format!("{interp:?}").contains(reason));
        assert_eq!(resolver.calls.load(Ordering::Relaxed), 2, "no redirect or retry lookup");
        for head in worker.join().expect("redirect fixture") {
            assert!(head.starts_with("GET /start?token=fixture-token HTTP/1.1\r\n"));
        }
    }
}

#[test]
fn r_sec_19_reflection_stops_both_fetch_operations_on_both_backends() {
    use velme_builtins::execution::{Interrupt, Limits};
    use velme_test_support::{goal_id, program, valid_ir};
    use velme_wasm::{Sandbox, emit};

    fn ok(headers: &str, body: &[u8]) -> Vec<u8> {
        let mut response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n",
            body.len()
        )
        .into_bytes();
        response.extend_from_slice(body);
        response
    }
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gzip.write_all(b"prefix Key/+ suffix").expect("gzip fixture body");
    let gzip = gzip.finish().expect("gzip fixture");
    let mut interim = b"HTTP/1.1 103 Early Hints\r\nLocation: /hint?key=Key%2F%2B\r\n\r\n".to_vec();
    interim.extend(ok("", b"public"));
    let cases = [
        ("exposed header", "same-host", ok("X-Back: %4bey%2f+\r\n", b"public")),
        (
            "followed Location",
            "same-host",
            redirect("/hop?key=Key%2F%2B").into_bytes(),
        ),
        (
            "unfollowed Location",
            "none",
            redirect("/hop?key=Key%2F%2B").into_bytes(),
        ),
        ("informational Location", "same-host", interim),
        ("raw body", "same-host", ok("", b"prefix Key/+ suffix")),
        ("sent encoding", "same-host", ok("", b"prefix Key%2F%2B suffix")),
        ("alternate escapes", "same-host", ok("", b"prefix %4b%65y%2f+ suffix")),
        (
            "decompressed body",
            "same-host",
            ok("Content-Encoding: gzip\r\n", &gzip),
        ),
    ];
    for (op, output, output_type) in [
        ("fetch_text", "Text?", json!({"t": "Optional", "of": {"t": "Text"}})),
        ("fetch", "HttpResponse", json!({"t": "Record", "name": "HttpResponse"})),
    ] {
        let p = program(&format!(
            "goal G(url: Text) -> {output}:\n    effects fetch\n    plan: \"Fetch.\"\n"
        ));
        let (types, domains) = velme_ir::goal_tables(&p, goal_id(&p, "G")).expect("goal tables");
        let ir = valid_ir(
            &p,
            &json!({
                "ir_version": velme_ir::IR_VERSION, "builtins_version": velme_builtins::BUILTINS_VERSION,
                "goal": "G", "effects": ["fetch"], "types": types, "domains": domains,
                "inputs": [["url", {"t": "Text"}]], "output": output_type,
                "body": {"kind": "effect", "op": op, "args": [velme_test_support::ir_json::input("url")]}
            })
            .to_string(),
        );
        let sandbox = Sandbox::new(None)
            .expect("sandbox")
            .load(&emit(&ir).expect("WASM module"))
            .expect("module");
        for (label, redirects, response) in &cases {
            let (listener, port) = listen();
            let host = format!("localhost:{port}");
            let (mut grants, snapshot) = configured(&[(&host, "query:token", "Key/+")]);
            grants.config.options.insert("fetch_redirects".into(), json!(redirects));
            grants.config.limits.insert("fetch_retries".into(), 1);
            let server = capture_bytes(listener, vec![response.clone(); 2]);
            let resolver = Arc::new(Loopback::default());
            let handler = Arc::new(enabled(grants, snapshot).with_fetch_resolver(resolver.clone()));
            let target = format!("http://{host}/Key%2f%2b");
            let inputs = vec![Value::text(&format!("{target}?public=before-attachment"))];
            let (interp, _) = velme_interp::run_measured_with_effects(
                &ir,
                inputs.clone(),
                Vec::new(),
                velme_interp::Budget::new(Limits::SYSTEM),
                Some(handler.as_ref()),
                &[],
            );
            let wasm = sandbox
                .run_with_effects(
                    &inputs,
                    Limits::SYSTEM,
                    &Interrupt::new(|| false),
                    (Some(handler), Vec::new()),
                )
                .result;
            let failure = interp.unwrap_err();
            assert_eq!(failure, wasm.unwrap_err(), "{op}: {label}");
            assert_eq!(failure.code(), velme_diagnostics::Code::EffectFailed, "{op}: {label}");
            let Error::EffectFailed(failure) = failure.error else {
                panic!("{op}: {label}: {failure:?}");
            };
            assert_eq!(failure.reason, REFLECTION, "{op}: {label}");
            assert_eq!(
                failure.at.target, target,
                "{op}: {label}: raw data for the record check"
            );
            assert_eq!(
                resolver.calls.load(Ordering::Relaxed),
                2,
                "{op}: {label}: no hop or retry"
            );
            for request in server.join().expect("reflection fixture") {
                assert!(request.starts_with("GET /Key%2f%2b?public=before-attachment&token=Key%2F%2B HTTP/1.1\r\n"));
            }
        }
    }
}
