//! bot-host: the bot's .wasm as a hosted bot (src/lib.rs). See ../README.md, "Host it".
//!
//!   BOT_TOKEN=... bot-host [serve] [BOT.wasm]
//!       Serves act v1 on 0.0.0.0:$PORT (default 8080). BOT.wasm defaults to $BOT_WASM, else
//!       the module build.sh made. BOT_NAME (what /health says), MAX_BODY (bytes, default
//!       2 MiB), THREADS (default 4).
//!   BOT_TOKEN=... bot-host play ENDPOINT --map MAP.json --against OPPONENT.wasm [--seed N] [--days N] [--second]
//!       Checks a running bot end to end: /health answers, /act without the token is refused,
//!       then plays a game through HTTP against OPPONENT.wasm (in the arena's sandbox) and
//!       fails if any of the bot's replies wasn't usable.

use arena::bot::{Limits, WasmBot};
use arena::referee::Rules;
use bot_host::*;
use serde_json::Value;
use std::process::exit;
use std::sync::Arc;

fn die(msg: &str) -> ! {
    eprintln!("bot-host: {msg}");
    exit(2)
}

fn default_wasm() -> String {
    if let Ok(w) = std::env::var("BOT_WASM") {
        return w;
    }
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/wasm32-unknown-unknown/release");
    std::fs::read_dir(&dir).ok().and_then(|d| {
        d.filter_map(|e| e.ok().map(|e| e.path())).find(|p| p.extension().is_some_and(|x| x == "wasm"))
    }).map(|p| p.display().to_string()).unwrap_or_else(|| die("no module: run ../build.sh, or set BOT_WASM"))
}

fn serve_cmd(args: &[String]) {
    let token = token_from_env().unwrap_or_else(|e| die(&e));
    let path = args.first().cloned().unwrap_or_else(default_wasm);
    let wasm = std::fs::read(&path).unwrap_or_else(|e| die(&format!("{path}: {e}")));
    let name = std::env::var("BOT_NAME").unwrap_or_else(|_| {
        std::path::Path::new(&path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
    });
    let num = |k: &str, d: usize| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
    let cfg = Config { token, max_body: num("MAX_BODY", 2 << 20), name };
    let port = num("PORT", 8080);
    let server = Arc::new(tiny_http::Server::http(("0.0.0.0", port as u16)).unwrap_or_else(|e| die(&e.to_string())));
    eprintln!("bot-host: {path} on :{port}, act v1 (POST /act with the bearer token, GET /health)");
    serve(server, &wasm, cfg, num("THREADS", 4)).unwrap_or_else(|e| die(&e));
}

fn play_cmd(args: &[String]) {
    let endpoint = args.first().filter(|a| !a.starts_with("--")).unwrap_or_else(|| die("play ENDPOINT --map MAP.json --against OPPONENT.wasm"));
    let opt = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let token = token_from_env().unwrap_or_else(|e| die(&e));
    let map = opt("--map").unwrap_or_else(|| die("--map MAP.json (e.g. libaw-arena's maps/skirmish.json)"));
    let opp = opt("--against").unwrap_or_else(|| die("--against OPPONENT.wasm (e.g. one of libaw-arena's example bots)"));
    let seed = opt("--seed").and_then(|v| v.parse().ok()).unwrap_or(1);
    let days = opt("--days").and_then(|v| v.parse().ok()).unwrap_or(30);
    let text = std::fs::read_to_string(&map).unwrap_or_else(|e| die(&format!("{map}: {e}")));
    let template: Value = serde_json::from_str(&text).unwrap_or_else(|e| die(&format!("{map}: {e}")));
    let start = arena::load_state(&text).unwrap_or_else(|e| die(&format!("{map}: {e}")));
    let mut order: Vec<_> = start.players.iter().collect();
    order.sort_by_key(|p| p.order);
    let seat = order[if args.iter().any(|a| a == "--second") { 1 } else { 0 }].id;
    let wasm = std::fs::read(&opp).unwrap_or_else(|e| die(&format!("{opp}: {e}")));
    let mut other = WasmBot::new("opponent", &wasm, Limits::default()).unwrap_or_else(|e| die(&e));

    let http = HttpBot::new(endpoint, &token);
    let h = http.health().unwrap_or_else(|e| die(&format!("{endpoint}/health: {e}")));
    println!("health: {h}");
    let probe = request_for(&start, &template, "bot-host-probe", 2000);
    match http.post(&probe, None) {
        Ok((401, _)) | Ok((403, _)) => println!("/act without the token: refused"),
        other => die(&format!("/act without the token should be refused (401), got {other:?}")),
    }
    let p = play_http(&start, &template, &http, seat, &mut other, seed, Rules { max_days: days, ..Rules::default() });
    println!("played: seat {seat} over HTTP, {} decisions, winner {:?}, day {}", p.http_decisions, p.winner, p.day);
    if !p.http_strikes.is_empty() {
        for s in p.http_strikes.iter().take(10) {
            eprintln!("strike: {s}");
        }
        die(&format!("{} of the bot's replies weren't usable", p.http_strikes.len()));
    }
    println!("ok: every reply was a legal action");
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("play") => play_cmd(&args[1..]),
        Some("serve") => serve_cmd(&args[1..]),
        Some("-h") | Some("--help") => println!("{}", include_str!("main.rs").lines().take_while(|l| l.starts_with("//!")).map(|l| l.trim_start_matches("//!")).collect::<Vec<_>>().join("\n")),
        _ => serve_cmd(&args),
    }
}
