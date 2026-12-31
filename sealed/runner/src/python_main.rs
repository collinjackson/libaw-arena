//! `bot stdio` for a Python bot written for Battle Lab's bot API, packed in this program (payload.rs) with a
//! whole static CPython. The bot runs as it is; python/boot.py gives it its files and the API (README.md).
use sealed_runner::{api::Api, payload};
use serde_json::json;
use std::ffi::{c_char, c_int, CStr};
use std::io::{BufRead, Write};
use std::os::fd::FromRawFd;
use std::sync::OnceLock;

static LIB: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/stdlib.bin"));
static BOOT: &str = concat!(include_str!("../python/boot.py"), "\0");
static API: OnceLock<Api> = OnceLock::new();
static BOT: OnceLock<payload::Packed> = OnceLock::new();

extern "C" {
    fn arena_python(lib: *const u8, boot: *const c_char) -> c_int;
}

fn give(b: Vec<u8>, n: *mut usize) -> *mut c_char {
    let b = b.into_boxed_slice();
    unsafe { *n = b.len() };
    Box::into_raw(b) as *mut c_char
}
#[no_mangle]
unsafe extern "C" fn arena_free(p: *mut c_char, n: usize) {
    drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(p as *mut u8, n)));
}
#[no_mangle]
unsafe extern "C" fn arena_request(method: *const c_char, path: *const c_char, body: *const u8, n: usize, out: *mut *mut c_char, out_n: *mut usize) -> u16 {
    let text = |p| CStr::from_ptr(p).to_string_lossy();
    let (status, answer) = std::panic::catch_unwind(|| API.get_or_init(Api::default).request(&text(method), &text(path), std::slice::from_raw_parts(body, n)))
        .unwrap_or_else(|_| (503, json!({"error": {"code": "BOT_INTERNAL_ERROR"}})));
    *out = give(answer.to_string().into_bytes(), out_n);
    status
}
#[no_mangle]
unsafe extern "C" fn arena_file(name: *const c_char, n: *mut usize) -> *const u8 {
    match BOT.get().and_then(|b| b.files.get(CStr::from_ptr(name).to_str().ok()?)) {
        Some(b) => {
            *n = b.len();
            b.as_ptr()
        }
        None => std::ptr::null(),
    }
}
#[no_mangle]
extern "C" fn arena_names(n: *mut usize) -> *mut c_char {
    let names: Vec<&str> = BOT.get().into_iter().flat_map(|b| b.files.keys()).map(String::as_str).collect();
    give(names.join("\n").into_bytes(), n)
}

fn main() {
    let word = std::env::args().nth(1).unwrap_or_default();
    if word != "stdio" && word != "imports" {
        eprintln!("usage: bot stdio|imports   (sealed python-runner {}; sealed/README.md)", env!("CARGO_PKG_VERSION"));
        std::process::exit(2);
    }
    let Some(p) = payload::own().filter(|p| p.kind == "python") else {
        eprintln!("no Python bot is packed in this program: sealed/author does that");
        std::process::exit(2);
    };
    std::env::set_var("ARENA_MAIN", &p.main);
    let _ = BOT.set(p);
    std::env::remove_var("ARENA_IMPORTS");
    if word == "imports" {
        // `sealed/author check` asks which of the bot's imports can't work.
        std::env::set_var("ARENA_IMPORTS", "1");
        std::process::exit(unsafe { arena_python(LIB.as_ptr(), BOOT.as_ptr() as *const c_char) });
    }
    // What the bot prints must not reach the loader, which takes one line for one reply, so the bot's
    // stdout is stderr and its stdin is empty.
    let (input, output) = unsafe {
        let (i, o, mut none) = (libc::dup(0), libc::dup(1), [0; 2]);
        libc::pipe(none.as_mut_ptr());
        libc::dup2(none[0], 0);
        libc::close(none[0]);
        libc::close(none[1]);
        libc::dup2(2, 1);
        for fd in [i, o] {
            libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
        }
        (std::fs::File::from_raw_fd(i), std::fs::File::from_raw_fd(o))
    };
    std::thread::spawn(move || {
        let mut output = output;
        for line in std::io::BufReader::new(input).lines().map_while(Result::ok).filter(|l| !l.trim().is_empty()) {
            let action = std::panic::catch_unwind(|| API.get_or_init(Api::default).decide(&serde_json::from_str(&line).unwrap_or_default()))
                .unwrap_or_else(|_| json!({"type": "end_turn", "error": "the runner failed"}));
            if writeln!(output, "{action}").is_err() {
                break;
            }
        }
        std::process::exit(0);
    });
    let code = unsafe { arena_python(LIB.as_ptr(), BOOT.as_ptr() as *const c_char) };
    eprintln!("the bot's program ended");
    std::process::exit(if code == 0 { 3 } else { 1 });
}
