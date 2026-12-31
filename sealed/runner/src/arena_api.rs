//! `arena-api`: the bot API for a bot that is a container image (../loader/image.go). It is part of the loader.
//!
//! On stdin and stdout it is almost `bot stdio`: one observation a line in, and `{"action", "api_us"}` a line out: the
//! action (../CONTRACT.md), and the microseconds of this decision that weren't the bot's ("The clock", there). The
//! bot's requests come as lines on fd 3, `{"id", "method", "path", "body"}` with the body as text, and the answers go
//! out on fd 4, `{"id", "status", "body"}`. The loader's HTTP server is at the other end of those two.
use sealed_runner::api::Api;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::fd::FromRawFd;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn main() {
    // Nothing else in this program uses these two.
    let (requests, answers) = unsafe { (std::fs::File::from_raw_fd(3), std::fs::File::from_raw_fd(4)) };
    let api = Arc::new(Api::default());
    let served = api.clone();
    std::thread::spawn(move || {
        let answers = Arc::new(Mutex::new(answers));
        for line in BufReader::new(requests).lines().map_while(Result::ok) {
            let Ok(q) = serde_json::from_str::<Value>(&line) else { continue };
            let (api, answers) = (served.clone(), answers.clone());
            std::thread::spawn(move || {
                let s = |k: &str| q[k].as_str().unwrap_or("");
                let ask = || api.request(s("method"), s("path"), s("body").as_bytes());
                let (status, body) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(ask)).unwrap_or((500, json!({"error": {"code": "BOT_INTERNAL_ERROR"}})));
                let line = format!("{}\n", json!({"id": q["id"], "status": status, "body": body}));
                let _ = answers.lock().unwrap_or_else(|e| e.into_inner()).write_all(line.as_bytes());
            });
        }
        std::process::exit(1);
    });
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines().map_while(Result::ok).filter(|l| !l.trim().is_empty()) {
        let start = Instant::now();
        let (action, bot) = match serde_json::from_str(&line) {
            Ok(obs) => std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| api.decide_timed(&obs))).unwrap_or_else(|_| (json!({"type": "end_turn", "error": "the bot API failed"}), Duration::ZERO)),
            Err(_) => (json!({"type": "end_turn", "error": "not JSON"}), Duration::ZERO),
        };
        let api = start.elapsed().saturating_sub(bot).as_micros() as u64;
        if writeln!(out, "{}", json!({"action": action, "api_us": api})).and_then(|_| out.flush()).is_err() {
            return;
        }
    }
}
