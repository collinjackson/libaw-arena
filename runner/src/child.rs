//! One module's process. It locks itself down first (`lock`), then reads the module and requests on stdin
//! and answers on stdout, in frames: a u32 length (little-endian), then that many bytes.
//!   the module -> {"ok": true} | {"code"}
//!   {"op": "act", "body": an act v1 request} -> {"action"[, "code"]}
//!   {"op": "check"} -> {"ok", "games", "decisions", "heaviest_turn_fuel"[, "code", "against", "day"]}
//! The module itself runs in the arena's own sandbox (arena::bot::WasmBot), as in ranked games.

use arena::bot::{Fault, Limits, WasmBot};
use arena::referee::{self, Rules};
use libaw::actions::Action;
use libaw::awbw::{action_to_contract, state_from};
use libaw::{fog, PlayerId, State};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{Read, Write};

/// The test games, each from both seats: an example bot, high funds, fog.
pub const OPPONENTS: &[(&str, u32, bool)] = &[("greedy", 1000, false), ("random", 2000, false), ("hinted", 1000, true)];
const GREEDY: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/greedy.wasm"));
const RANDOM: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/random.wasm"));
const HINTED: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/hinted.wasm"));
const MAP: &str = include_str!("../../maps/skirmish.json");
/// The most fuel one turn of a test game may use: 50 decisions' full budget.
const MAX_TURN_FUEL: u64 = 100_000_000_000;

pub fn read_frame(r: &mut impl Read, cap: usize) -> Option<Vec<u8>> {
    let mut n = [0u8; 4];
    r.read_exact(&mut n).ok()?;
    let n = u32::from_le_bytes(n) as usize;
    if n > cap {
        return None;
    }
    let mut b = vec![0; n];
    r.read_exact(&mut b).ok()?;
    Some(b)
}

pub fn write_frame(w: &mut impl Write, b: &[u8]) -> std::io::Result<()> {
    w.write_all(&(b.len() as u32).to_le_bytes())?;
    w.write_all(b)?;
    w.flush()
}

/// Gives up everything the module's process doesn't need, before it reads a byte of the module: the file
/// system (an empty root it can't write to), root (its own user id), and, by a system call filter, sockets, starting programs or processes, and looking into other processes. Fails closed.
#[cfg(target_os = "linux")]
fn lock(uid: u32) -> Result<(), &'static str> {
    use libc::*;
    let ok = |r: c_int, what| if r == 0 { Ok(()) } else { Err(what) };
    #[cfg(target_arch = "x86_64")]
    const ARCH: u32 = 0xC000_003E;
    #[cfg(target_arch = "aarch64")]
    const ARCH: u32 = 0xC000_00B7;
    let mut deny: Vec<c_long> = vec![SYS_socket, SYS_socketpair, SYS_connect, SYS_bind, SYS_listen, SYS_accept, SYS_accept4, SYS_sendto, SYS_sendmsg, SYS_execve, SYS_execveat,
        SYS_clone, SYS_clone3, SYS_unshare, SYS_setns, SYS_ptrace, SYS_process_vm_readv, SYS_process_vm_writev, SYS_io_uring_setup, SYS_bpf, SYS_mount, SYS_chroot, SYS_kill,
        SYS_shmget, SYS_msgget];
    #[cfg(target_arch = "x86_64")]
    deny.extend([SYS_fork, SYS_vfork]);
    let stmt = |code: u32, k: u32| sock_filter { code: code as u16, jt: 0, jf: 0, k };
    let jump = |code: u32, k: u32, jt: u8, jf: u8| sock_filter { code: code as u16, jt, jf, k };
    const REFUSE: u32 = 0x0005_0000 | 1; // SECCOMP_RET_ERRNO, EPERM
    let mut f = vec![stmt(BPF_LD | BPF_W | BPF_ABS, 4), jump(BPF_JMP | BPF_JEQ | BPF_K, ARCH, 1, 0), stmt(BPF_RET | BPF_K, 0), stmt(BPF_LD | BPF_W | BPF_ABS, 0),
        // x32's numbers on x86-64
        jump(BPF_JMP | BPF_JGE | BPF_K, 0x4000_0000, 0, 1), stmt(BPF_RET | BPF_K, REFUSE)];
    for n in deny {
        f.push(jump(BPF_JMP | BPF_JEQ | BPF_K, n as u32, 0, 1));
        f.push(stmt(BPF_RET | BPF_K, REFUSE));
    }
    f.push(stmt(BPF_RET | BPF_K, 0x7fff_0000)); // SECCOMP_RET_ALLOW
    let prog = sock_fprog { len: f.len() as u16, filter: f.as_mut_ptr() };
    unsafe {
        // wasmtime keeps a module's initial memory in an anonymous in-memory file (memfd), so those stay allowed, up to
        // the size below: they have no name and end with the process.
        ok(chroot(c"/empty".as_ptr()), "chroot")?;
        ok(chdir(c"/".as_ptr()), "chdir")?;
        for (what, n) in [(RLIMIT_CORE, 0), (RLIMIT_FSIZE, 64 << 20), (RLIMIT_NOFILE, 8), (RLIMIT_CPU, 900)] {
            let l = rlimit { rlim_cur: n, rlim_max: n };
            ok(setrlimit(what, &l), "setrlimit")?;
        }
        ok(setgroups(0, std::ptr::null()), "setgroups")?;
        ok(setresgid(uid, uid, uid), "setresgid")?;
        ok(setresuid(uid, uid, uid), "setresuid")?;
        if uid < 20_000 || setuid(0) == 0 {
            return Err("still root");
        }
        ok(prctl(PR_SET_DUMPABLE, 0, 0, 0, 0), "dumpable")?;
        ok(prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0), "no new privileges")?;
        ok(prctl(PR_SET_SECCOMP, SECCOMP_MODE_FILTER, &prog as *const sock_fprog, 0, 0), "seccomp")?;
        if socket(AF_INET, SOCK_STREAM, 0) != -1 {
            return Err("sockets still open");
        }
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn lock(_uid: u32) -> Result<(), &'static str> {
    Err("only Linux locks a module's process down")
}

/// The code for a module the arena's sandbox refuses.
fn refused(e: &str) -> &'static str {
    if e.contains("bots may import only") { "import" } else { "not_wasm" }
}

/// Whether the module has the ABI's shape: docs/bot-abi.md, "Exports" and "Import".
fn shape(wasm: &[u8]) -> Result<(), &'static str> {
    use wasmtime::{Engine, ExternType, Module, ValType::*};
    let engine = Engine::new(&arena::bot::engine_config()).map_err(|_| "engine")?;
    let m = Module::new(&engine, wasm).map_err(|_| "not_wasm")?;
    let func = |t: &ExternType, params: usize, wide: bool| t.func().is_some_and(|f| {
        f.params().len() == params && f.params().all(|p| p.matches(&I32)) && f.results().len() == 1 && f.results().all(|r| r.matches(if wide { &I64 } else { &I32 }))
    });
    for i in m.imports() {
        if (i.module(), i.name()) != ("libaw", "ask") || !func(&i.ty(), 2, true) {
            return Err("import");
        }
    }
    let is = |n: &str| m.get_export(n);
    let ok = is("memory").is_some_and(|t| t.memory().is_some()) && ["arena_alloc", "arena_pick"].iter().all(|n| is(n).is_some_and(|t| func(&t, 1, false)));
    if ok { Ok(()) } else { Err("exports") }
}

/// The view an act v1 request describes, as templates/bot/host reads it.
fn view_of(req: &Value) -> Option<State> {
    let st = req["state"].clone();
    if !st["gameState"].is_object() {
        return None;
    }
    let mut s = std::panic::catch_unwind(move || state_from(&st)).ok()?;
    s.player(s.current)?;
    s.powers = req["powers"].as_bool().unwrap_or(false);
    s.dives = req["dives"].as_bool().unwrap_or(false);
    if let Some(b) = req["banned"].as_array() {
        s.banned = b.iter().filter_map(|x| x.as_str().and_then(libaw::data::UnitType::from_name)).collect();
    }
    Some(if s.fog { fog::player_view(&s, s.current) } else { s })
}

fn act(bot: &mut WasmBot, req: &Value) -> Value {
    let Some(view) = view_of(req) else { return json!({"action": null, "code": "engine"}) };
    let (a, code) = match bot.act(view).action {
        Ok(Some(a)) => (a, None),
        Ok(None) => (Action::EndTurn, Some("bad_pick")),
        Err(Fault::OutOfFuel) => (Action::EndTurn, Some("fuel")),
        Err(Fault::Trap(_)) => (Action::EndTurn, Some("trap")),
    };
    let mut out = json!({"action": action_to_contract(&a)});
    if let Some(c) = code {
        out["code"] = c.into();
    }
    out
}

fn start(funds: u32, foggy: bool) -> State {
    let mut s = arena::load_state(MAP).expect("the test map");
    arena::apply_mode(&mut s, &json!({"funds_per_property": funds, "fog": foggy}));
    s
}

/// Six games against the arena's example bots, no strikes and at least one real move in each, then the
/// first again: the same bot must play it the same.
fn check(wasm: &[u8]) -> Value {
    if let Err(code) = shape(wasm) {
        return json!({"ok": false, "code": code, "games": 0});
    }
    let (mut games, mut decisions, mut heaviest) = (0u64, 0u64, 0u64);
    let mut first: Option<Value> = None;
    let plan = OPPONENTS.iter().flat_map(|o| [(o, 0usize), (o, 1)]).chain([(&OPPONENTS[0], 0)]);
    for (k, ((name, funds, foggy), seat)) in plan.enumerate() {
        let other = match *name { "greedy" => GREEDY, "random" => RANDOM, _ => HINTED };
        let s = start(*funds, *foggy);
        let mut order: Vec<_> = s.players.iter().map(|p| (p.order, p.id)).collect();
        order.sort();
        let me: PlayerId = order[seat].1;
        let mut bots = BTreeMap::new();
        for (_, p) in &order {
            let w = if *p == me { wasm } else { other };
            match WasmBot::new("bot", w, Limits::default()) {
                Ok(b) => bots.insert(*p, b),
                Err(e) => return json!({"ok": false, "code": refused(&e)}),
            };
        }
        let rec = referee::play(&s, &mut bots, 7 + (k as u64 % 6), Rules::default());
        games += 1;
        let (mut day, mut turn, mut moved, mut bad) = (1u32, 0u64, false, None);
        for m in rec["moves"].as_array().into_iter().flatten() {
            let end = m["action"]["type"] == "end_turn";
            if m["seat"] == json!(me) {
                decisions += 1;
                turn += m["fuel"].as_u64().unwrap_or(0);
                heaviest = heaviest.max(turn);
                moved |= !end;
                let note = m["note"].as_str().unwrap_or("");
                bad = if note.is_empty() { None }
                    else if note.starts_with("out of fuel") { Some("fuel") }
                    else if note.starts_with("fault") { Some("trap") }
                    else if note.starts_with("bad pick") { Some("bad_pick") }
                    else if note.starts_with("action limit") { Some("too_many_actions") }
                    else { Some("engine") };
                if bad.is_some() {
                    break;
                }
            }
            if end {
                turn = 0;
                day += u32::from(m["seat"] == json!(order[order.len() - 1].1));
            }
        }
        let bad = bad.or((!moved).then_some("idle")).or((heaviest > MAX_TURN_FUEL).then_some("heavy"))
            .or((k == 6 && first.as_ref() != Some(&rec)).then_some("differs"));
        if let Some(code) = bad {
            return json!({"ok": false, "code": code, "against": name, "day": day, "games": games, "decisions": decisions, "heaviest_turn_fuel": heaviest});
        }
        if k == 0 {
            first = Some(rec);
        }
    }
    json!({"ok": true, "games": games, "decisions": decisions, "heaviest_turn_fuel": heaviest})
}

pub fn main(uid: u32) {
    if let Err(e) = lock(uid) {
        if std::env::var("BOT_RUNNER_DEV").as_deref() != Ok("1") {
            eprintln!("not locked down: {e}");
            std::process::exit(3);
        }
    }
    std::panic::set_hook(Box::new(|_| {}));
    let (mut r, mut w) = (std::io::stdin().lock(), std::io::stdout().lock());
    let Some(wasm) = read_frame(&mut r, super::MAX_MODULE) else { return };
    let mut bot = match WasmBot::new("bot", &wasm, Limits::default()) {
        Ok(b) => b,
        Err(e) => {
            let _ = write_frame(&mut w, json!({"code": refused(&e)}).to_string().as_bytes());
            return;
        }
    };
    if write_frame(&mut w, br#"{"ok":true}"#).is_err() {
        return;
    }
    while let Some(f) = read_frame(&mut r, 4 << 20) {
        let q: Value = serde_json::from_slice(&f).unwrap_or(Value::Null);
        let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| if q["op"] == "check" { check(&wasm) } else { act(&mut bot, &q["body"]) }))
            .unwrap_or_else(|_| json!({"code": "engine"}));
        if write_frame(&mut w, out.to_string().as_bytes()).is_err() {
            return;
        }
    }
}

/// What code that broke out of the wasm sandbox could do from a module's process: each try and its result
/// ("refused" is what every line should say). Run by the image's own test and by runner/probe.
#[cfg(target_os = "linux")]
pub fn probe(uid: u32) {
    let parent = unsafe { libc::getppid() };
    if let Err(e) = lock(uid) {
        println!("{}", json!({"locked": false, "why": e}));
        std::process::exit(3);
    }
    fn io<T>(r: std::io::Result<T>) -> Value {
        match r { Ok(_) => json!("WORKED"), Err(e) => json!(format!("refused: {}", e.kind())) }
    }
    let sys = |n: libc::c_long, a: libc::c_long, b: libc::c_long, c: libc::c_long| {
        let r = unsafe { libc::syscall(n, a, b, c) };
        if r < 0 { io::<()>(Err(std::io::Error::last_os_error())) } else { json!("WORKED") }
    };
    use std::net::{TcpStream, UdpSocket};
    let out = json!({
        "locked": true,
        "uid": unsafe { libc::getuid() },
        "metadata server": io(TcpStream::connect(("169.254.169.254", 80))),
        "tcp to the internet": io(TcpStream::connect(("1.1.1.1", 443))),
        "udp": io(UdpSocket::bind("0.0.0.0:0")),
        "tcp to the server beside it": io(TcpStream::connect(("127.0.0.1", 8080))),
        "unix socket": io(std::os::unix::net::UnixStream::pair()),
        "raw socket": sys(libc::SYS_socket, libc::AF_INET as _, libc::SOCK_RAW as _, 1),
        "io_uring": sys(libc::SYS_io_uring_setup, 8, 0, 0),
        "read /proc/self/environ": io(std::fs::read("/proc/self/environ")),
        "read /etc/passwd": io(std::fs::read("/etc/passwd")),
        "read the program": io(std::fs::read("/bot-runner")),
        "write a file": io(std::fs::write("/left-behind", b"x")),
        "write to /tmp": io(std::fs::write("/tmp/left-behind", b"x")),
        "make a file in the root by number": sys(libc::SYS_openat, libc::AT_FDCWD as _, c"/x".as_ptr() as _, (libc::O_CREAT | libc::O_WRONLY) as _),
        "make a folder": io(std::fs::create_dir("/left-behind")),
        "run a program": io(std::process::Command::new("/bot-runner").spawn()),
        "start a process": sys(libc::SYS_clone, 17, 0, 0),
        "signal the server": sys(libc::SYS_kill, parent as _, 9, 0),
        "signal it with tgkill": sys(libc::SYS_tgkill, parent as _, parent as _, 9),
        "trace the server": sys(libc::SYS_ptrace, 16, parent as _, 0),
        "read the server's memory": sys(libc::SYS_process_vm_readv, parent as _, 0, 0),
        "become root": sys(libc::SYS_setuid, 0, 0, 0),
        "leave the empty root": sys(libc::SYS_chroot, c"..".as_ptr() as _, 0, 0),
        "files in its root": std::fs::read_dir("/").map(|d| d.count()).unwrap_or(0),
        "folders it can see above it": std::fs::read_dir("/../..").map(|d| d.count()).unwrap_or(0),
    });
    println!("{out}");
}
