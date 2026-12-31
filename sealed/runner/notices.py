"""Writes THIRD_PARTY_NOTICES: the license of everything inside the programs that build-runner.sh builds. It runs in
that build (Dockerfile), on the sources it used, and fails if one has no license text or one it doesn't know.

  notices.py CARGO_METADATA_JSON MUSL_COPYRIGHT RUST_DOC_DIR > THIRD_PARTY_NOTICES"""
import collections, html, json, pathlib, re, sys

meta, musl, rust = sys.argv[1:4]
ALLOWED = {"MIT", "Apache-2.0", "Apache-2.0 WITH LLVM-exception", "BSD-2-Clause", "BSD-3-Clause", "ISC", "Zlib", "Unlicense", "0BSD", "CC0-1.0", "BSL-1.0", "Unicode-3.0", "MIT-0"}
texts, missing = collections.OrderedDict(), []


def add(name, *files):
    for f in map(pathlib.Path, files):
        text = f.read_text(errors="replace")
        if f.suffix == ".html":
            text = re.sub(r"\n\s*\n+", "\n\n", html.unescape(re.sub(r"<[^>]+>", "", re.sub(r"(?s)<(style|script|head).*?</\1>", "", text))))
        texts.setdefault(text.strip(), []).append(name)
    if not files:
        missing.append(name)


add("musl, the C library", musl)
add("The Rust standard library and what it contains", *(pathlib.Path(rust) / f for f in ("rust/COPYRIGHT-library.html", "cargo/LICENSE-MIT", "cargo/LICENSE-APACHE")))

m = json.load(open(meta))
packages = {p["id"]: p for p in m["packages"]}
nodes = {n["id"]: n for n in m["resolve"]["nodes"]}
seen, todo = set(), [m["resolve"]["root"]]
while todo:
    i = todo.pop()
    if i not in seen:
        seen.add(i)
        todo += [d["pkg"] for d in nodes[i]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]
bad, siblings, without = [], {}, []
for p in sorted((packages[i] for i in seen), key=lambda p: (p["name"], p["version"])):
    name, root = f'{p["name"]} {p["version"]}', pathlib.Path(p["manifest_path"]).parent
    choices = re.split(r"\s+OR\s+|/", (p["license"] or "").replace("(", "").replace(")", ""))
    if not any(all(x.strip() in ALLOWED for x in c.split(" AND ")) for c in choices):
        bad.append(f'{name}: {p["license"]}')
    # A crate from a repository of several keeps its license at the top.
    files = []
    for d in [root, *root.parents][:4]:
        files = sorted(f for f in d.glob("*") if f.is_file() and re.match(r"(?i)(licen[sc]e|copying|copyright|notice|unlicense)", f.name))
        if files or (d / ".git").exists():
            break
    if files:
        siblings[p["repository"], p["license"]] = files
        add(f'{name} ({p["license"]})', *files)
    else:
        without.append((f'{name} ({p["license"]})', p["repository"], p["license"]))
    if p["name"] == "libaw":
        add("AWBW-Replay-Player, whose unit, terrain and CO data libaw and these programs use", next(d for d in root.parents if (d / "data/replay-player").exists()) / "data/replay-player/LICENSE")
# Some crates leave the text to the others of their repository. Apache's text is the same for everyone.
for name, repository, license in without:
    same = [f for (r, l), f in siblings.items() if l == license and (r == repository or l == "Apache-2.0 WITH LLVM-exception")]
    add(name, *same[0] if same else [])

if missing or bad:
    sys.exit(f"no license text: {missing}\nlicense not in the list: {bad}")
print("The programs that sealed/author uses (runner and opponent) contain the software below.\nEach license is followed by what it covers here.")
for text, names in texts.items():
    print("\n" + "=" * 100 + "\n" + "\n".join(dict.fromkeys(names)) + "\n" + "-" * 100 + "\n" + text)
