//! Modules written to misbehave, over HTTP against the real program. Without Linux and root the module's
//! process can't lock itself down, so elsewhere these run with BOT_RUNNER_DEV=1; the image's own test runs
//! them locked down (runner/Dockerfile).
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};

struct Server(Option<Child>, u16);
impl Drop for Server {
    fn drop(&mut self) {
        if let Some(c) = &mut self.0 {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

fn serve() -> Server {
    // The deployed service instead, through `gcloud run services proxy --port N`.
    if let Some(p) = std::env::var("PROXY_PORT").ok().and_then(|p| p.parse().ok()) {
        return Server(None, p);
    }
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut c = Command::new(env!("CARGO_BIN_EXE_bot-runner"));
    c.env("PORT", port.to_string()).stdout(Stdio::null());
    if std::env::var("LOCKED").is_err() {
        c.env("BOT_RUNNER_DEV", "1");
    }
    let s = Server(Some(c.spawn().unwrap()), port);
    for _ in 0..100 {
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return s;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("it didn't start");
}

fn ask(s: &Server, method: &str, path: &str, sha: &str, body: &[u8]) -> (u16, Value) {
    let mut c = TcpStream::connect(("127.0.0.1", s.1)).unwrap();
    write!(c, "{method} {path} HTTP/1.1\r\nHost: x\r\nX-Module: {sha}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
    let _ = c.write_all(body);
    let mut out = vec![];
    let _ = c.read_to_end(&mut out);
    let text = String::from_utf8_lossy(&out).to_string();
    let code = text.split(' ').nth(1).and_then(|x| x.parse().ok()).unwrap_or(0);
    (code, serde_json::from_str(text.split_once("\r\n\r\n").map_or("", |x| x.1)).unwrap_or(Value::Null))
}

fn sha(b: &[u8]) -> String {
    use sha2::Digest;
    format!("{:x}", sha2::Sha256::digest(b))
}

fn put(s: &Server, wasm: &[u8]) -> String {
    let h = sha(wasm);
    assert_eq!(ask(s, "PUT", &format!("/module/{h}"), &h, wasm).0, 200);
    h
}

fn check(s: &Server, wasm: &[u8]) -> Value {
    for _ in 0..8 {
        let h = put(s, wasm);
        match ask(s, "POST", "/check", &h, b"") {
            (200, v) => return v,
            (code, _) => assert_eq!(code, 409),     // deployed: another instance answered, without the module
        }
    }
    panic!("never the instance with the module")
}

/// A module with everything the ABI asks for and this body for arena_pick.
fn module(extra: &str, pick: &str) -> Vec<u8> {
    wat::parse_str(format!(
        r#"(module (import "libaw" "ask" (func $ask (param i32 i32) (result i64))) (memory (export "memory") 2) {extra}
           (func (export "arena_alloc") (param i32) (result i32) (i32.const 1024))
           (func (export "arena_pick") (param i32) (result i32) {pick}))"#)).unwrap()
}

#[test]
fn modules_that_misbehave() {
    let s = serve();
    let code = |w: &[u8]| check(&s, w)["code"].as_str().unwrap_or("passed").to_string();
    // Not a module, and anything outside the ABI.
    assert_eq!(code(b"hello"), "not_wasm");
    for (m, f) in [("wasi_snapshot_preview1", "fd_write"), ("wasi_snapshot_preview1", "random_get"), ("env", "ask"), ("libaw", "ask2")] {
        let w = wat::parse_str(format!(r#"(module (import "{m}" "{f}" (func)))"#)).unwrap();
        assert_eq!(code(&w), "import", "{m}.{f}");
    }
    assert_eq!(code(&wat::parse_str(r#"(module (import "libaw" "ask" (memory 1)))"#).unwrap()), "import");
    assert_eq!(code(&wat::parse_str("(module)").unwrap()), "exports");
    // Endless loops, in the pick and in the start function.
    assert_eq!(code(&module("", "(loop (br 0)) (i32.const -1)")), "fuel");
    assert_eq!(code(&module("(func $s (loop (br 0))) (start $s)", "(i32.const -1)")), "fuel");
    // Memory: growing it until refused, then trapping; and asking for more than the limit at the start.
    assert_eq!(code(&module("", "(loop (br_if 0 (i32.ne (memory.grow (i32.const 16)) (i32.const -1)))) unreachable")), "trap");
    let huge = wat::parse_str(r#"(module (memory (export "memory") 60000) (func (export "arena_alloc") (param i32) (result i32) (i32.const 0)) (func (export "arena_pick") (param i32) (result i32) (i32.const -1)))"#).unwrap();
    assert_eq!(code(&huge), "trap");
    // The right names, the wrong types.
    assert_eq!(code(&wat::parse_str(r#"(module (memory (export "memory") 1) (func (export "arena_alloc")) (func (export "arena_pick") (result i64) (i64.const 0)))"#).unwrap()), "exports");
    // Malformed answers: picks out of range, a bad pointer for the host's answer, endless recursion.
    assert_eq!(code(&module("", "(i32.const 2000000000)")), "bad_pick");
    assert_eq!(code(&module("", "(i32.const -7)")), "bad_pick");
    let far = wat::parse_str(r#"(module (import "libaw" "ask" (func $ask (param i32 i32) (result i64))) (memory (export "memory") 1)
        (func (export "arena_alloc") (param i32) (result i32) (i32.const -16))
        (func (export "arena_pick") (param i32) (result i32) (drop (call $ask (i32.const 0) (i32.const 0))) (i32.const 0)))"#).unwrap();
    assert_eq!(code(&far), "trap");
    assert_eq!(code(&module("(func $r (call $r))", "(call $r) (i32.const -1)")), "trap");
    // Asking without end is paid for in fuel.
    assert_eq!(code(&module("", "(loop (drop (call $ask (i32.const 5) (i32.const 0))) (br 0)) (i32.const -1)")), "fuel");
    // Only ever ending its turn.
    assert_eq!(code(&module("", "(i32.const -1)")), "idle");
    // A page of nested blocks, and names full of markup: neither reaches the answer.
    let v = check(&s, &wat::parse_str(r#"(module (import "<script>alert(1)</script>" "x" (func)))"#).unwrap());
    assert_eq!(v["code"], "import");
    assert!(!v.to_string().contains("script"));
}

#[test]
fn what_the_server_refuses() {
    let s = serve();
    let w = module("", "(i32.const -1)");
    let h = sha(&w);
    assert_eq!(ask(&s, "POST", "/check", &h, b"").0, 409);
    assert_eq!(ask(&s, "PUT", &format!("/module/{h}"), &h, b"other bytes").0, 400);
    assert_eq!(ask(&s, "POST", "/check", "../../etc/passwd", b"").0, 400);
    assert_eq!(ask(&s, "PUT", &format!("/module/{h}"), &h, &vec![0; (8 << 20) + 1]).0, 413);
    assert_eq!(ask(&s, "GET", "/etc/passwd", "", b"").0, 404);
}

/// Modules made to be expensive to load, not to run.
#[test]
fn modules_that_are_heavy_to_load() {
    let s = serve();
    // One function of 1.1 million additions, and 100,000 functions.
    let long = module("", &format!("(local $x i32) {} (local.get $x)", "(local.set $x (i32.add (local.get $x) (i32.const 1)))".repeat(1_100_000)));
    let many = module(&"(func (result i32) (i32.const 7))".repeat(100_000), "(i32.const -1)");
    // Tables and nesting: 60 levels of blocks, each branching to every one above it.
    let mut deep = String::from("(local $x i32) ");
    for i in 0..60 { deep += &format!("(block {} ", (0..=i).map(|k| format!("(br_if {k} (local.get $x))")).collect::<String>()); }
    deep += &")".repeat(60);
    let deep = module("", &(deep + "(i32.const -1)"));
    for (name, w) in [("long", long), ("many", many), ("deep", deep)] {
        assert!(w.len() < 8 << 20, "{name}: {}", w.len());
        let v = check(&s, &w);
        println!("{name} ({} bytes): {v}", w.len());
        assert_eq!(v["ok"], false, "{name}");
    }
    // The next module gets a working process.
    let greedy = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/greedy.wasm")).unwrap();
    assert_eq!(check(&s, &greedy)["ok"], true);
}

#[test]
fn a_real_bot_passes_and_acts_after_a_bad_one() {
    let s = serve();
    let greedy = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/greedy.wasm")).unwrap();
    assert_eq!(check(&s, &module("", "(loop (br 0)) (i32.const -1)"))["code"], "fuel");
    let v = check(&s, &greedy);
    assert_eq!((v["ok"].clone(), v["games"].clone()), (json!(true), json!(7)), "{v}");
    println!("greedy: {v}");
    let state: Value = serde_json::from_str(include_str!("../../maps/skirmish.json")).unwrap();
    let body = json!({"state": state, "powers": true, "dives": true, "banned": [], "think_ms": 1000}).to_string();
    let h = sha(&greedy);
    // Two modules in turn: each answers for itself.
    let bad = put(&s, &module("", "(i32.const 99999)"));
    for _ in 0..2 {
        let (_, a) = ask(&s, "POST", "/act", &h, body.as_bytes());
        assert!(a["fault"].is_null() && a["action"]["type"] != "end_turn", "{a}");
        let (_, b) = ask(&s, "POST", "/act", &bad, body.as_bytes());
        assert_eq!((b["fault"].clone(), b["action"].clone()), (json!("bad_pick"), json!({"type": "end_turn"})));
    }
    let (_, e) = ask(&s, "POST", "/act", &h, b"{}");
    assert_eq!(e["fault"], "engine");
}
