//! With the `python` feature: compiles python/embed.c and links the static CPython in $PYTHON_DIST, a
//! python-build-standalone "noopt+static-full" archive for musl, unpacked (sealed/build-runner.sh pins it).
use std::path::{Path, PathBuf};
use std::process::Command;

/// Left out: screens, terminals, Berkeley DB (its license) and CPython's own test modules.
const OUT: &[&str] = &["_tkinter", "_curses", "_curses_panel", "readline", "_dbm", "_ctypes_test", "_testbuffer", "_testexternalinspection", "_testimportmultiple",
    "_testinternalcapi", "_testmultiphase", "_testsinglephase", "_xxtestfuzz", "xxsubtype"];

fn run(c: &mut Command) {
    assert!(c.status().unwrap_or_else(|e| panic!("{c:?}: {e}")).success(), "{c:?} failed");
}

fn main() {
    println!("cargo:rerun-if-changed=python");
    println!("cargo:rerun-if-env-changed=PYTHON_DIST");
    if std::env::var_os("CARGO_FEATURE_PYTHON").is_none() {
        return;
    }
    let dist = PathBuf::from(std::env::var("PYTHON_DIST").expect("PYTHON_DIST: the unpacked python/ folder"));
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let include = dist.join("install/include/python3.13");
    let config = std::fs::read_to_string(dist.join("build/Modules/config.c")).unwrap();
    let kept: Vec<&str> = config.lines().filter(|l| !OUT.iter().any(|m| l.contains(&format!("PyInit_{m}(")) || l.contains(&format!("\"{m}\"")))).collect();
    std::fs::write(out.join("config.c"), kept.join("\n")).unwrap();
    for (c, o) in [(out.join("config.c"), "config.o"), (PathBuf::from("python/embed.c"), "embed.o")] {
        run(Command::new("gcc").args(["-O2", "-c", "-DPy_BUILD_CORE", "-I"]).arg(&include).arg("-I").arg(include.join("internal")).arg(&c).arg("-o").arg(out.join(o)));
        println!("cargo:rustc-link-arg-bin=python-runner={}", out.join(o).display());
    }
    run(Command::new(dist.join("install/bin/python3.13")).arg("-I").arg("python/freeze.py").arg(out.join("stdlib.bin")));
    let lib = dist.join("build/lib");
    let py = dist.join("install/lib/python3.13/config-3.13-x86_64-linux-musl/libpython3.13.a");
    let arg = |a: &Path| println!("cargo:rustc-link-arg-bin=python-runner={}", a.display());
    arg(Path::new("-Wl,--start-group"));
    arg(&py);
    // The library was built to leave this one to its linker.
    arg(&dist.join("build/Modules/_hacl/Hacl_Hash_SHA2.o"));
    for l in ["bz2", "crypto", "ssl", "expat", "ffi", "lzma", "mpdec", "sqlite3", "uuid", "z"] {
        arg(&lib.join(format!("lib{l}.a")));
    }
    // The C library again: Rust names it before these.
    arg(Path::new("-lc"));
    arg(Path::new("-lm"));
    arg(Path::new("-Wl,--end-group"));
}
