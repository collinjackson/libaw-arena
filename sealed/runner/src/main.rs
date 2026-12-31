//! `bot stdio` for a bot packed in this program (payload.rs): one observation a line in, one action a line
//! out (../CONTRACT.md).
//!
//! It is an arena module (docs/bot-abi.md), in the referee's own sandbox with its fuel.
use arena::bot::{Fault, Limits, WasmBot};
use libaw::awbw::action_to_contract;
use sealed_runner::{payload, view};
use serde_json::{json, Value};
use std::io::{BufRead, Write};

fn main() {
    if std::env::args().nth(1).as_deref() != Some("stdio") {
        eprintln!("usage: bot stdio   (sealed-runner {}; sealed/README.md)", env!("CARGO_PKG_VERSION"));
        std::process::exit(2);
    }
    let Some(p) = payload::own() else {
        eprintln!("no bot is packed in this program: sealed/author does that");
        std::process::exit(2);
    };
    let Some(&main) = p.files.get(&p.main) else { return eprintln!("the packed bot has no {}", p.main) };
    match p.kind.as_str() {
        "wasm" => wasm(main),
        k => eprintln!("this program can't run a bot of kind {k}"),
    }
}

/// Answers each line of stdin with one line of stdout.
fn serve(mut decide: impl FnMut(&Value) -> Value) {
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines().map_while(Result::ok).filter(|l| !l.trim().is_empty()) {
        let action = match serde_json::from_str(&line) {
            Ok(obs) => std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| decide(&obs))).unwrap_or_else(|_| json!({"type": "end_turn", "error": "the runner failed"})),
            Err(_) => json!({"type": "end_turn", "error": "not JSON"}),
        };
        if writeln!(out, "{action}").and_then(|_| out.flush()).is_err() {
            return;
        }
    }
}

fn wasm(module: &[u8]) {
    let mut bot = match WasmBot::new("bot", module, Limits::default()) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    serve(move |obs| {
        let Some(v) = view::view_of(obs) else { return json!({"type": "end_turn", "error": "not a position"}) };
        let end = |why: String| json!({"type": "end_turn", "error": why});
        match bot.act(v).action {
            Ok(Some(a)) => action_to_contract(&a),
            Ok(None) => end("bad pick: not -1 or an index into the legal list".into()),
            Err(Fault::OutOfFuel) => end("out of fuel".into()),
            Err(Fault::Trap(e)) => end(format!("fault: {}", e.chars().take(200).collect::<String>())),
        }
    });
}
