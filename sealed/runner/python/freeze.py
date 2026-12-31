"""The standard library as compiled code for embed.c: python3 freeze.py OUT. Runs under the same Python the
runner links. Leaves out what can't work without a screen, a disk or a compiler, and the tests."""
import marshal, os, struct, sys, sysconfig

ROOT = sysconfig.get_paths()["stdlib"]
SKIP = {"test", "tests", "idlelib", "tkinter", "turtledemo", "turtle", "lib2to3", "ensurepip", "site-packages", "pydoc_data", "__pycache__", "venv", "curses",
        "dbm", "lib-dynload", "__phello__", "_pyrepl", "antigravity", "this"}
mods = []
for folder, subs, files in os.walk(ROOT):
    rel = os.path.relpath(folder, ROOT)
    parts = [] if rel == "." else rel.split(os.sep)
    subs[:] = sorted(s for s in subs if s not in SKIP and s.isidentifier())
    if parts and "__init__.py" not in files:
        subs[:] = []
        continue
    for f in sorted(files):
        stem, ext = os.path.splitext(f)
        if ext != ".py" or stem in SKIP:
            continue
        name = ".".join(parts if stem == "__init__" else [*parts, stem])
        if not name:
            continue
        with open(os.path.join(folder, f), "rb") as h:
            code = compile(h.read(), f"<python>/{'/'.join([*parts, f])}", "exec", dont_inherit=True)
        mods.append((name, stem == "__init__", marshal.dumps(code)))
with open(sys.argv[1], "wb") as out:
    out.write(struct.pack("<I", len(mods)))
    for name, package, code in mods:
        n = name.encode()
        out.write(struct.pack("<I", len(n)) + n + bytes([package]) + struct.pack("<I", len(code)) + code)
print(len(mods), "modules")
