//! Real effect handlers below the widest accepted recursion (runtime/31 §6, D-204).
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value as Json, json};
use velme_builtins::effect::{EffectHandler, EffectOutcome, InvocationStep, StopCheck};
use velme_builtins::execution::{Interrupt, Limits};
use velme_builtins::{BUILTINS_VERSION, Value};
use velme_test_support::ir_json::{apply, binary, builtin, condition, function, input, letfn, literal, local, number};
use velme_test_support::{goal_id, program, valid_ir};
use velme_wasm::{MAX_FN_LOCALS, Sandbox, emit};

use crate::{EffectConfig, Grants, RealEffectHandler};

#[derive(Debug)]
struct Headroom {
    real: RealEffectHandler,
    calls: Mutex<Vec<String>>,
}

impl EffectHandler for Headroom {
    #[inline(never)]
    fn perform_with_stop(
        &self,
        path: &[InvocationStep],
        ordinal: u64,
        op: &str,
        args: &[Value],
        stop: &StopCheck<'_>,
    ) -> EffectOutcome {
        // Keep an extra 512 KiB live across TLS/gzip and cap-std, below all 256 WASM frames. Merely completing
        // the call without this reserve would not demonstrate native stack headroom (D-204).
        let reserve = [0_u8; 512 * 1024];
        std::hint::black_box(&reserve);
        let outcome = self.real.perform_with_stop(path, ordinal, op, args, stop);
        assert_eq!(outcome.result, Ok(Value::text("stack headroom")), "{op}");
        self.calls.lock().expect("calls").push(op.to_owned());
        std::hint::black_box(&reserve);
        outcome
    }
}

fn wide(items: usize, url: &str) -> Json {
    let effect = |op: &str, arg: &str| json!({"kind":"effect", "op":op, "args":[{"kind":"literal", "type":{"t":"Text"}, "value":arg}]});
    let base = json!({"kind":"let", "bind":[
        ["read", effect("read_text", "data/a")],
        ["fetch", effect("fetch_text", url)]
    ], "body":literal(0)});
    let mut nested = apply("wide", &[binary("sub", local("k"), literal(1)), local("z")]);
    for _ in 0..velme_ir::limits::MAX_FN_DEPTH - 6 {
        nested = builtin("clamp", &[local("k"), local("z"), nested]);
    }
    let mut values: Vec<_> = (1..=items)
        .map(|i| binary("add", local("k"), literal(i as i64)))
        .collect();
    values.push(nested);
    let body = condition(
        binary("le", local("k"), literal(0)),
        base,
        builtin("sum", &[json!({"kind":"list", "of":number(), "items":values})]),
    );
    letfn(
        &[function("wide", &[("k", number()), ("z", number())], number(), body)],
        apply("wide", &[input("n"), literal(0)]),
    )
}

fn real_handlers() -> (
    tempfile::TempDir,
    RealEffectHandler,
    String,
    std::thread::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("local server");
    listener.set_nonblocking(true).expect("nonblocking accept");
    let port = listener.local_addr().expect("address").port();
    let url = format!("https://localhost:{port}/");
    let rcgen::CertifiedKey { cert, signing_key } =
        rcgen::generate_simple_self_signed(vec!["localhost".into(), "127.0.0.1".into()]).expect("test certificate");
    let root = ureq::tls::Certificate::from_pem(cert.pem().as_bytes()).expect("root");
    let key = rustls::pki_types::PrivatePkcs8KeyDer::from(signing_key.serialize_der());
    let tls = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .expect("protocols")
        .with_no_client_auth()
        .with_single_cert(vec![cert.der().clone()], key.into())
        .expect("TLS config");
    let server = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(30);
        let socket = loop {
            match listener.accept() {
                Ok((socket, _)) => break socket,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(5))
                }
                Err(e) => panic!("TLS accept: {e}"),
            }
        };
        socket.set_nonblocking(false).expect("blocking TLS socket");
        socket
            .set_read_timeout(Some(Duration::from_secs(10)))
            .expect("read timeout");
        socket
            .set_write_timeout(Some(Duration::from_secs(10)))
            .expect("write timeout");
        let session = rustls::ServerConnection::new(Arc::new(tls)).expect("TLS session");
        let mut stream = rustls::StreamOwned::new(session, socket);
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") && request.len() < 8192 {
            let mut byte = [0];
            stream.read_exact(&mut byte).expect("request");
            request.push(byte[0]);
        }
        assert!(request.ends_with(b"\r\n\r\n"), "bounded request header");
        let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gzip.write_all(b"stack headroom").expect("gzip");
        let body = gzip.finish().expect("gzip body");
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .expect("response");
        stream.write_all(&body).expect("body");
        stream.flush().expect("flush");
    });
    // P4p R1 finding 4: isolate simultaneous runs and clean up even when an assertion panics.
    let parent = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp");
    std::fs::create_dir_all(&parent).expect("scratch parent");
    let scratch = tempfile::Builder::new()
        .prefix("p4p-stack-")
        .tempdir_in(parent)
        .expect("scratch directory");
    let dir = scratch.path().to_path_buf();
    std::fs::create_dir_all(dir.join("data")).expect("directory");
    std::fs::write(dir.join("data/a"), "stack headroom").expect("file");
    let mut config = EffectConfig {
        read: vec!["data".into()],
        fetch: vec![format!("localhost:{port}")],
        ..EffectConfig::default()
    };
    // P4p R1 finding 5: exercise the real fetch_proxy option without inheriting a host proxy.
    config.options.insert("fetch_proxy".into(), json!("none"));
    let mut grants = Grants::new(config, dir.clone());
    grants.test_fetch_roots = vec![root];
    let handler = RealEffectHandler::for_run(Arc::new(grants), 0, 0);
    (scratch, handler, url, server)
}

#[test]
fn p4p_arch_finding_3_real_handlers_fit_below_the_maximum_wasm_stack() {
    let (_scratch, handler, url, server) = real_handlers();
    let stack_bytes = Sandbox::effect_handler_stack_bytes();
    let thread = std::thread::Builder::new()
        .name(format!("effect-handlers-{stack_bytes}-bytes"))
        .stack_size(stack_bytes)
        .spawn(move || {
            for (op, argument) in [("read_text", "data/a"), ("fetch_text", url.as_str())] {
                let result = handler.perform(&[], 0, op, &[Value::Text(argument.into())]);
                assert_eq!(result.expect(op), Value::Text("stack headroom".into()));
            }
        })
        .expect("bounded handler thread");
    thread.join().expect("handlers within the stack budget");
    server.join().expect("TLS server");
}

#[test]
fn d_204_read_and_tls_gzip_fetch_have_headroom_below_256_widest_frames() {
    let (_scratch, real, url, server) = real_handlers();
    let handler = Arc::new(Headroom {
        real,
        calls: Mutex::new(Vec::new()),
    });
    let p = program("goal G(n: Number) -> Number:\n    effects read, fetch\n    plan: \"Exercise the stack.\"\n");
    let (types, domains) = velme_ir::goal_tables(&p, goal_id(&p, "G")).expect("tables");
    let make = |items| {
        valid_ir(
            &p,
            &json!({"effects":["fetch","read"], "ir_version":velme_ir::IR_VERSION,
        "builtins_version":BUILTINS_VERSION, "goal":"G", "types":types, "domains":domains,
        "inputs":[["n",number()]], "output":number(), "body":wide(items, &url)})
            .to_string(),
        )
    };
    let (mut fits, mut over) = (1, MAX_FN_LOCALS / 2 + 1);
    assert!(emit(&make(fits)).is_ok());
    assert!(emit(&make(over)).is_err());
    while over - fits > 1 {
        let mid = usize::midpoint(fits, over);
        if emit(&make(mid)).is_ok() {
            fits = mid;
        } else {
            over = mid;
        }
    }
    assert!(
        fits * 2 + 32 >= MAX_FN_LOCALS,
        "{fits} items must exercise the local limit"
    );
    let module = emit(&make(fits)).expect("widest module");
    let loaded = Sandbox::new(None).expect("sandbox").load(&module).expect("load");
    let run = loaded.run_with_effects(
        &[Value::Number(255_i64.into())],
        Limits::SYSTEM,
        &Interrupt::new(|| false),
        (Some(handler.clone()), Vec::new()),
    );
    server.join().expect("TLS server");
    assert!(run.result.is_ok(), "{:?}", run.result);
    assert_eq!(run.backstop, None);
    assert_eq!(*handler.calls.lock().expect("calls"), ["read_text", "fetch_text"]);
}
