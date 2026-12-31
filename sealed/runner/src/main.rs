//! `bot stdio` for a bot packed in this program (payload.rs): one observation a line in, one action a line
//! out (../CONTRACT.md).
//!
//! - kind "wasm": an arena module (docs/bot-abi.md), in the referee's own sandbox with its fuel.
//! - kind "api": a Linux program written for Battle Lab's bot API. It runs beside this one and sends its
//!   requests as lines on its stdout, `{"id", "method", "path", "body"}`, and reads the answers as lines on
//!   its stdin, `{"id", "status", "body"}` (README.md).
use arena::bot::{Fault, Limits, WasmBot};
use libaw::awbw::action_to_contract;
use sealed_runner::{api::Api, payload, view};
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::sync::Arc;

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
        "api" => beside(main),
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

/// Runs the packed program from memory, with its requests and answers on pipes.
fn beside(program: &[u8]) {
    let api = Arc::new(Api::default());
    let (from_bot, to_bot) = start(program);
    let served = api.clone();
    std::thread::spawn(move || {
        let to_bot = Arc::new(std::sync::Mutex::new(to_bot));
        for line in std::io::BufReader::new(from_bot).lines().map_while(Result::ok) {
            let Ok(q) = serde_json::from_str::<Value>(&line) else {
                eprintln!("not a request: {}", line.chars().take(200).collect::<String>());
                continue;
            };
            let (api, to_bot) = (served.clone(), to_bot.clone());
            std::thread::spawn(move || {
                let body = if q["body"].is_null() { vec![] } else { q["body"].to_string().into_bytes() };
                let (status, body) = api.request(q["method"].as_str().unwrap_or(""), q["path"].as_str().unwrap_or(""), &body);
                let mut w = to_bot.lock().unwrap_or_else(|e| e.into_inner());
                let _ = writeln!(w, "{}", json!({"id": q["id"], "status": status, "body": body})).and_then(|_| w.flush());
            });
        }
        eprintln!("the bot's program ended");
        std::process::exit(1);
    });
    serve(|obs| api.decide(obs));
}

#[cfg(target_os = "linux")]
fn start(program: &[u8]) -> (std::fs::File, std::fs::File) {
    use std::os::fd::FromRawFd;
    unsafe {
        let fail = |what: &str| -> ! {
            eprintln!("{what}: {}", std::io::Error::last_os_error());
            std::process::exit(1)
        };
        let fd = libc::memfd_create(c"bot".as_ptr(), libc::MFD_CLOEXEC);
        if fd < 0 {
            fail("memfd_create");
        }
        let mut f = std::fs::File::from_raw_fd(fd);
        if f.write_all(program).is_err() {
            fail("write the bot");
        }
        let (mut a, mut b) = ([0i32; 2], [0i32; 2]);
        if libc::pipe2(a.as_mut_ptr(), libc::O_CLOEXEC) != 0 || libc::pipe2(b.as_mut_ptr(), libc::O_CLOEXEC) != 0 {
            fail("pipe");
        }
        let env: Vec<std::ffi::CString> = std::env::vars().filter_map(|(k, v)| std::ffi::CString::new(format!("{k}={v}")).ok())
            .chain([c"BATTLE_LAB_PIPE=1".to_owned()]).collect();
        let mut envp: Vec<*const libc::c_char> = env.iter().map(|e| e.as_ptr()).collect();
        envp.push(std::ptr::null());
        let argv = [c"bot".as_ptr(), std::ptr::null()];
        match libc::fork() {
            -1 => fail("fork"),
            0 => {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
                libc::dup2(b[0], 0);
                libc::dup2(a[1], 1);
                libc::syscall(libc::SYS_execveat, fd, c"".as_ptr(), argv.as_ptr(), envp.as_ptr(), libc::AT_EMPTY_PATH);
                libc::perror(c"start the bot".as_ptr());
                libc::_exit(127)
            }
            _ => {}
        }
        libc::close(a[1]);
        libc::close(b[0]);
        (std::fs::File::from_raw_fd(a[0]), std::fs::File::from_raw_fd(b[1]))
    }
}

#[cfg(not(target_os = "linux"))]
fn start(_: &[u8]) -> (std::fs::File, std::fs::File) {
    eprintln!("only Linux runs it");
    std::process::exit(1)
}
