//! bot-runner: checks and plays bot modules that strangers built (docs/hosted-modules.md).
//!
//!   bot-runner            serves on 0.0.0.0:$PORT (default 8080), one request at a time
//!   bot-runner child UID  one module's process (src/child.rs), started by the server
//!   bot-runner probe UID  locks itself down the same way, then tries to get out, and prints what happened
//!
//!   GET  /health
//!   PUT  /module/SHA256   the module's bytes, refused unless they hash to it; kept in memory only
//!   POST /act             X-Module: SHA256, an act v1 request -> {"action", "fault", "ms"}
//!   POST /check           X-Module: SHA256 -> {"ok", "code", "games", "heaviest_turn_fuel", "ms", ...}
//! /act and /check answer 409 {"need": SHA256} when this instance doesn't have the module.
//!
//! It has no secret of its own. Cloud Run lets in only accounts with the invoker role, and passes on who called: with
//! $ONLY (an account's email) set, anyone else is refused here too, such as an account with that role project-wide.
//! It opens no connections and reads no secrets. Everything a module's process says is untrusted: it is
//! capped, parsed, and rebuilt from known codes and numbers (`verdict`, `played`).

mod child;

use serde_json::{json, Value};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::time::{Duration, Instant};

pub const MAX_MODULE: usize = 8 << 20;
const MAX_BODY: usize = 2 << 20;
/// The most one answer from a module's process may be.
pub const MAX_FRAME: usize = 64 << 10;
const KEEP_MODULES: usize = 4;
const KEEP_LIVE: usize = 3;
const COMPILE: Duration = Duration::from_secs(30);
const ACT: Duration = Duration::from_secs(8);
const CHECK: Duration = Duration::from_secs(600);
/// The most memory a module's process may hold, KiB: the sandbox's 64 MiB, the engine and compiling.
const MAX_RSS_KIB: u64 = 600 << 10;

/// Why a module was refused or failed. The relay has a sentence for each; nothing else is passed on.
pub const CODES: &[&str] = &["not_wasm", "import", "exports", "fuel", "trap", "bad_pick", "too_many_actions", "idle", "differs", "heavy", "engine", "slow", "memory", "crashed"];

struct Live {
    sha: String,
    proc: Child,
    to: SyncSender<Vec<u8>>,
    from: Receiver<Option<Vec<u8>>>,
}

impl Drop for Live {
    fn drop(&mut self) {
        let _ = self.proc.kill();
        let _ = self.proc.wait();
    }
}

fn rss_kib(pid: u32) -> u64 {
    let s = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
    s.lines().find_map(|l| l.strip_prefix("VmRSS:")).and_then(|v| v.split_whitespace().next()).and_then(|v| v.parse().ok()).unwrap_or(0)
}

impl Live {
    fn start(sha: &str, wasm: &[u8], uid: u32) -> Result<Live, &'static str> {
        let exe = std::env::current_exe().map_err(|_| "crashed")?;
        let mut cmd = Command::new(exe);
        cmd.arg("child").arg(uid.to_string());
        let mut l = Live::spawn(sha, cmd)?;
        let r = l.ask(wasm, COMPILE)?;
        if r["ok"] == json!(true) { Ok(l) } else { Err(code_of(&r)) }
    }

    fn spawn(sha: &str, mut cmd: Command) -> Result<Live, &'static str> {
        cmd.env_clear().stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).current_dir("/");
        if let Ok(v) = std::env::var("BOT_RUNNER_DEV") {
            cmd.env("BOT_RUNNER_DEV", v);
        }
        let mut proc = cmd.spawn().map_err(|_| "crashed")?;
        let mut stdin = proc.stdin.take().unwrap();
        let mut out = proc.stdout.take().unwrap();
        // Each way holds one frame: a process that floods its output, or never reads its input, blocks only its own two
        // threads, which end when it's killed. The limits in ask() go on counting.
        let (to, frames) = sync_channel::<Vec<u8>>(1);
        std::thread::spawn(move || while let Ok(f) = frames.recv() {
            if child::write_frame(&mut stdin, &f).is_err() {
                return;
            }
        });
        let (tx, from) = sync_channel(1);
        std::thread::spawn(move || loop {
            let f = child::read_frame(&mut out, MAX_FRAME);
            let end = f.is_none();
            if tx.send(f).is_err() || end {
                return;
            }
        });
        Ok(Live { sha: sha.into(), proc, to, from })
    }

    fn ask(&mut self, frame: &[u8], limit: Duration) -> Result<Value, &'static str> {
        // One that speaks before it's asked isn't ours any more.
        if self.from.try_recv().is_ok() {
            return Err("crashed");
        }
        self.to.try_send(frame.to_vec()).map_err(|_| "crashed")?;
        let end = Instant::now() + limit;
        loop {
            match self.from.recv_timeout(Duration::from_millis(50)) {
                Ok(Some(f)) => return serde_json::from_slice(&f).map_err(|_| "crashed"),
                Ok(None) | Err(RecvTimeoutError::Disconnected) => return Err("crashed"),
                Err(RecvTimeoutError::Timeout) => {
                    if rss_kib(self.proc.id()) > MAX_RSS_KIB {
                        return Err("memory");
                    }
                    if Instant::now() > end {
                        return Err("slow");
                    }
                }
            }
        }
    }
}

/// The known code an answer names; anything else is "crashed".
fn code_of(v: &Value) -> &'static str {
    let c = v["code"].as_str().unwrap_or("");
    CODES.iter().find(|k| **k == c).copied().unwrap_or("crashed")
}

/// A check's answer rebuilt from what a module's process said: known codes, known opponents and numbers.
fn verdict(v: &Value) -> Value {
    let n = |k: &str| v[k].as_u64().unwrap_or(0);
    let mut out = json!({"ok": v["ok"] == json!(true), "games": n("games").min(99), "decisions": n("decisions"), "heaviest_turn_fuel": n("heaviest_turn_fuel")});
    if v["ok"] != json!(true) {
        out["code"] = code_of(v).into();
        if let Some(o) = child::OPPONENTS.iter().find(|(o, _, _)| v["against"] == json!(o)) {
            out["against"] = o.0.into();
            out["day"] = n("day").min(999).into();
        }
    }
    out
}

/// An act answer rebuilt the same way. The action is JSON of at most MAX_FRAME, checked by the relay
/// (its shape) and the referee (whether it's legal).
fn played(v: &Value) -> Value {
    let a = if v["action"].is_object() { v["action"].clone() } else { json!({"type": "end_turn"}) };
    json!({"action": a, "fault": if v["code"].is_null() { Value::Null } else { code_of(v).into() }})
}

struct Runner {
    modules: VecDeque<(String, Vec<u8>)>,
    live: VecDeque<Live>,
    next_uid: u32,
}

impl Runner {
    fn put(&mut self, sha: &str, wasm: Vec<u8>) -> bool {
        use sha2::Digest;
        if format!("{:x}", sha2::Sha256::digest(&wasm)) != sha {
            return false;
        }
        self.modules.retain(|(s, _)| s != sha);
        self.modules.push_back((sha.into(), wasm));
        while self.modules.len() > KEEP_MODULES {
            self.modules.pop_front();
        }
        true
    }

    /// Asks the module's process, starting one if it has none. `fresh`: always a new one, alone, ended
    /// afterward. A process that failed to answer is ended, and the next request gets a new one.
    fn ask(&mut self, sha: &str, frame: &[u8], limit: Duration, fresh: bool) -> Option<Result<Value, &'static str>> {
        let i = self.modules.iter().position(|(s, _)| s == sha)?;
        if fresh {
            self.live.clear();
        }
        let mut l = match self.live.iter().position(|l| l.sha == sha) {
            Some(k) => self.live.remove(k).unwrap(),
            None => {
                while self.live.len() >= KEEP_LIVE {
                    self.live.pop_front();
                }
                // Each process has a user id no other has had here, so none can signal or read another.
                self.next_uid += 1;
                match Live::start(sha, &self.modules[i].1, self.next_uid) {
                    Ok(l) => l,
                    Err(e) => return Some(Err(e)),
                }
            }
        };
        let r = l.ask(frame, limit);
        if r.is_ok() && !fresh {
            self.live.push_back(l);
        }
        Some(r)
    }
}

fn respond(req: tiny_http::Request, code: u16, body: Value) {
    let mut r = tiny_http::Response::from_string(body.to_string()).with_status_code(code);
    r.add_header(tiny_http::Header::from_bytes("Content-Type", "application/json").unwrap());
    let _ = req.respond(r);
}

/// The email of the account that Cloud Run let in. It checks X-Serverless-Authorization when there is one, and then passes
/// Authorization on unchecked, whatever it says; else it checks Authorization. The one it checked is the one to read.
/// (Its signature is no sign of that: Cloud Run takes a person's off and leaves a service account's on.)
fn who(headers: &[(String, String)]) -> Option<String> {
    let of = |name: &str| headers.iter().filter(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str()).collect::<Vec<_>>();
    let (first, second) = (of("X-Serverless-Authorization"), of("Authorization"));
    match if first.is_empty() { &second } else { &first }[..] {
        [one] => caller(one),
        _ => None,
    }
}

/// The email in a Google identity token, unchecked.
fn caller(header: &str) -> Option<String> {
    let (scheme, token) = header.split_once(' ')?;
    let body = scheme.eq_ignore_ascii_case("bearer").then(|| token.split('.').nth(1))??;
    let (mut bits, mut n, mut out) = (0u32, 0, vec![]);
    for c in body.bytes().filter(|c| *c != b'=') {
        let v = match c { b'A'..=b'Z' => c - b'A', b'a'..=b'z' => c - b'a' + 26, b'0'..=b'9' => c - b'0' + 52, b'-' => 62, b'_' => 63, _ => return None };
        bits = bits << 6 | v as u32;
        n += 6;
        if n >= 8 {
            n -= 8;
            out.push((bits >> n) as u8);
            bits &= (1 << n) - 1;
        }
    }
    let v: Value = serde_json::from_slice(&out).ok()?;
    (v["email_verified"] == json!(true)).then(|| v["email"].as_str().map(str::to_string))?
}

fn is_sha(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn handle(mut req: tiny_http::Request, run: &mut Runner, only: &str) {
    if !only.is_empty() {
        let h: Vec<_> = req.headers().iter().map(|h| (h.field.to_string(), h.value.to_string())).collect();
        if who(&h).as_deref() != Some(only) {
            return respond(req, 403, json!({"error": "forbidden"}));
        }
    }
    let path = req.url().split('?').next().unwrap_or("").to_string();
    let method = req.method().as_str().to_string();
    if (method.as_str(), path.as_str()) == ("GET", "/health") {
        return respond(req, 200, json!({"ok": true}));
    }
    let put = if method == "PUT" { path.strip_prefix("/module/").map(str::to_string) } else { None };
    let act = method == "POST" && path == "/act";
    if put.is_none() && !act && !(method == "POST" && path == "/check") {
        return respond(req, 404, json!({"error": "not found"}));
    }
    let sha = put.clone().or_else(|| req.headers().iter().find(|h| h.field.equiv("X-Module")).map(|h| h.value.as_str().to_string())).unwrap_or_default();
    if !is_sha(&sha) {
        return respond(req, 400, json!({"error": "which module: its sha256"}));
    }
    let cap = if put.is_some() { MAX_MODULE } else { MAX_BODY };
    let mut body = Vec::new();
    if req.as_reader().take(cap as u64 + 1).read_to_end(&mut body).is_err() || body.len() > cap {
        return respond(req, 413, json!({"error": format!("over {cap} bytes")}));
    }
    if put.is_some() {
        let ok = run.put(&sha, body);
        return respond(req, if ok { 200 } else { 400 }, if ok { json!({"ok": true}) } else { json!({"error": "not the module with that sha256"}) });
    }
    let t0 = Instant::now();
    let frame = if act {
        match serde_json::from_slice::<Value>(&body) {
            Ok(v) => json!({"op": "act", "body": v}),
            Err(_) => return respond(req, 400, json!({"error": "not JSON"})),
        }
    } else {
        json!({"op": "check"})
    };
    let got = run.ask(&sha, frame.to_string().as_bytes(), if act { ACT } else { CHECK }, !act);
    let ms = t0.elapsed().as_millis() as u64;
    let mut out = match got {
        None => return respond(req, 409, json!({"need": sha})),
        Some(Ok(v)) => if act { played(&v) } else { verdict(&v) },
        Some(Err(code)) => if act { json!({"action": {"type": "end_turn"}, "fault": code}) } else { json!({"ok": false, "code": code, "games": 0}) },
    };
    out["ms"] = ms.into();
    // Only codes and numbers are logged.
    println!("{} {} {} ms{}", if act { "act" } else { "check" }, &sha[..12], ms, out["fault"].as_str().or(out["code"].as_str()).map(|c| format!(" {c}")).unwrap_or_default());
    let _ = std::io::stdout().flush();
    respond(req, 200, out)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("child") {
        child::main(args.get(1).and_then(|u| u.parse().ok()).unwrap_or(0));
        return;
    }
    if args.first().map(String::as_str) == Some("probe") {
        #[cfg(target_os = "linux")]
        child::probe(args.get(1).and_then(|u| u.parse().ok()).unwrap_or(0));
        return;
    }
    let port: u16 = std::env::var("PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(8080);
    let server = tiny_http::Server::http(("0.0.0.0", port)).expect("a port to listen on");
    let mut run = Runner { modules: VecDeque::new(), live: VecDeque::new(), next_uid: 20_000 };
    let only = std::env::var("ONLY").unwrap_or_default();
    for req in server.incoming_requests() {
        handle(req, &mut run, &only);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_named_account() {
        // {"email":"a@b.iam","email_verified":true} and the same unverified, as Cloud Run passes them on.
        let ok = "Bearer x.eyJlbWFpbCI6ImFAYi5pYW0iLCJlbWFpbF92ZXJpZmllZCI6dHJ1ZX0.SIGNATURE_REMOVED_BY_GOOGLE";
        assert_eq!(caller(ok).as_deref(), Some("a@b.iam"));
        assert_eq!(caller(&ok.replace("Bearer", "bearer")).as_deref(), Some("a@b.iam"));
        assert_eq!(caller("Bearer x.eyJlbWFpbCI6ImFAYi5pYW0ifQ.y"), None);
        // A caller who has the role but isn't the one, saying it is.
        let me = "bearer x.eyJlbWFpbCI6Im1lIiwiZW1haWxfdmVyaWZpZWQiOnRydWV9.SIGNATURE_REMOVED_BY_GOOGLE";
        let h = |v: &[(&str, &str)]| who(&v.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<Vec<_>>());
        assert_eq!(h(&[("authorization", ok)]).as_deref(), Some("a@b.iam"));
        assert_eq!(h(&[("authorization", ok), ("x-serverless-authorization", me)]).as_deref(), Some("me"));
        assert_eq!(h(&[("x-serverless-authorization", ok), ("x-serverless-authorization", me)]), None);
        assert_eq!(h(&[("authorization", ok), ("x-serverless-authorization", "")]), None);
        // As a service account's arrives, signature and all.
        assert_eq!(h(&[("Authorization", &ok.replace("SIGNATURE_REMOVED_BY_GOOGLE", &"s1-_".repeat(86)))]).as_deref(), Some("a@b.iam"));
        assert_eq!(h(&[]), None);
        for bad in ["", "Bearer", "Bearer x", "Bearer x.!!.y", "Basic x.eyJ9.y"] {
            assert_eq!(caller(bad), None);
        }
    }

    /// A module's process taken over entirely: whatever it writes, or doesn't read, costs one failed answer.
    #[test]
    fn a_process_that_was_taken_over() {
        let run = |script: &str, frame: &[u8]| {
            let mut cmd = Command::new("/bin/sh");
            cmd.arg("-c").arg(script);
            let mut l = Live::spawn("x", cmd).unwrap();
            std::thread::sleep(Duration::from_millis(200));
            let t = Instant::now();
            let r = l.ask(frame, Duration::from_millis(600));
            assert!(t.elapsed() < Duration::from_secs(2), "{script}");
            r
        };
        // Endless output; a frame said to be 4 GB; frames without end, each a good answer; garbage; silence.
        assert_eq!(run("cat /dev/zero", b"{}"), Err("crashed"));
        assert_eq!(run(r"read x; printf '\377\377\377\377'; cat /dev/zero", b"{}\n"), Err("crashed"));
        assert_eq!(run(r"while :; do printf '\002\000\000\000{}'; done", b"{}"), Err("crashed"));
        assert_eq!(run(r"head -c 6 >/dev/null; printf '\002\000\000\000<b'; cat", b"{}"), Err("crashed"));
        assert_eq!(run("exit 0", b"{}"), Err("crashed"));
        assert_eq!(run("sleep 5", b"{}"), Err("slow"));
        // It never reads a question larger than a pipe holds.
        assert_eq!(run("sleep 5", &vec![b' '; 4 << 20]), Err("slow"));
        // And one that behaves is heard.
        assert_eq!(run(r"head -c 6 >/dev/null; printf '\002\000\000\000{}'; sleep 5", b"{}"), Ok(json!({})));
    }

    #[test]
    fn nothing_a_module_says_is_passed_on() {
        let bad = json!({"ok": false, "code": "<script>", "against": "<b>", "day": "x", "note": "hello", "games": 1e9 as u64});
        assert_eq!(verdict(&bad), json!({"ok": false, "code": "crashed", "games": 99, "decisions": 0, "heaviest_turn_fuel": 0}));
        let act = played(&json!({"action": "<b>", "code": "<b>", "extra": "x"}));
        assert_eq!(act, json!({"action": {"type": "end_turn"}, "fault": "crashed"}));
    }
}
