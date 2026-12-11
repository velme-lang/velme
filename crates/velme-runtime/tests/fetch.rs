//! Fetch security and response behavior.
#![cfg(feature = "fetch")]
#![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used, clippy::indexing_slicing)]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use velme_builtins::Value;
use velme_builtins::effect::EffectHandler;
use velme_builtins::execution::Error;
use velme_runtime::{EffectConfig, Grants, RealEffectHandler};

#[test]
fn t18_literal_link_local_is_refused_before_connecting() {
    let mut config = EffectConfig::default();
    config.fetch.push("169.254.169.254".into());
    let handler = RealEffectHandler::new(Arc::new(Grants::new(config, PathBuf::from("."))), 0, 0);
    let failure = handler
        .perform(&[], 0, "fetch", &[Value::text("https://169.254.169.254/")])
        .expect_err("the fixed floor refuses the metadata address");
    assert!(matches!(failure.error, Error::EffectOutOfScope(_)));
}

#[test]
fn t18_metadata_names_and_address_forms_are_refused() {
    for host in [
        "metadata.google.internal",
        "metadata.goog",
        "metadata",
        "100.100.100.200",
        "[fe80::1]",
        "[::ffff:169.254.169.254]",
        "[::169.254.169.254]",
        "[64:ff9b::a9fe:a9fe]",
        "[fd00:ec2::254]",
    ] {
        let mut config = EffectConfig::default();
        config.fetch.push(host.into());
        let handler = RealEffectHandler::new(Arc::new(Grants::new(config, PathBuf::from("."))), 0, 0);
        let failure = handler
            .perform(&[], 0, "fetch", &[Value::text(&format!("https://{host}/"))])
            .expect_err("the fixed floor refuses metadata addresses and names");
        assert!(
            matches!(failure.error, Error::EffectOutOfScope(_)),
            "{host}: {failure:?}"
        );
    }
}

#[test]
fn t16_plain_http_to_non_loopback_is_refused() {
    let mut config = EffectConfig::default();
    config.fetch.push("example.com".into());
    let handler = RealEffectHandler::new(Arc::new(Grants::new(config, PathBuf::from("."))), 0, 0);
    let failure = handler
        .perform(&[], 0, "fetch", &[Value::text("http://example.com/")])
        .expect_err("plain http is restricted to granted loopback ports");
    assert!(matches!(failure.error, Error::EffectOutOfScope(_)));
}

fn server(
    response: impl Into<Vec<u8>>,
    requests: usize,
) -> (RealEffectHandler, String, std::thread::JoinHandle<usize>) {
    server_options(response, requests, false)
}

fn server_options(
    response: impl Into<Vec<u8>>,
    requests: usize,
    granted_redirects: bool,
) -> (RealEffectHandler, String, std::thread::JoinHandle<usize>) {
    let response = response.into();
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a local listener");
    listener.set_nonblocking(true).expect("nonblocking listener");
    let port = listener.local_addr().expect("local port").port();
    let mut config = EffectConfig::default();
    config.fetch.push(format!("127.0.0.1:{port}"));
    if granted_redirects {
        config
            .options
            .insert("fetch_redirects".into(), serde_json::json!("granted-hosts"));
        config.fetch.push("169.254.169.254".into());
    }
    let handler = RealEffectHandler::new(Arc::new(Grants::new(config, PathBuf::from("."))), 0, 0);
    let worker = std::thread::spawn(move || {
        let until = Instant::now() + Duration::from_secs(3);
        let mut count = 0;
        while count < requests && Instant::now() < until {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream.set_nonblocking(false).expect("blocking stream");
                    stream
                        .set_read_timeout(Some(Duration::from_secs(1)))
                        .expect("read timeout");
                    let mut buffer = [0; 4096];
                    let mut received = Vec::new();
                    while !received.windows(4).any(|window| window == b"\r\n\r\n") && received.len() < 16 * 1024 {
                        let amount = stream.read(&mut buffer).expect("read request");
                        if amount == 0 {
                            break;
                        }
                        received.extend_from_slice(&buffer[..amount]);
                    }
                    stream.write_all(&response).expect("write response");
                    count += 1;
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(1))
                }
                Err(error) => panic!("accept: {error}"),
            }
        }
        count
    });
    (handler, format!("http://127.0.0.1:{port}/"), worker)
}

#[test]
fn t20_fetch_text_returns_body() {
    let (handler, url, worker) = server("HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok", 2);
    for ordinal in 0..2 {
        assert_eq!(
            handler
                .perform(&[], ordinal, "fetch_text", &[Value::text(&url)])
                .expect("fetch succeeds"),
            Value::text("ok")
        );
    }
    assert_eq!(worker.join().expect("server completes"), 2);
}

#[test]
fn t20_retry_fetch_text_returns_nothing_on_404() {
    let (handler, url, worker) = server(
        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        1,
    );
    let outcome = handler.perform_with_outcome(&[], 0, "fetch_text", &[Value::text(&url)]);
    assert_eq!(outcome.result.expect("fetch succeeds"), Value::Nothing);
    assert_eq!(outcome.retries, 0);
    assert_eq!(worker.join().expect("server completes"), 1);
}

#[test]
fn t21_rejects_excess_headers() {
    let mut response = String::from("HTTP/1.1 200 OK\r\n");
    for index in 0..65 {
        response.push_str(&format!("x-{index}: a\r\n"));
    }
    response.push_str("Content-Length: 0\r\nConnection: close\r\n\r\n");
    let (handler, url, worker) = server(response, 1);
    let failure = handler
        .perform(&[], 0, "fetch_text", &[Value::text(&url)])
        .expect_err("too many headers");
    assert!(matches!(failure.error, Error::EffectFailed(_)));
    assert_eq!(worker.join().expect("server completes"), 1);
}

#[test]
fn r_sec_18_refuses_oversized_headers_before_redirects_and_retries() {
    for status in ["302 Found\r\nLocation: /next", "503 Unavailable\r\nRetry-After: 0"] {
        let count_overflow = "x-header: x\r\n".repeat(65);
        let size_overflow = format!("x-header: {}\r\n", "x".repeat(16 * 1024));
        for headers in [&count_overflow, &size_overflow] {
            let response = format!("HTTP/1.1 {status}\r\n{headers}Content-Length: 0\r\nConnection: close\r\n\r\n");
            for response in [format!("\n{}", response.replace("\r\n", "\n")), response] {
                let (handler, url, worker) = server(response, 1);
                let outcome = handler.perform_with_outcome(&[], 0, "fetch_text", &[Value::text(&url)]);
                let failure = outcome.result.expect_err("intermediate header cap");
                assert!(matches!(failure.error, Error::EffectFailed(_)));
                assert!(
                    format!("{failure:?}").contains("response headers exceed"),
                    "{failure:?}"
                );
                assert_eq!(outcome.retries, 0);
                assert_eq!(worker.join().expect("server completes"), 1);
            }
        }
    }
}

#[test]
fn t21_rejects_unknown_encoding() {
    let (handler, url, worker) = server(
        "HTTP/1.1 200 OK\r\nContent-Encoding: br\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK",
        1,
    );
    let failure = handler
        .perform(&[], 0, "fetch_text", &[Value::text(&url)])
        .expect_err("unsupported encoding");
    assert!(matches!(failure.error, Error::EffectFailed(_)));
    assert_eq!(worker.join().expect("server completes"), 1);
}

#[test]
fn t21_gzip_bomb_is_bounded_after_decompression() {
    let mut compressor = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    compressor.write_all(&vec![b'x'; (1 << 20) + 1]).expect("compress");
    let compressed = compressor.finish().expect("finish gzip");
    let mut response = format!(
        "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        compressed.len()
    )
    .into_bytes();
    response.extend_from_slice(&compressed);
    let (handler, url, worker) = server(response, 1);
    let failure = handler
        .perform(&[], 0, "fetch_text", &[Value::text(&url)])
        .expect_err("decompressed body must be bounded");
    assert!(matches!(failure.error, Error::EffectFailed(_)));
    assert_eq!(worker.join().expect("server completes"), 1);
}

#[test]
fn t21_decodes_gzip_body() {
    let mut compressor = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    compressor.write_all(b"hello").expect("compress");
    let compressed = compressor.finish().expect("finish gzip");
    let mut response = format!(
        "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        compressed.len()
    )
    .into_bytes();
    response.extend_from_slice(&compressed);
    let (handler, url, worker) = server(response, 1);
    assert_eq!(
        handler
            .perform(&[], 0, "fetch_text", &[Value::text(&url)])
            .expect("decode"),
        Value::text("hello")
    );
    assert_eq!(worker.join().expect("server completes"), 1);
}

#[test]
fn t21_non_utf8_bodies_fail_for_fetch_and_fetch_text() {
    for operation in ["fetch", "fetch_text"] {
        let (handler, url, worker) = server(
            b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nConnection: close\r\n\r\n\xff".to_vec(),
            1,
        );
        let failure = handler
            .perform(&[], 0, operation, &[Value::text(&url)])
            .expect_err("body must be UTF-8");
        assert_eq!(failure.code().as_str(), "VL0608");
        assert_eq!(worker.join().unwrap(), 1);
    }
}

#[test]
fn t21_identity_x_gzip_and_stacked_content_encodings() {
    let mut compressor = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    compressor.write_all(b"hello").unwrap();
    let compressed = compressor.finish().unwrap();
    for (encoding, body, expected) in [
        ("identity", b"hello".as_slice(), true),
        ("x-gzip", compressed.as_slice(), true),
        ("gzip, deflate", compressed.as_slice(), false),
    ] {
        let mut response = format!(
            "HTTP/1.1 200 OK\r\nContent-Encoding: {encoding}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        response.extend_from_slice(body);
        let (handler, url, worker) = server(response, 1);
        let result = handler.perform(&[], 0, "fetch_text", &[Value::text(&url)]);
        if expected {
            assert_eq!(result.unwrap(), Value::text("hello"));
        } else {
            assert_eq!(result.expect_err("stacked encoding").code().as_str(), "VL0608");
        }
        assert_eq!(worker.join().unwrap(), 1);
    }
}

#[test]
fn t20_retry_retry_after_is_capped_at_fetch_timeout() {
    let (_unused, url, worker) = server(
        "HTTP/1.1 503 Unavailable\r\nRetry-After: 60\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        3,
    );
    let port = url::Url::parse(&url).unwrap().port().unwrap();
    let mut config = EffectConfig::default();
    config.fetch.push(format!("127.0.0.1:{port}"));
    config.limits.insert("fetch_timeout".into(), 1000);
    let clock = Arc::new(TestClock::default());
    let handler =
        RealEffectHandler::new(Arc::new(Grants::new(config, PathBuf::from("."))), 0, 0).with_fetch_clock(clock.clone());
    let outcome = handler.perform_with_outcome(&[], 0, "fetch_text", &[Value::text(&url)]);
    assert_eq!(outcome.result.expect_err("final 503").code().as_str(), "VL0608");
    assert_eq!(outcome.retries, 2);
    assert_eq!(*clock.sleeps.lock().unwrap(), vec![Duration::from_millis(50); 40]);
    assert_eq!(worker.join().unwrap(), 3);
}

#[test]
fn t20_wait_fetch_max_wait_stops_a_slow_request() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a local listener");
    let port = listener.local_addr().expect("port").port();
    let worker = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut input = [0; 1024];
        let _ = stream.read(&mut input);
        std::thread::sleep(Duration::from_millis(150));
    });
    let mut config = EffectConfig::default();
    config.fetch.push(format!("127.0.0.1:{port}"));
    config.limits.insert("fetch_max_wait".into(), 30);
    config.limits.insert("fetch_timeout".into(), 1_000);
    config.limits.insert("fetch_retries".into(), 0);
    let handler = RealEffectHandler::new(Arc::new(Grants::new(config, PathBuf::from("."))), 0, 0);
    let url = format!("http://127.0.0.1:{port}/");
    let failure = handler
        .perform(&[], 0, "fetch_text", &[Value::text(&url)])
        .expect_err("wait limit");
    assert_eq!(failure.code().as_str(), "VL0609");
    worker.join().expect("server completes");
}

#[derive(Debug, Default)]
struct TestClock {
    elapsed: std::sync::atomic::AtomicU64,
    sleeps: std::sync::Mutex<Vec<Duration>>,
}
impl velme_runtime::FetchClock for TestClock {
    fn now(&self) -> Duration {
        Duration::from_millis(self.elapsed.load(std::sync::atomic::Ordering::SeqCst))
    }
    fn sleep(&self, duration: Duration) {
        self.sleeps.lock().expect("clock lock").push(duration);
        self.elapsed
            .fetch_add(duration.as_millis() as u64, std::sync::atomic::Ordering::SeqCst);
    }
}

#[test]
fn t20_retry_retries_503_with_injected_backoff() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a local listener");
    let port = listener.local_addr().expect("port").port();
    listener.set_nonblocking(true).expect("nonblocking listener");
    let worker = std::thread::spawn(move || {
        let until = Instant::now() + Duration::from_secs(3);
        let mut count = 0;
        while count < 3 && Instant::now() < until {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream.set_nonblocking(false).expect("blocking stream");
                    stream.set_read_timeout(Some(Duration::from_secs(1))).expect("timeout");
                    let mut request = [0; 4096];
                    let _ = stream.read(&mut request);
                    let response = if count < 2 {
                        "HTTP/1.1 503 Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    } else {
                        "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                    };
                    stream.write_all(response.as_bytes()).expect("response");
                    count += 1;
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(1)),
                Err(e) => panic!("accept: {e}"),
            }
        }
        count
    });
    let mut config = EffectConfig::default();
    config.fetch.push(format!("127.0.0.1:{port}"));
    let clock = Arc::new(TestClock::default());
    let handler =
        RealEffectHandler::new(Arc::new(Grants::new(config, PathBuf::from("."))), 0, 0).with_fetch_clock(clock.clone());
    let url = format!("http://127.0.0.1:{port}/");
    let outcome = handler.perform_with_outcome(&[], 0, "fetch_text", &[Value::text(&url)]);
    assert_eq!(outcome.retries, 2);
    assert_eq!(outcome.result.expect("retry succeeds"), Value::text("ok"));
    assert_eq!(
        *clock.sleeps.lock().expect("clock lock"),
        vec![Duration::from_millis(50); 30]
    );
    assert_eq!(worker.join().expect("server completes"), 3);
}

#[test]
fn t21_response_preserves_header_order_and_omits_set_cookie() {
    let response = "HTTP/1.1 200 OK\r\nX-First: a\r\nSet-Cookie: secret=1\r\nX-Second: b\r\nX-First: c\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";
    let (handler, url, worker) = server(response, 1);
    let result = handler
        .perform(&[], 0, "fetch", &[Value::text(&url)])
        .expect("response");
    let header = |name: &str, value: &str| {
        Value::record(
            "HttpHeader",
            vec![("name".into(), Value::text(name)), ("value".into(), Value::text(value))],
        )
    };
    let expected = Value::record(
        "HttpResponse",
        vec![
            ("status".into(), Value::Number(200u64.into())),
            (
                "headers".into(),
                Value::list(vec![
                    header("x-first", "a"),
                    header("x-second", "b"),
                    header("x-first", "c"),
                    header("content-length", "2"),
                    header("connection", "close"),
                ]),
            ),
            ("body".into(), Value::text("ok")),
        ],
    );
    assert_eq!(result, expected);
    assert_eq!(worker.join().expect("server completes"), 1);
}

#[test]
fn t18_redirect_to_metadata_is_refused_before_connecting() {
    let (handler, url, worker) = server_options(
        "HTTP/1.1 302 Found\r\nLocation: https://169.254.169.254/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        1,
        true,
    );
    let failure = handler
        .perform(&[], 0, "fetch_text", &[Value::text(&url)])
        .expect_err("redirect must not reach metadata");
    assert!(matches!(failure.error, Error::EffectOutOfScope(_)));
    assert_eq!(worker.join().expect("server completes"), 1);
}

#[derive(Debug)]
struct TestResolver {
    addresses: Vec<std::net::SocketAddr>,
    calls: std::sync::atomic::AtomicUsize,
}
impl velme_runtime::FetchResolver for TestResolver {
    fn resolve(&self, _: &str, _: u16) -> std::io::Result<Vec<std::net::SocketAddr>> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(self.addresses.clone())
    }
}

#[test]
fn t18_dns_answers_are_all_checked_before_connecting() {
    for denied in ["169.254.169.254:443", "[fe80::1]:443", "[::ffff:169.254.169.254]:443"] {
        let resolver = Arc::new(TestResolver {
            addresses: vec!["127.0.0.1:443".parse().unwrap(), denied.parse().unwrap()],
            calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let mut config = EffectConfig::default();
        config.fetch.push("example.test".into());
        let handler = RealEffectHandler::new(Arc::new(Grants::new(config, PathBuf::from("."))), 0, 0)
            .with_fetch_resolver(resolver.clone());
        let failure = handler
            .perform(&[], 0, "fetch", &[Value::text("https://example.test/")])
            .expect_err("floor denies a DNS answer");
        assert!(
            matches!(failure.error, Error::EffectOutOfScope(_)),
            "{denied}: {failure:?}"
        );
        assert_eq!(resolver.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    }
}

#[test]
fn t21_rejects_large_header_values() {
    let response = format!(
        "HTTP/1.1 200 OK\r\nX-Large: {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        "a".repeat(16 * 1024 + 1)
    );
    let (handler, url, worker) = server(response, 1);
    let failure = handler
        .perform(&[], 0, "fetch", &[Value::text(&url)])
        .expect_err("header bytes exceed limit");
    assert!(matches!(failure.error, Error::EffectFailed(_)));
    assert_eq!(worker.join().expect("server completes"), 1);
}

#[test]
fn t20_retry_400_is_not_retried() {
    let (handler, url, worker) = server(
        "HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        1,
    );
    let outcome = handler.perform_with_outcome(&[], 0, "fetch_text", &[Value::text(&url)]);
    assert!(matches!(
        outcome.result.expect_err("400 fails").error,
        Error::EffectFailed(_)
    ));
    assert_eq!(outcome.retries, 0);
    assert_eq!(worker.join().expect("server completes"), 1);
}

#[test]
fn t18_redirect_loop_is_bounded() {
    let (handler, url, worker) = server(
        "HTTP/1.1 302 Found\r\nLocation: /again\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        6,
    );
    let failure = handler
        .perform(&[], 0, "fetch_text", &[Value::text(&url)])
        .expect_err("redirect limit");
    assert!(matches!(failure.error, Error::EffectFailed(_)));
    assert_eq!(worker.join().expect("server completes"), 6);
}

#[test]
fn t20_retry_fetch_text_returns_nothing_on_410() {
    let (handler, url, worker) = server("HTTP/1.1 410 Gone\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", 1);
    assert_eq!(
        handler
            .perform(&[], 0, "fetch_text", &[Value::text(&url)])
            .expect("gone"),
        Value::Nothing
    );
    assert_eq!(worker.join().expect("server completes"), 1);
}

#[test]
fn t16_wildcard_grant_does_not_admit_apex() {
    let mut config = EffectConfig::default();
    config.fetch.push("*.example.test".into());
    let handler = RealEffectHandler::new(Arc::new(Grants::new(config, PathBuf::from("."))), 0, 0);
    let failure = handler
        .perform(&[], 0, "fetch", &[Value::text("https://example.test/")])
        .expect_err("wildcard excludes apex");
    assert!(matches!(failure.error, Error::EffectOutOfScope(_)));
}

#[test]
fn t20_retry_retry_after_delta_seconds_replaces_backoff() {
    let (handler, url, worker) = server(
        "HTTP/1.1 503 Unavailable\r\nRetry-After: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        3,
    );
    let clock = Arc::new(TestClock::default());
    let handler = handler.with_fetch_clock(clock.clone());
    let outcome = handler.perform_with_outcome(&[], 0, "fetch_text", &[Value::text(&url)]);
    assert!(matches!(
        outcome.result.expect_err("final 503 fails").error,
        Error::EffectFailed(_)
    ));
    assert_eq!(outcome.retries, 2);
    assert_eq!(
        *clock.sleeps.lock().expect("clock lock"),
        vec![Duration::from_millis(50); 40]
    );
    assert_eq!(worker.join().expect("server completes"), 3);
}

#[test]
fn t20_retry_retries_the_other_retryable_statuses() {
    for status in [429, 502, 504] {
        let response = format!("HTTP/1.1 {status} Retry\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        let (handler, url, worker) = server(response, 3);
        let clock = Arc::new(TestClock::default());
        let outcome =
            handler
                .with_fetch_clock(clock.clone())
                .perform_with_outcome(&[], 0, "fetch_text", &[Value::text(&url)]);
        assert!(matches!(
            outcome.result.expect_err("final status fails").error,
            Error::EffectFailed(_)
        ));
        assert_eq!(outcome.retries, 2);
        assert_eq!(
            *clock.sleeps.lock().expect("clock lock"),
            vec![Duration::from_millis(50); 30]
        );
        assert_eq!(worker.join().expect("server completes"), 3);
    }
}

#[test]
fn t20_retry_http_date_uses_exponential_backoff() {
    let (handler, url, worker) = server(
        "HTTP/1.1 503 Unavailable\r\nRetry-After: Wed, 21 Oct 2015 07:28:00 GMT\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        3,
    );
    let clock = Arc::new(TestClock::default());
    let outcome =
        handler
            .with_fetch_clock(clock.clone())
            .perform_with_outcome(&[], 0, "fetch_text", &[Value::text(&url)]);
    assert!(outcome.result.is_err());
    assert_eq!(outcome.retries, 2);
    assert_eq!(
        *clock.sleeps.lock().expect("clock lock"),
        vec![Duration::from_millis(50); 30]
    );
    assert_eq!(worker.join().expect("server completes"), 3);
}

#[test]
fn t21_decodes_deflate_body() {
    let mut compressor = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    compressor.write_all(b"hello").expect("compress");
    let compressed = compressor.finish().expect("finish deflate");
    let mut response = format!(
        "HTTP/1.1 200 OK\r\nContent-Encoding: deflate\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        compressed.len()
    )
    .into_bytes();
    response.extend_from_slice(&compressed);
    let (handler, url, worker) = server(response, 1);
    assert_eq!(
        handler
            .perform(&[], 0, "fetch_text", &[Value::text(&url)])
            .expect("decode"),
        Value::text("hello")
    );
    assert_eq!(worker.join().expect("server completes"), 1);
}

#[test]
fn t18_credentials_are_not_in_refusal_diagnostics() {
    let handler = RealEffectHandler::new(Arc::new(Grants::new(EffectConfig::default(), PathBuf::from("."))), 0, 0);
    let failure = handler
        .perform(
            &[],
            0,
            "fetch",
            &[Value::text("https://secret:password@example.test/?token=hidden")],
        )
        .expect_err("credentials refused");
    assert!(matches!(failure.error, Error::EffectOutOfScope(_)));
    let diagnostic = format!("{failure:?}");
    assert!(!diagnostic.contains("secret") && !diagnostic.contains("password") && !diagnostic.contains("hidden"));
}

#[test]
fn ac_sec_12_proxy_checks_floor_pins_target_and_honours_environment() {
    if let Ok(mode) = std::env::var("VELME_PROXY_TEST_MODE") {
        let mut config = EffectConfig::default();
        config.fetch.push("sub.example.test".into());
        config.limits.insert("fetch_retries".into(), 0);
        config.options.insert(
            "fetch_proxy".into(),
            serde_json::json!(if mode == "none" { "none" } else { "env" }),
        );
        let address = if mode == "floor" {
            "169.254.169.254:443"
        } else {
            "127.0.0.1:443"
        };
        let resolver = Arc::new(TestResolver {
            addresses: vec![address.parse().unwrap()],
            calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let handler = RealEffectHandler::new(Arc::new(Grants::new(config, PathBuf::from("."))), 0, 0)
            .with_fetch_resolver(resolver.clone())
            .with_proxy_environment(velme_runtime::ProxyEnvironment {
                https_proxy: std::env::var("HTTPS_PROXY")
                    .ok()
                    .or_else(|| std::env::var("https_proxy").ok()),
                no_proxy: std::env::var("NO_PROXY")
                    .ok()
                    .or_else(|| std::env::var("no_proxy").ok()),
            });
        let outcome = handler.perform_with_outcome(&[], 0, "fetch_text", &[Value::text("https://sub.example.test/")]);
        // R-RUN-37: only a request that went through a proxy is marked, and never with its URL.
        assert_eq!(outcome.proxied, matches!(mode.as_str(), "proxy" | "lower"), "{mode}");
        let failure = outcome.result.expect_err("fixture fails after checking the target");
        assert_eq!(
            failure.code().as_str(),
            if mode == "floor" { "VL0803" } else { "VL0608" }
        );
        assert_eq!(resolver.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        return;
    }
    // D-202 (6): another scheme or an unparsable HTTPS_PROXY is VL0608 at the fetch, and an empty one is unset.
    for mode in [
        "proxy",
        "lower",
        "floor",
        "bypass",
        "none",
        "socks",
        "unparsable",
        "empty",
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let proxy = format!("http://{}", listener.local_addr().unwrap());
        let (done, stopped) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline && stopped.try_recv().is_err() {
                if let Ok((mut stream, _)) = listener.accept() {
                    stream.set_nonblocking(false).unwrap();
                    stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                    let mut data = Vec::new();
                    let mut buf = [0; 512];
                    while !data.ends_with(b"\r\n\r\n") {
                        let n = stream.read(&mut buf).unwrap();
                        if n == 0 {
                            break;
                        }
                        data.extend_from_slice(&buf[..n]);
                    }
                    let _ = stream.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n");
                    let n = stream.read(&mut buf).unwrap();
                    data.extend_from_slice(&buf[..n]);
                    return data;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            Vec::new()
        });
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .env_clear()
            .arg("--exact")
            .arg("ac_sec_12_proxy_checks_floor_pins_target_and_honours_environment")
            .arg("--nocapture")
            .env("VELME_PROXY_TEST_MODE", mode);
        // Winsock needs `SystemRoot`, which `env_clear` removes.
        if let Some(root) = std::env::var_os("SystemRoot") {
            command.env("SystemRoot", root);
        }
        if mode == "lower" {
            command.env("https_proxy", &proxy);
        } else if mode == "socks" {
            command.env("HTTPS_PROXY", "socks5://127.0.0.1:9");
        } else if mode == "unparsable" {
            command.env("HTTPS_PROXY", "http://[not a proxy");
        } else if mode == "empty" {
            command.env("HTTPS_PROXY", "");
        } else {
            command.env("HTTPS_PROXY", &proxy);
            // The lowercase decoy shows the uppercase name wins. Windows environment names are case-insensitive, so
            // there it would overwrite `HTTPS_PROXY` itself.
            if !cfg!(windows) {
                command.env("https_proxy", "http://127.0.0.1:9");
            }
        }
        if mode == "bypass" {
            command.env("NO_PROXY", " EXAMPLE.TEST:123 ");
        }
        let mut child = command.spawn().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= deadline {
                child.kill().unwrap();
                panic!("proxy child timed out: {mode}");
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        done.send(()).ok();
        let request = worker.join().unwrap();
        assert!(status.success(), "proxy fixture: {mode}");
        if mode == "proxy" || mode == "lower" {
            assert!(
                request.starts_with(b"CONNECT 127.0.0.1:443 HTTP/1.1\r\n"),
                "{request:?}"
            );
            let end = request.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
            assert_eq!(request.get(end), Some(&0x16), "target TLS handshake follows CONNECT");
        } else {
            assert!(request.is_empty(), "proxy unexpectedly contacted: {mode}");
        }
    }
}

#[test]
fn t20_wait_fetch_max_wait_diagnostic_snapshots() {
    use velme_diagnostics::Span;
    use velme_diagnostics::render::{self, JsonDiagnostic, LineIndex};
    let failure = velme_builtins::execution::Failure::from(Error::EffectLimitExceeded {
        cap_ms: 120_000,
        ceiling: "60 min".into(),
    });
    let diagnostic = failure.diagnostic("Fetch", Span::new(0, 5));
    let human = render::render_human(std::slice::from_ref(&diagnostic), "fetch.velme", Some("fetch"), false);
    let json = serde_json::to_string_pretty(&JsonDiagnostic::new(
        &diagnostic,
        "fetch.velme",
        &LineIndex::new("fetch"),
    ))
    .unwrap();
    insta::assert_snapshot!("vl0609_human", human);
    insta::assert_snapshot!("vl0609_json", json);
}

#[test]
fn t16_fetch_sends_only_user_agent_and_required_host() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("local listener");
    let port = listener.local_addr().unwrap().port();
    let worker = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let mut request = Vec::new();
        let mut bytes = [0; 1024];
        while !request.windows(4).any(|part| part == b"\r\n\r\n") {
            let n = stream.read(&mut bytes).unwrap();
            assert!(n > 0);
            request.extend_from_slice(&bytes[..n]);
        }
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .unwrap();
        String::from_utf8(request).unwrap()
    });
    let mut config = EffectConfig::default();
    config.fetch.push(format!("127.0.0.1:{port}"));
    let handler = RealEffectHandler::new(Arc::new(Grants::new(config, PathBuf::from("."))), 0, 0);
    handler
        .perform(
            &[],
            0,
            "fetch_text",
            &[Value::text(&format!("http://127.0.0.1:{port}/"))],
        )
        .unwrap();
    let request = worker.join().unwrap();
    let mut lines = request.lines();
    assert_eq!(lines.next(), Some("GET / HTTP/1.1"));
    let mut headers: Vec<_> = lines.filter(|line| !line.is_empty()).collect();
    headers.sort_unstable();
    assert_eq!(
        headers,
        vec![
            format!("host: 127.0.0.1:{port}"),
            format!("user-agent: velme/{}", env!("CARGO_PKG_VERSION"))
        ]
    );
}

#[test]
fn ac_sec_16_header_value_latin1_and_body_control_rendering() {
    let response = b"HTTP/1.1 200 OK\r\nX-Value: \xff\r\nContent-Length: 2\r\nConnection: close\r\n\r\na\x1b";
    let (handler, url, worker) = server(response.to_vec(), 1);
    let value = handler
        .perform(&[], 0, "fetch", &[Value::text(&url)])
        .expect("Latin-1 header");
    let rendered = velme_ir::display_value(&value);
    assert!(rendered.contains('ÿ'));
    assert!(!rendered.contains('\x1b'));
    assert!(rendered.contains("\\u001b"));
    assert_eq!(worker.join().expect("server completes"), 1);
}

#[derive(Debug, Default)]
struct FailingResolver(std::sync::atomic::AtomicUsize);
impl velme_runtime::FetchResolver for FailingResolver {
    fn resolve(&self, _: &str, _: u16) -> std::io::Result<Vec<std::net::SocketAddr>> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Err(std::io::Error::other("injected DNS failure"))
    }
}

#[test]
fn r_run_29_dns_failure_retries_and_maps_to_effect_failure() {
    let mut config = EffectConfig::default();
    config.fetch.push("example.test".into());
    let resolver = Arc::new(FailingResolver::default());
    let clock = Arc::new(TestClock::default());
    let handler = RealEffectHandler::new(Arc::new(Grants::new(config, PathBuf::from("."))), 0, 0)
        .with_fetch_resolver(resolver.clone())
        .with_fetch_clock(clock.clone());
    let result = handler.perform_with_outcome(&[], 0, "fetch_text", &[Value::text("https://example.test/")]);
    assert_eq!(result.retries, 2);
    assert_eq!(result.result.expect_err("DNS failure").code().as_str(), "VL0608");
    assert_eq!(resolver.0.load(std::sync::atomic::Ordering::SeqCst), 3);
    assert_eq!(*clock.sleeps.lock().unwrap(), vec![Duration::from_millis(50); 30]);
}

#[test]
fn r_run_29_fetch_timeout_retries_and_maps_to_effect_failure() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let worker = std::thread::spawn(move || {
        let mut workers = Vec::new();
        for _ in 0..3 {
            let (mut stream, _) = listener.accept().unwrap();
            workers.push(std::thread::spawn(move || {
                let mut buf = [0; 1024];
                let _ = stream.read(&mut buf);
                std::thread::sleep(Duration::from_millis(150));
            }));
        }
        for worker in workers {
            worker.join().unwrap();
        }
    });
    let mut config = EffectConfig::default();
    config.fetch.push(format!("127.0.0.1:{port}"));
    config.limits.insert("fetch_timeout".into(), 40);
    let clock = Arc::new(TestClock::default());
    let handler =
        RealEffectHandler::new(Arc::new(Grants::new(config, PathBuf::from("."))), 0, 0).with_fetch_clock(clock.clone());
    let result = handler.perform_with_outcome(
        &[],
        0,
        "fetch_text",
        &[Value::text(&format!("http://127.0.0.1:{port}/"))],
    );
    assert_eq!(result.retries, 2);
    assert_eq!(result.result.expect_err("timeout").code().as_str(), "VL0608");
    assert_eq!(*clock.sleeps.lock().unwrap(), vec![Duration::from_millis(50); 30]);
    worker.join().unwrap();
}

#[test]
fn r_run_29_connection_reset_retries_and_maps_to_effect_failure() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let worker = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut count = 0;
        while count < 3 && Instant::now() < deadline {
            if let Ok((mut stream, _)) = listener.accept() {
                stream.set_nonblocking(false).unwrap();
                stream.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
                std::thread::sleep(Duration::from_millis(10));
                let mut first = [0];
                stream.read_exact(&mut first).unwrap();
                // Closing with the rest of the request unread sends a TCP reset.
                drop(stream);
                count += 1;
            } else {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        count
    });
    let mut config = EffectConfig::default();
    config.fetch.push(format!("127.0.0.1:{port}"));
    let clock = Arc::new(TestClock::default());
    let handler =
        RealEffectHandler::new(Arc::new(Grants::new(config, PathBuf::from("."))), 0, 0).with_fetch_clock(clock.clone());
    let result = handler.perform_with_outcome(
        &[],
        0,
        "fetch_text",
        &[Value::text(&format!("http://127.0.0.1:{port}/"))],
    );
    assert_eq!(result.retries, 2);
    assert_eq!(result.result.expect_err("connection reset").code().as_str(), "VL0608");
    assert_eq!(*clock.sleeps.lock().unwrap(), vec![Duration::from_millis(50); 30]);
    assert_eq!(worker.join().unwrap(), 3);
}

#[test]
fn r_sec_12_redirect_policies_leave_cross_host_302_or_follow_granted_host() {
    let (_unused, target, target_worker) =
        server("HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok", 1);
    let target = target.replace("127.0.0.1", "localhost");
    let target_port = url::Url::parse(&target).unwrap().port().unwrap();
    let response =
        format!("HTTP/1.1 302 Found\r\nLocation: {target}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    let (_unused, source, source_worker) = server(response, 3);
    let source_port = url::Url::parse(&source).unwrap().port().unwrap();
    for policy in ["none", "same-host", "granted-hosts"] {
        let mut config = EffectConfig::default();
        config
            .fetch
            .extend([format!("127.0.0.1:{source_port}"), format!("localhost:{target_port}")]);
        config
            .options
            .insert("fetch_redirects".into(), serde_json::json!(policy));
        let handler = RealEffectHandler::new(Arc::new(Grants::new(config, PathBuf::from("."))), 0, 0);
        if policy == "granted-hosts" {
            assert_eq!(
                handler.perform(&[], 0, "fetch_text", &[Value::text(&source)]).unwrap(),
                Value::text("ok")
            );
        } else {
            let value = handler.perform(&[], 0, "fetch", &[Value::text(&source)]).unwrap();
            let shown = velme_ir::display_value(&value);
            assert!(shown.contains("302"), "{policy}: {shown}");
        }
    }
    assert_eq!(source_worker.join().unwrap(), 3);
    assert_eq!(target_worker.join().unwrap(), 1);
}

const FETCH_SOURCE: &str = "language: velme/0.3

goal Get(url: Text) -> Text?:
    effects fetch
    plan: \"Fetch a URL.\"

goal GetAll(urls: List<Text>) -> List<Text?>:
    effects fetch
    call:
        results = for url in urls: Get(url)
    plan: \"Return the results.\"
";

fn fetch_run(
    name: &str,
    urls: Vec<Value>,
    handler: Arc<dyn EffectHandler>,
    max_ops: u64,
    watchdog: Option<Arc<dyn velme_runtime::Clock>>,
) -> velme_runtime::GoalRun {
    use serde_json::json;
    use velme_test_support::{goal_id, install, program};
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("fetch_scheduler")
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let program = program(FETCH_SOURCE);
    let text = json!({"t": "Text"});
    let optional = json!({"t": "Optional", "of": text});
    for (goal, inputs, output, body) in [
        (
            "Get",
            json!([["url", text]]),
            optional.clone(),
            json!({"kind":"effect", "op":"fetch_text", "args":[{"kind":"input", "name":"url"}]}),
        ),
        (
            "GetAll",
            json!([["urls", {"t":"List", "of":text}]]),
            json!({"t":"List", "of":optional}),
            json!({"kind":"local", "name":"results"}),
        ),
    ] {
        let calls = velme_check::calls(&program, goal_id(&program, goal)).unwrap();
        let ir = json!({"ir_version":velme_ir::IR_VERSION, "builtins_version":velme_builtins::BUILTINS_VERSION, "goal":goal,
            "effects":["fetch"], "types":{"HttpHeader":{"fields":[["name", {"t":"Text"}], ["value", {"t":"Text"}]]}, "HttpResponse":{"fields":[["status", {"t":"Number"}], ["headers", {"t":"List", "of":{"t":"Record", "name":"HttpHeader"}}], ["body", {"t":"Text"}]]}}, "domains":{}, "inputs":inputs, "output":output, "calls":calls, "body":body});
        install(&dir, "fetch.velme", &program, &ir.to_string());
    }
    let goal = goal_id(&program, "GetAll");
    let lock = velme_runtime::Lock::require(&dir).unwrap();
    let registry =
        velme_runtime::Registry::load(&program, goal, "fetch.velme", &lock, &velme_runtime::Store::new(&dir)).unwrap();
    // Kept as `velme trace --record` keeps them, for the tests that read the events.
    let mut options = velme_runtime::Options {
        effects: handler,
        keep_events: true,
        record_events: true,
        ..Default::default()
    }
    .with_jobs(2);
    options.effect_limits.fetch_max_ops = max_ops;
    if let Some(clock) = watchdog {
        options.clock = clock;
    }
    velme_runtime::run_goal(
        &program,
        goal,
        FETCH_SOURCE,
        &registry,
        vec![Value::list(urls)],
        options,
    )
}

#[test]
fn r_run_30_two_for_iterations_share_the_fetch_wait_union() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let clock = Arc::new(TestClock::default());
    let server_clock = clock.clone();
    let worker = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(4);
        let mut streams = Vec::new();
        while streams.len() < 2 && Instant::now() < deadline {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    stream.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
                    let mut buf = [0; 1024];
                    let _ = stream.read(&mut buf);
                    streams.push(stream);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(1)),
                Err(e) => panic!("accept: {e}"),
            }
        }
        assert_eq!(streams.len(), 2, "both requests overlap");
        server_clock.elapsed.fetch_add(300, std::sync::atomic::Ordering::SeqCst);
        for mut stream in streams {
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .unwrap();
            std::thread::sleep(Duration::from_millis(50));
        }
    });
    let mut config = EffectConfig::default();
    config.fetch.push(format!("127.0.0.1:{port}"));
    config.limits.insert("fetch_max_wait".into(), 500);
    let handler =
        RealEffectHandler::new(Arc::new(Grants::new(config, PathBuf::from("."))), 0, 0).with_fetch_clock(clock);
    let url = Value::text(&format!("http://127.0.0.1:{port}/"));
    let run = fetch_run("union", vec![url.clone(), url], Arc::new(handler), 2, None);
    assert_eq!(
        run.result().expect("300 ms union fits 500 ms"),
        Value::list(vec![Value::text("ok"), Value::text("ok")])
    );
    worker.join().unwrap();
}

#[derive(Debug, Default)]
struct WatchClock(std::sync::atomic::AtomicU64);
impl velme_runtime::Clock for WatchClock {
    fn now(&self) -> Duration {
        Duration::from_secs(self.0.load(std::sync::atomic::Ordering::SeqCst))
    }
}

/// The 400 s pass during an unfinished attempt (a 503 that is retried), so the failing case is VL0609 even though a
/// completed response past the limit keeps its outcome (D-202 (8)).
#[test]
fn review_f8_fetch_wait_charges_the_time_the_watchdog_skips() {
    for (limit, should_succeed) in [(500_000, true), (399_999, false)] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let clock = Arc::new(WatchClock::default());
        let fetch_clock = Arc::new(TestClock::default());
        let server_clock = clock.clone();
        let server_fetch_clock = fetch_clock.clone();
        let worker = std::thread::spawn(move || {
            for attempt in 0..if should_succeed { 2 } else { 1 } {
                let (mut stream, _) = listener.accept().unwrap();
                stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                let mut request = [0; 1024];
                assert!(stream.read(&mut request).unwrap() > 0);
                let response: &[u8] = if attempt == 0 {
                    server_clock.0.store(400, std::sync::atomic::Ordering::SeqCst);
                    server_fetch_clock
                        .elapsed
                        .store(400_000, std::sync::atomic::Ordering::SeqCst);
                    b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                } else {
                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                };
                stream.write_all(response).unwrap();
            }
        });
        let mut config = EffectConfig::default();
        config.fetch.push(format!("127.0.0.1:{port}"));
        config.limits.insert("fetch_max_wait".into(), limit);
        let handler = RealEffectHandler::new(Arc::new(Grants::new(config, PathBuf::from("."))), 0, 0)
            .with_fetch_clock(fetch_clock);
        let run = fetch_run(
            "watchdog",
            vec![Value::text(&format!("http://127.0.0.1:{port}/"))],
            Arc::new(handler),
            1,
            Some(clock),
        );
        if should_succeed {
            assert_eq!(
                run.result().expect("watchdog skips fetch time"),
                Value::list(vec![Value::text("ok")])
            );
        } else {
            let diagnostics = run.result().expect_err("fetch wait must charge the same time");
            assert_eq!(diagnostics[0].code.as_str(), "VL0609");
            assert!(diagnostics[0].help.as_deref().unwrap().contains("60 min"));
        }
        worker.join().unwrap();
    }
}

#[test]
fn r_run_29_retries_count_as_one_fetch_operation_in_scheduler() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let worker = std::thread::spawn(move || {
        let until = Instant::now() + Duration::from_secs(4);
        let mut count = 0;
        while count < 3 && Instant::now() < until {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    stream.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
                    let mut buf = [0; 1024];
                    let _ = stream.read(&mut buf);
                    let response = if count < 2 {
                        b"HTTP/1.1 503 Busy\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".as_slice()
                    } else {
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".as_slice()
                    };
                    stream.write_all(response).unwrap();
                    count += 1;
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(1)),
                Err(e) => panic!("accept: {e}"),
            }
        }
        count
    });
    let mut config = EffectConfig::default();
    config.fetch.push(format!("127.0.0.1:{port}"));
    let clock = Arc::new(TestClock::default());
    let handler =
        RealEffectHandler::new(Arc::new(Grants::new(config, PathBuf::from("."))), 0, 0).with_fetch_clock(clock);
    let run = fetch_run(
        "retry_ops",
        vec![Value::text(&format!("http://127.0.0.1:{port}/"))],
        Arc::new(handler),
        1,
        None,
    );
    assert_eq!(
        run.result().expect("retries consume one operation"),
        Value::list(vec![Value::text("ok")])
    );
    assert_eq!(worker.join().unwrap(), 3);
}

#[test]
fn ac_sec_13_wildcard_subdomain_is_admitted_but_apex_and_unnamed_port_are_refused() {
    let mut config = EffectConfig::default();
    config.fetch.extend(["*.example.test".into(), "127.0.0.1".into()]);
    let resolver = Arc::new(FailingResolver::default());
    let clock = Arc::new(TestClock::default());
    let handler = RealEffectHandler::new(Arc::new(Grants::new(config, PathBuf::from("."))), 0, 0)
        .with_fetch_resolver(resolver.clone())
        .with_fetch_clock(clock);
    let allowed = handler
        .perform(&[], 0, "fetch", &[Value::text("https://a.example.test/")])
        .unwrap_err();
    assert_eq!(allowed.code().as_str(), "VL0608");
    assert_eq!(resolver.0.load(std::sync::atomic::Ordering::SeqCst), 3);
    for url in ["https://example.test/", "http://127.0.0.1:1234/"] {
        let denied = handler.perform(&[], 0, "fetch", &[Value::text(url)]).unwrap_err();
        assert_eq!(denied.code().as_str(), "VL0803");
    }
    assert_eq!(resolver.0.load(std::sync::atomic::Ordering::SeqCst), 3);
}

#[test]
fn r_sec_14_same_host_redirect_is_followed() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let worker = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut count = 0;
        while count < 2 && Instant::now() < deadline {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    stream.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
                    let mut buf = [0; 1024];
                    let _ = stream.read(&mut buf);
                    let response = if count == 0 {
                        b"HTTP/1.1 302 Found\r\nLocation: /next\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .as_slice()
                    } else {
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".as_slice()
                    };
                    stream.write_all(response).unwrap();
                    count += 1;
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(1)),
                Err(e) => panic!("accept: {e}"),
            }
        }
        count
    });
    let mut config = EffectConfig::default();
    config.fetch.push(format!("127.0.0.1:{port}"));
    let handler = RealEffectHandler::new(Arc::new(Grants::new(config, PathBuf::from("."))), 0, 0);
    let value = handler
        .perform(
            &[],
            0,
            "fetch_text",
            &[Value::text(&format!("http://127.0.0.1:{port}/"))],
        )
        .unwrap();
    assert_eq!(value, Value::text("ok"));
    assert_eq!(worker.join().unwrap(), 2);
}

fn review_server_limited(
    response: Vec<u8>,
    limit: u64,
    redirect_max: Option<u64>,
) -> (RealEffectHandler, String, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut config = EffectConfig::default();
    config.fetch.push(format!("127.0.0.1:{port}"));
    config.limits.insert("fetch_max_bytes".into(), limit);
    if let Some(max) = redirect_max {
        config
            .options
            .insert("fetch_max_redirects".into(), serde_json::json!(max));
    }
    let handler = RealEffectHandler::new(Arc::new(Grants::new(config, PathBuf::from("."))), 0, 0);
    let worker = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut request = [0; 1024];
        assert!(stream.read(&mut request).unwrap() > 0);
        let _ = stream.write_all(&response);
    });
    (handler, format!("http://127.0.0.1:{port}/"), worker)
}

#[test]
fn review_f2_fetch_text_status_precedes_body_decoding() {
    for response in [
        b"HTTP/1.1 404 Not Found\r\nContent-Encoding: br\r\nContent-Length: 1\r\nConnection: close\r\n\r\nx".to_vec(),
        b"HTTP/1.1 404 Not Found\r\nContent-Length: 5\r\nConnection: close\r\n\r\n12345".to_vec(),
        b"HTTP/1.1 410 Gone\r\nContent-Encoding: br\r\nContent-Length: 1\r\nConnection: close\r\n\r\nx".to_vec(),
    ] {
        let (handler, url, worker) = review_server_limited(response, 2, None);
        assert_eq!(
            handler.perform(&[], 0, "fetch_text", &[Value::text(&url)]).unwrap(),
            Value::Nothing
        );
        worker.join().unwrap();
    }
    let (handler, url, worker) = review_server_limited(
        b"HTTP/1.1 500 Error\r\nContent-Length: 1\r\nConnection: close\r\n\r\n\xff".to_vec(),
        2,
        None,
    );
    let failure = handler.perform(&[], 0, "fetch_text", &[Value::text(&url)]).unwrap_err();
    assert!(format!("{failure:?}").contains("HTTP status 500"));
    worker.join().unwrap();
}

#[test]
fn review_f3_dns_failures_use_fetch_action_for_both_operations() {
    for operation in ["fetch", "fetch_text"] {
        let mut config = EffectConfig::default();
        config.fetch.push("example.test".into());
        config.limits.insert("fetch_retries".into(), 0);
        let handler = RealEffectHandler::new(Arc::new(Grants::new(config, PathBuf::from("."))), 0, 0)
            .with_fetch_resolver(Arc::new(FailingResolver::default()));
        let failure = handler
            .perform(&[], 0, operation, &[Value::text("https://example.test/")])
            .unwrap_err();
        let diagnostic = failure.diagnostic("Get", velme_diagnostics::Span::new(0, 1));
        assert!(
            diagnostic.message.contains("couldn't fetch `"),
            "{}",
            diagnostic.message
        );
    }
}

#[test]
fn review_f4_large_body_has_fetch_limit_help() {
    let (handler, url, worker) = review_server_limited(
        b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\nabc".to_vec(),
        2,
        None,
    );
    let failure = handler.perform(&[], 0, "fetch_text", &[Value::text(&url)]).unwrap_err();
    let diagnostic = failure.diagnostic("Get", velme_diagnostics::Span::new(0, 1));
    assert_eq!(
        diagnostic.help.as_deref(),
        Some("Raise `fetch_max_bytes` in `[effects.limits]`, up to 64 MiB.")
    );
    worker.join().unwrap();
}

#[test]
fn review_f5_zero_redirect_limit_returns_redirect() {
    let (handler, url, worker) = review_server_limited(
        b"HTTP/1.1 302 Found\r\nLocation: /again\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
        10,
        Some(0),
    );
    let value = handler.perform(&[], 0, "fetch", &[Value::text(&url)]).unwrap();
    assert!(velme_ir::display_value(&value).contains("302"));
    worker.join().unwrap();
}

#[test]
fn review_f6_multiple_content_encodings_are_named() {
    let (handler, url, worker) = server(
        "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Encoding: br\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        1,
    );
    let failure = handler.perform(&[], 0, "fetch", &[Value::text(&url)]).unwrap_err();
    assert!(format!("{failure:?}").contains("unsupported Content-Encoding: gzip, br"));
    assert_eq!(worker.join().unwrap(), 1);
}

#[test]
fn review_f7_fetch_wait_help_uses_the_supplied_ceiling() {
    for ceiling in ["30 s", "1500 ms", "60 min"] {
        let failure = velme_builtins::execution::Failure::from(Error::EffectLimitExceeded {
            cap_ms: 100,
            ceiling: ceiling.into(),
        });
        let diagnostic = failure.diagnostic("Get", velme_diagnostics::Span::new(0, 1));
        assert_eq!(
            diagnostic.help.as_deref(),
            Some(format!("Raise `fetch_max_wait` in `[effects.limits]`, up to {ceiling}.").as_str())
        );
    }
}

#[test]
fn review_f1_stop_prevents_following_an_inflight_redirect() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let stopped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let signal = stopped.clone();
    let worker = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let mut request = [0; 1024];
        assert!(stream.read(&mut request).unwrap() > 0);
        signal.store(true, std::sync::atomic::Ordering::SeqCst);
        stream
            .write_all(b"HTTP/1.1 302 Found\r\nLocation: /next\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .unwrap();
        listener.set_nonblocking(true).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        assert!(matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
    });
    let mut config = EffectConfig::default();
    config.fetch.push(format!("127.0.0.1:{port}"));
    let handler = RealEffectHandler::new(Arc::new(Grants::new(config, PathBuf::from("."))), 0, 0);
    let outcome = handler.perform_with_stop(
        &[],
        0,
        "fetch",
        &[Value::text(&format!("http://127.0.0.1:{port}/"))],
        &|| stopped.load(std::sync::atomic::Ordering::SeqCst),
    );
    assert!(matches!(outcome.result.unwrap_err().error, Error::RunStopped));
    worker.join().unwrap();
}

/// A local server answering one connection per response, in order, then calling `after`; a client that hangs up
/// early (a refused response) doesn't fail it. Returns the port and the number of connections served.
fn sequence_server(
    responses: Vec<Vec<u8>>,
    after: impl Fn() + Send + 'static,
) -> (u16, std::thread::JoinHandle<usize>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a local listener");
    listener.set_nonblocking(true).expect("nonblocking listener");
    let port = listener.local_addr().expect("local port").port();
    let worker = std::thread::spawn(move || {
        let until = Instant::now() + Duration::from_secs(3);
        let mut count = 0;
        while count < responses.len() && Instant::now() < until {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream.set_nonblocking(false).expect("blocking stream");
                    stream
                        .set_read_timeout(Some(Duration::from_secs(1)))
                        .expect("read timeout");
                    let mut buffer = [0; 4096];
                    let mut received = Vec::new();
                    while !received.windows(4).any(|window| window == b"\r\n\r\n") {
                        match stream.read(&mut buffer) {
                            Ok(0) | Err(_) => break,
                            Ok(amount) => received.extend_from_slice(&buffer[..amount]),
                        }
                    }
                    // Before the write: the client can't finish ahead of the hook (a release-CI race).
                    after();
                    let _ = stream.write_all(&responses[count]);
                    let _ = stream.flush();
                    count += 1;
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(1))
                }
                Err(error) => panic!("accept: {error}"),
            }
        }
        count
    });
    (port, worker)
}

fn redirect_to(location: &str) -> Vec<u8> {
    format!("HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").into_bytes()
}

fn status_of(value: &Value) -> String {
    velme_ir::display_value(value)
}

/// Answers `localhost` with each address in turn, then the last one again.
#[derive(Debug)]
struct SequenceResolver(std::sync::Mutex<Vec<std::net::SocketAddr>>);
impl velme_runtime::FetchResolver for SequenceResolver {
    fn resolve(&self, _: &str, _: u16) -> std::io::Result<Vec<std::net::SocketAddr>> {
        let mut answers = self.0.lock().expect("resolver lock");
        let answer = if answers.len() > 1 {
            answers.remove(0)
        } else {
            answers[0]
        };
        Ok(vec![answer])
    }
}

/// Architect review O1 (D-202 (9)): in every redirect mode a hop the options won't follow is returned as the 3xx
/// itself with no request to it, and VL0803 is only for a floor target in a mode that would follow it.
#[test]
fn arch_o1_redirect_modes_return_unfollowed_hops_and_refuse_followed_floor_hops() {
    let (other, other_worker) = sequence_server(vec![b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n".to_vec()], || {});
    // (mode, Location, extra grant): each case gets the 302 back after one request and never reaches `other`.
    let cases = [
        ("none", "https://169.254.169.254/".to_owned(), Some("169.254.169.254")),
        (
            "same-host",
            "https://169.254.169.254/".to_owned(),
            Some("169.254.169.254"),
        ),
        ("same-host", format!("http://127.0.0.1:{other}/"), None),
        ("granted-hosts", format!("http://localhost:{other}/"), None),
        ("granted-hosts", "https://169.254.169.254/".to_owned(), None),
        ("granted-hosts", "https://metadata.google.internal/".to_owned(), None),
    ];
    for (mode, location, extra) in cases {
        let (port, worker) = sequence_server(vec![redirect_to(&location)], || {});
        let mut config = EffectConfig::default();
        config.fetch.push(format!("127.0.0.1:{port}"));
        config.fetch.extend(extra.map(str::to_owned));
        config.options.insert("fetch_redirects".into(), serde_json::json!(mode));
        let handler = RealEffectHandler::new(Arc::new(Grants::new(config, PathBuf::from("."))), 0, 0);
        let value = handler
            .perform(&[], 0, "fetch", &[Value::text(&format!("http://127.0.0.1:{port}/"))])
            .unwrap_or_else(|failure| panic!("{mode} -> {location}: {failure:?}"));
        assert!(
            status_of(&value).contains("302"),
            "{mode} -> {location}: {}",
            status_of(&value)
        );
        assert_eq!(worker.join().expect("server completes"), 1, "{mode} -> {location}");
    }
    // The followed floor hops: a granted floor literal under granted-hosts, and a same-host hop whose new DNS answer
    // is on the floor under same-host.
    let (port, worker) = sequence_server(vec![redirect_to("https://169.254.169.254/")], || {});
    let mut config = EffectConfig::default();
    config
        .fetch
        .extend([format!("127.0.0.1:{port}"), "169.254.169.254".to_owned()]);
    config
        .options
        .insert("fetch_redirects".into(), serde_json::json!("granted-hosts"));
    let handler = RealEffectHandler::new(Arc::new(Grants::new(config, PathBuf::from("."))), 0, 0);
    let failure = handler
        .perform(&[], 0, "fetch", &[Value::text(&format!("http://127.0.0.1:{port}/"))])
        .expect_err("granted floor hop");
    assert!(matches!(failure.error, Error::EffectOutOfScope(_)), "{failure:?}");
    assert_eq!(worker.join().expect("server completes"), 1);

    let (port, worker) = sequence_server(vec![redirect_to("/next")], || {});
    let mut config = EffectConfig::default();
    config.fetch.push(format!("localhost:{port}"));
    let resolver = Arc::new(SequenceResolver(std::sync::Mutex::new(vec![
        format!("127.0.0.1:{port}").parse().unwrap(),
        format!("169.254.169.254:{port}").parse().unwrap(),
    ])));
    let handler =
        RealEffectHandler::new(Arc::new(Grants::new(config, PathBuf::from("."))), 0, 0).with_fetch_resolver(resolver);
    let failure = handler
        .perform(&[], 0, "fetch", &[Value::text(&format!("http://localhost:{port}/"))])
        .expect_err("same-host hop resolving to the floor");
    assert!(matches!(failure.error, Error::EffectOutOfScope(_)), "{failure:?}");
    assert!(format!("{failure:?}").contains("fixed floor"), "{failure:?}");
    assert_eq!(worker.join().expect("server completes"), 1);

    // `other` answers one connection and then closes: if a case had reached it, this connection would be refused.
    let mut poke = std::net::TcpStream::connect(("127.0.0.1", other)).expect("no redirect case reached `other`");
    poke.write_all(b"GET / HTTP/1.1\r\n\r\n").expect("poke");
    let _ = poke.read(&mut [0; 64]);
    assert_eq!(other_worker.join().expect("server completes"), 1);
}

/// Architect review M2 (D-202 (8)): when fetch_max_wait runs out, a completed response keeps its outcome.
#[test]
fn arch_m2_completed_response_keeps_its_outcome_past_fetch_max_wait() {
    let clock = Arc::new(TestClock::default());
    let jump = clock.clone();
    let (port, worker) = sequence_server(
        vec![b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec()],
        move || jump.elapsed.store(10_000, std::sync::atomic::Ordering::SeqCst),
    );
    let mut config = EffectConfig::default();
    config.fetch.push(format!("127.0.0.1:{port}"));
    config.limits.insert("fetch_max_wait".into(), 1_000);
    let handler =
        RealEffectHandler::new(Arc::new(Grants::new(config, PathBuf::from("."))), 0, 0).with_fetch_clock(clock.clone());
    let value = handler
        .perform(
            &[],
            0,
            "fetch_text",
            &[Value::text(&format!("http://127.0.0.1:{port}/"))],
        )
        .expect("a completed response keeps its outcome");
    assert_eq!(value, Value::text("ok"));
    assert_eq!(clock.elapsed.load(std::sync::atomic::Ordering::SeqCst), 10_000);
    assert_eq!(worker.join().expect("server completes"), 1);
}

/// Advances the fetch clock past fetch_max_wait while it answers with a floor address.
#[derive(Debug)]
struct ExpiringFloorResolver(Arc<TestClock>);
impl velme_runtime::FetchResolver for ExpiringFloorResolver {
    fn resolve(&self, _: &str, port: u16) -> std::io::Result<Vec<std::net::SocketAddr>> {
        self.0.elapsed.store(10_000, std::sync::atomic::Ordering::SeqCst);
        Ok(vec![std::net::SocketAddr::from(([169, 254, 169, 254], port))])
    }
}

/// Architect review M2 (D-202 (8)): when fetch_max_wait runs out, a VL0803 found after the DNS lookup keeps its
/// outcome instead of becoming VL0609.
#[test]
fn arch_m2_floor_refusal_keeps_vl0803_past_fetch_max_wait() {
    let clock = Arc::new(TestClock::default());
    let mut config = EffectConfig::default();
    config.fetch.push("example.test".into());
    config.limits.insert("fetch_max_wait".into(), 1_000);
    let handler = RealEffectHandler::new(Arc::new(Grants::new(config, PathBuf::from("."))), 0, 0)
        .with_fetch_clock(clock.clone())
        .with_fetch_resolver(Arc::new(ExpiringFloorResolver(clock.clone())));
    let failure = handler
        .perform(&[], 0, "fetch", &[Value::text("https://example.test/")])
        .expect_err("floor refusal");
    assert_eq!(failure.code().as_str(), "VL0803", "{failure:?}");
    assert_eq!(clock.elapsed.load(std::sync::atomic::Ordering::SeqCst), 10_000);
}

/// Architect review C8: a header block ureq refuses itself (past 128 headers or 64 KiB) has R-SEC-18's reason.
#[test]
fn arch_c8_ureq_header_limits_have_the_header_limit_reason() {
    let mut many = String::from("HTTP/1.1 200 OK\r\n");
    for index in 0..129 {
        many.push_str(&format!("x-{index}: a\r\n"));
    }
    many.push_str("Content-Length: 0\r\nConnection: close\r\n\r\n");
    let large = format!(
        "HTTP/1.1 200 OK\r\nx-big: {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        "a".repeat(70 * 1024)
    );
    for response in [many, large] {
        let (port, worker) = sequence_server(vec![response.into_bytes()], || {});
        let mut config = EffectConfig::default();
        config.fetch.push(format!("127.0.0.1:{port}"));
        config.limits.insert("fetch_retries".into(), 0);
        let handler = RealEffectHandler::new(Arc::new(Grants::new(config, PathBuf::from("."))), 0, 0);
        let failure = handler
            .perform(&[], 0, "fetch", &[Value::text(&format!("http://127.0.0.1:{port}/"))])
            .expect_err("headers past the cap");
        assert_eq!(failure.code().as_str(), "VL0608", "{failure:?}");
        assert!(
            format!("{failure:?}").contains("response headers exceed the limit"),
            "{failure:?}"
        );
        assert_eq!(worker.join().expect("server completes"), 1);
    }
}

/// Architect review C9: an empty Content-Encoding is named as `""`.
#[test]
fn arch_c9_empty_content_encoding_is_shown_quoted() {
    let (handler, url, worker) = server(
        "HTTP/1.1 200 OK\r\nContent-Encoding: \r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        1,
    );
    let failure = handler.perform(&[], 0, "fetch", &[Value::text(&url)]).unwrap_err();
    assert!(
        format!("{failure:?}").contains(r#"unsupported Content-Encoding: \"\""#),
        "{failure:?}"
    );
    assert_eq!(worker.join().unwrap(), 1);
}

/// Serves `responses` in order, one connection each, and returns the URL and the number of requests answered.
fn sequence(responses: Vec<&'static str>) -> (String, u16, std::thread::JoinHandle<usize>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a local listener");
    listener.set_nonblocking(true).expect("nonblocking listener");
    let port = listener.local_addr().expect("port").port();
    let worker = std::thread::spawn(move || {
        let until = Instant::now() + Duration::from_secs(3);
        let mut count = 0;
        while count < responses.len() && Instant::now() < until {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream.set_nonblocking(false).expect("blocking stream");
                    stream.set_read_timeout(Some(Duration::from_secs(1))).expect("timeout");
                    let mut request = [0; 4096];
                    let _ = stream.read(&mut request);
                    stream.write_all(responses[count].as_bytes()).expect("response");
                    count += 1;
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(1)),
                Err(e) => panic!("accept: {e}"),
            }
        }
        count
    });
    (format!("http://127.0.0.1:{port}/"), port, worker)
}

/// The scheduler's run of one `Get` of `url` against `responses`, on an injected fetch clock; the run, the total of the
/// waits the clock was asked for, and how many requests were served.
fn served(name: &str, responses: Vec<&'static str>) -> (velme_runtime::GoalRun, Duration, usize) {
    let (url, port, worker) = sequence(responses);
    let mut config = EffectConfig::default();
    config.fetch.push(format!("127.0.0.1:{port}"));
    let clock = Arc::new(TestClock::default());
    let handler =
        RealEffectHandler::new(Arc::new(Grants::new(config, PathBuf::from("."))), 0, 0).with_fetch_clock(clock.clone());
    // One counts toward `fetch_max_ops` however many attempts it took.
    let done = fetch_run(name, vec![Value::text(&url)], Arc::new(handler), 1, None);
    let waited = clock.sleeps.lock().expect("clock lock").iter().sum();
    (done, waited, worker.join().expect("server completes"))
}

const OK: &str = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";
const UNAVAILABLE: &str = "HTTP/1.1 503 Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

/// The `effects[]` of the one `Get` iteration of a run of `GetAll`.
fn event_of(done: &velme_runtime::GoalRun) -> serde_json::Value {
    assert_eq!(
        done.record_events.len(),
        1,
        "one event for one request, however many attempts"
    );
    let trace = done.trace("fetch.velme").to_json();
    let events = trace["goal"]["calls"][0]["run"]["effects"]
        .as_array()
        .expect("effects")
        .clone();
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0],
        done.record_events[0].to_json().unwrap(),
        "the trace and the record show the same event"
    );
    events[0].clone()
}

#[test]
fn ac_run_29_a_retried_fetch_leaves_one_event_with_its_retry_count() {
    // 503, 503, 200: the 200 after waits of 0.5 s and 1 s, one request counted, one event with 2 retries.
    let (done, waited, answered) = served("ac_run_29_retry", vec![UNAVAILABLE, UNAVAILABLE, OK]);
    assert_eq!(done.result().expect("the 200"), Value::list(vec![Value::text("ok")]));
    assert_eq!((waited, answered), (Duration::from_millis(1500), 3));
    let event = event_of(&done);
    assert_eq!(event["op"], "fetch_text");
    assert_eq!(event["retries"], 2);
    assert_eq!(event["path"], serde_json::json!(["results", 0]));
    assert!(event.get("failure").is_none() && event["digest"]["bytes"] == 4);
    // A 404 or a 400 is never retried: its event has no retries to count.
    for (name, status) in [("ac_run_29_404", "404 Not Found"), ("ac_run_29_400", "400 Bad Request")] {
        let response: &'static str =
            Box::leak(format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").into_boxed_str());
        let (done, waited, answered) = served(name, vec![response]);
        assert_eq!((waited, answered), (Duration::ZERO, 1), "{status}");
        assert_eq!(event_of(&done)["retries"], 0, "{status}");
    }
    // `Retry-After: 1` waits 1 s, then the retry shows once.
    let after = "HTTP/1.1 503 Unavailable\r\nRetry-After: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let (done, waited, _) = served("ac_run_29_retry_after", vec![after, OK]);
    assert_eq!(waited, Duration::from_secs(1));
    assert_eq!(event_of(&done)["retries"], 1);
}

#[test]
fn ac_run_30_a_fetch_past_fetch_max_wait_is_vl0609_traced_and_recorded_and_not_watched() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a local listener");
    let port = listener.local_addr().expect("port").port();
    let watchdog = Arc::new(WatchClock::default());
    let server_watchdog = watchdog.clone();
    let worker = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut input = [0; 1024];
        let _ = stream.read(&mut input);
        // 400 s of the watchdog's clock pass while the fetch waits, more than the watchdog's 300 s.
        server_watchdog.0.store(400, std::sync::atomic::Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(150));
    });
    let mut config = EffectConfig::default();
    config.fetch.push(format!("127.0.0.1:{port}"));
    config.limits.insert("fetch_max_wait".into(), 30);
    config.limits.insert("fetch_timeout".into(), 1_000);
    config.limits.insert("fetch_retries".into(), 0);
    let handler = Arc::new(RealEffectHandler::new(
        Arc::new(Grants::new(config, PathBuf::from("."))),
        0,
        0,
    ));
    let url = Value::text(&format!("http://127.0.0.1:{port}/"));
    let done = fetch_run("ac_run_30", vec![url], handler, 256, Some(watchdog));
    let errors = done.result().expect_err("past fetch_max_wait");
    // VL0609 naming the limit, and not the watchdog's VL0603.
    assert_eq!(errors[0].code.as_str(), "VL0609");
    assert!(
        errors[0]
            .help
            .as_deref()
            .is_some_and(|help| help.contains("fetch_max_wait")),
        "{errors:?}"
    );
    assert!(done.reproducible());
    // The failure is an event in the trace and the record, with the cap as data.
    let trace = done.trace("fetch.velme").to_json();
    let event = &trace["goal"]["calls"][0]["run"]["effects"][0];
    assert_eq!(event["failure"], serde_json::json!({"code": "VL0609", "cap_ms": 30}));
    assert_eq!(event["retries"], 0);
    assert_eq!(done.record_events[0].to_json().unwrap(), *event);
    worker.join().expect("server completes");
}
