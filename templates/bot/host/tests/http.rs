//! The host over real HTTP on localhost: auth, limits, and a whole game played through /act.
//! The bots here are tiny WebAssembly text modules, so the tests need no wasm build; the real
//! module plays the same way (README "Host it" runs it against the arena's example bots).

use arena::bot::{Limits, WasmBot};
use arena::referee::Rules;
use bot_host::*;
use serde_json::{json, Value};
use std::sync::Arc;

const TOKEN: &str = "test-token-0123456789abcdef";
const MAP: &str = include_str!("skirmish.json");

/// Picks the legal action at `index` (0: the first), never asking the host anything.
fn wat(index: i32) -> Vec<u8> {
    format!(r#"(module (memory (export "memory") 1)
        (func (export "arena_alloc") (param i32) (result i32) i32.const 1024)
        (func (export "arena_pick") (param i32) (result i32) i32.const {index}))"#).into_bytes()
}

fn start(index: i32, max_body: usize) -> String {
    let server = Arc::new(tiny_http::Server::http("127.0.0.1:0").unwrap());
    let port = server.server_addr().to_ip().unwrap().port();
    let cfg = Config { token: TOKEN.into(), max_body, name: "test-bot".into() };
    std::thread::spawn(move || serve(server, &wat(index), cfg, 2).unwrap());
    format!("http://127.0.0.1:{port}")
}

fn first_request() -> Value {
    let template: Value = serde_json::from_str(MAP).unwrap();
    request_for(&arena::load_state(MAP).unwrap(), &template, "t", 100)
}

#[test]
fn health_is_open_and_act_needs_the_token() {
    let url = start(0, 2 << 20);
    let http = HttpBot::new(&url, TOKEN);
    let h = http.health().unwrap();
    assert_eq!(h["protocol"], json!({"name": "act", "version": 1}));
    assert_eq!(h["name"], "test-bot");
    let req = first_request();
    assert_eq!(http.post(&req, None).unwrap().0, 401);
    assert_eq!(http.post(&req, Some("test-token-0123456789abcdeX")).unwrap().0, 401);
    assert_eq!(http.post(&req, Some("short")).unwrap().0, 401);
    let (code, v) = http.post(&req, Some(TOKEN)).unwrap();
    assert_eq!(code, 200, "{v}");
    assert!(v["type"].is_string(), "{v}");
}

#[test]
fn big_and_bad_bodies_are_refused() {
    let url = start(0, 4096);
    let http = HttpBot::new(&url, TOKEN);
    assert_eq!(http.post(&first_request(), Some(TOKEN)).unwrap().0, 413);
    assert_eq!(http.post(&json!({"state": "nope"}), Some(TOKEN)).unwrap().0, 400);
    assert_eq!(http.post(&json!({"state": {"gameState": {}}}), Some(TOKEN)).unwrap().0, 400);
}

#[test]
fn a_bad_pick_ends_the_turn() {
    let url = start(1_000_000, 2 << 20);
    let (code, v) = HttpBot::new(&url, TOKEN).post(&first_request(), Some(TOKEN)).unwrap();
    assert_eq!((code, v), (200, json!({"type": "end_turn"})));
}

#[test]
fn plays_a_whole_game_over_http() {
    let url = start(0, 2 << 20);
    let template: Value = serde_json::from_str(MAP).unwrap();
    let s = arena::load_state(MAP).unwrap();
    let mut order: Vec<_> = s.players.iter().collect();
    order.sort_by_key(|p| p.order);
    for (i, seat) in order.iter().map(|p| p.id).enumerate() {
        let mut other = WasmBot::new("other", &wat(0), Limits::default()).unwrap();
        let p = play_http(&s, &template, &HttpBot::new(&url, TOKEN), seat, &mut other, 7 + i as u64, Rules { max_days: 6, ..Rules::default() });
        assert!(p.http_decisions > 6, "seat {seat}: only {} decisions", p.http_decisions);
        assert!(p.http_strikes.is_empty(), "seat {seat}: {:?}", p.http_strikes);
    }
}
