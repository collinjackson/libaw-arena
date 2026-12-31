#!/usr/bin/env python3
"""Gather every open bot in bots.json into bots/out/NAME.wasm, and write
bots/out/manifest.json: [{name, wasm, repo, commit, sha256}], which `arena round-robin
--manifest` reads.

A submitted bot is {"name", "repo", "commit", "wasm", "sha256"}: its owner builds the module and
publishes it in their own repo, and the arena downloads it and refuses it unless its sha256
matches. Nothing of theirs is built or run here outside the sandbox. repo is
https://github.com/OWNER/REPO, commit the full 40-hex commit of the source it was built from (for
readers; not built), and wasm a URL in that same repo: a release asset
(https://github.com/OWNER/REPO/releases/download/TAG/FILE.wasm) or a file at a commit
(https://raw.githubusercontent.com/OWNER/REPO/COMMIT/PATH.wasm). A module built from that commit
for an owner who published none may be a release asset of this repo instead.

An example bot in this repo is {"name", "repo": "", "commit": "", "path"} and is built here from
path, at this repo's own commit.

Modules are kept in bots/cache/ (downloads by sha256; example builds by the last commit that
touched the bot or the SDK, and the Rust toolchain), which the workflows keep between runs.

Usage: scripts/build_registry.py [--only NAME,...] [--changed-since REF] [--check]
  --check validates bots.json without building.
  --changed-since REF builds the bots whose entries differ from bots.json at git REF, plus this
  repo's own example bots to play them against (a pull request's check).
"""
import hashlib, json, os, re, shutil, subprocess, sys, urllib.request

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
NAME = re.compile(r"^[a-z0-9][a-z0-9_-]{0,31}$")
REPO = re.compile(r"^https://github\.com/[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$")
SHA = re.compile(r"^[0-9a-f]{40}$")
PATH = re.compile(r"^(\.|[A-Za-z0-9_.-]+(/[A-Za-z0-9_.-]+)*)$")
HASH = re.compile(r"^[0-9a-f]{64}$")
SEG = r"[A-Za-z0-9_.+-]+"
WASM = re.compile(r"^https://(?:github\.com/(?P<o1>[A-Za-z0-9_.-]+)/(?P<r1>[A-Za-z0-9_.-]+)/releases/download/" + SEG + "/" + SEG
                  + r"|raw\.githubusercontent\.com/(?P<o2>[A-Za-z0-9_.-]+)/(?P<r2>[A-Za-z0-9_.-]+)/[0-9a-f]{40}(?:/" + SEG + ")+)$")
# The arena may host the module itself, built from the entry's repo and commit.
ARENA = "https://github.com/collinjackson/libaw-arena"
MAX_WASM = 32 << 20
EXAMPLE = {"name", "repo", "commit", "path"}
SUBMITTED = {"name", "repo", "commit", "wasm", "sha256"}
# Hosted bots: bots their owners run on their own servers, which the arena calls over the network
# (the API league, not live yet). Nothing here builds, downloads or runs them, and they never enter
# this repo's round-robin. Auth tokens are never in the registry: the arena sends each bot its
# token privately, in an Authorization header (docs/act-v1.md).
HOSTED_NEEDS = {"name", "title", "owner", "endpoint", "protocol", "source", "style"}
HOSTED = HOSTED_NEEDS | {"awbw_username", "verified", "commit"}
# A hosted bot with a public source may name the commit it runs ("commit", the full 40-hex id, as for
# a submitted WASM bot); a verified one must, so its source link opens the code that was sealed.
# A sealed bot with no server of its own (it plays only where the arena runs it, verified) leaves out
# endpoint and protocol: it speaks the loader's `bot stdio` (sealed/CONTRACT.md), not act.
SEALED_ONLY_NEEDS = HOSTED_NEEDS - {"endpoint", "protocol"} | {"verified"}
# A verified hosted bot (docs/submitting.md#getting-verified): the arena runs it itself, sandboxed in
# Confidential Space by the published loader (sealed/), with a signed transcript of every game.
# "sealed": true says its author sealed it (encrypted to their own key, released only to the loader);
# that's the only kind the loader runs so far. Only public values: the bundle's commitment and
# ciphertext hash (what `seal` prints), the loader digest the key is released to, the date of this
# commitment, and optionally where its games' signed transcripts are published. Never the owner's
# project, key, pool or bucket: those reach the operator privately.
# The loader must be an approved one, listed in sealed/LOADERS (sealed/README.md, "Approved loaders").
VERIFIED_NEEDS = {"sealed", "commitment", "ciphertext", "loader", "since"}
VERIFIED = VERIFIED_NEEDS | {"transcripts"}
DIGEST = re.compile(r"^sha256:[0-9a-f]{64}$")
# The protocols a hosted bot may speak, by name: the versions known and the URL scheme its endpoint uses.
PROTOCOLS = {"act": ({1}, "https")}
OWNER = re.compile(r"^[A-Za-z0-9](?:[A-Za-z0-9]|-(?=[A-Za-z0-9])){0,38}$")   # a GitHub username
HOST = re.compile(r"^(?=.{1,253}$)(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z][a-z0-9-]{0,61}[a-z0-9]$")
# AWBW publishes no username rules. Its players' names (in replays) are 2-27 characters of any
# script, with spaces and punctuation, so this allows printable text up to 30 characters, single
# spaces inside only, and none of < > " (never seen; unsafe in a page).
AWBW_USER = re.compile(r'^(?=.{1,30}$)[^\s<>"](?:[^\s<>"]| (?! ))*(?<! )$')


def endpoint_problem(url, scheme, field="endpoint"):
    """Why a hosted bot's endpoint (or another public URL, named field) isn't acceptable, or None:
    SCHEME://HOST[:PORT][/PATH] on a public DNS name, with no credentials, query or fragment
    (secrets don't go in URLs)."""
    from urllib.parse import urlsplit
    if not isinstance(url, str) or not url.isascii() or any(c.isspace() for c in url):
        return f"{field} must be a {scheme}:// URL"
    try:
        u = urlsplit(url)
        u.port
    except ValueError:
        return f"{field} must be a {scheme}:// URL"
    if u.scheme != scheme or not u.netloc:
        return f"{field} must be a {scheme}:// URL"
    if "@" in u.netloc:
        return f"{field} must not hold credentials (user:password@)"
    if u.query or u.fragment or "?" in url or "#" in url:
        return f"{field} must not have a query or fragment: no tokens or secrets in the URL"
    if not HOST.match(u.hostname or "") or u.hostname.endswith(".localhost"):
        return f"{field} must be on a public DNS name (not an IP address or localhost)"
    return None


LOADERS = os.path.join(ROOT, "sealed", "LOADERS")
COMMIT = re.compile(r"^[0-9a-f]{40}$")


def read_loaders(path=LOADERS):
    """sealed/LOADERS as {digest: (commit, date, changelog)}. Blank lines and # comments are
    ignored; every other line is DIGEST COMMIT DATE CHANGELOG... (the same rules as `verify`).
    Raises ValueError on a malformed line or a repeated digest."""
    import datetime
    out = {}
    with open(path, encoding="utf-8") as f:
        for n, line in enumerate(f, 1):
            line = line.strip()
            if not line or line.startswith("#"):
                continue
            p = line.split()
            if len(p) < 4:
                raise ValueError(f"LOADERS line {n}: want DIGEST COMMIT DATE CHANGELOG")
            d, c, day = p[:3]
            if not DIGEST.match(d):
                raise ValueError(f"LOADERS line {n}: digest must be sha256: and 64 lowercase hex digits")
            if not COMMIT.match(c):
                raise ValueError(f"LOADERS line {n}: commit must be a full 40-hex commit")
            try:
                ok = len(day) == 10 and datetime.date.fromisoformat(day)
            except ValueError:
                ok = False
            if not ok:
                raise ValueError(f"LOADERS line {n}: date must be YYYY-MM-DD")
            if d in out:
                raise ValueError(f"LOADERS line {n}: {d} listed twice")
            out[d] = (c, day, " ".join(p[3:]))
    return out


def verified_problems(s, loaders):
    """What's wrong with a hosted bot's "verified" object (empty if nothing). loaders: the
    approved digests (sealed/LOADERS)."""
    import datetime
    if not isinstance(s, dict) or not VERIFIED_NEEDS <= set(s) <= VERIFIED:
        return [f"verified has {', '.join(sorted(VERIFIED_NEEDS))} and optionally transcripts"]
    out = []
    if s["sealed"] is not True:
        out.append("verified.sealed must be true: the loader runs only sealed bundles so far")
    for k in ("commitment", "ciphertext", "loader"):
        if not isinstance(s[k], str) or not DIGEST.match(s[k]):
            out.append(f"verified.{k} must be sha256: and 64 lowercase hex digits")
    if isinstance(s["loader"], str) and DIGEST.match(s["loader"]) and s["loader"] not in loaders:
        out.append(f"verified.loader {s['loader']} is not an approved loader in sealed/LOADERS")
    try:
        ok = isinstance(s["since"], str) and len(s["since"]) == 10 and datetime.date.fromisoformat(s["since"])
    except ValueError:
        ok = False
    if not ok:
        out.append("verified.since must be a date, YYYY-MM-DD")
    if "transcripts" in s:
        e = endpoint_problem(s["transcripts"], "https", "verified.transcripts")
        if e:
            out.append(e)
    return out


def wasm_repo(url):
    """https://github.com/OWNER/REPO for a wasm URL the registry accepts (lowercased), else None."""
    m = WASM.match(url or "")
    if not m or ".." in url:
        return None
    o, r = (m["o1"], m["r1"]) if m["o1"] else (m["o2"], m["r2"])
    return f"https://github.com/{o}/{r}".lower()


def problems(reg, loaders=None):
    """Everything wrong with a registry (empty if nothing). loaders: the approved loader digests
    (default: read sealed/LOADERS)."""
    if loaders is None:
        loaders = read_loaders()
    out, seen = [], set()
    for i, b in enumerate(reg.get("open", [])):
        n = b.get("name", "")
        where = f"open[{i}] {n!r}"
        if not NAME.match(n):
            out.append(f"{where}: name must be 1-32 of a-z 0-9 _ -")
        if n in seen:
            out.append(f"{where}: name used twice")
        seen.add(n)
        repo, commit = b.get("repo", ""), b.get("commit", "")
        if not repo and not commit:  # an example bot in this repo
            extra = sorted(set(b) - EXAMPLE)
            if extra:
                out.append(f"{where}: an example bot has only {', '.join(sorted(EXAMPLE))}, not {', '.join(extra)}")
            path = b.get("path", ".")
            if not isinstance(path, str) or not PATH.match(path) or ".." in path.split("/"):
                out.append(f"{where}: path must be a relative path inside this repo")
            continue
        extra = sorted(set(b) - SUBMITTED)
        if extra:
            out.append(f"{where}: fields other than {', '.join(sorted(SUBMITTED))}: {', '.join(extra)}")
        if not REPO.match(repo):
            out.append(f"{where}: repo must be https://github.com/OWNER/REPO")
        if not SHA.match(commit):
            out.append(f"{where}: commit must be a full 40-hex commit id")
        if not HASH.match(b.get("sha256", "")):
            out.append(f"{where}: sha256 must be the module's 64-hex sha256")
        w = wasm_repo(b.get("wasm", ""))
        if not w:
            out.append(f"{where}: wasm must be a release asset (https://github.com/OWNER/REPO/releases/download/TAG/FILE) "
                       "or a file at a commit (https://raw.githubusercontent.com/OWNER/REPO/COMMIT/PATH)")
        elif REPO.match(repo) and w != repo.lower() and not b["wasm"].startswith(ARENA + "/releases/download/"):
            out.append(f"{where}: wasm must be in the bot's own repo, {repo}, or built from it by the arena and in a release of {ARENA}")
    for i, b in enumerate(reg.get("hosted", [])):
        n = b.get("name") if isinstance(b, dict) and isinstance(b.get("name"), str) else ""
        where = f"hosted[{i}] {n!r}"
        sealed_only = isinstance(b, dict) and "endpoint" not in b and "protocol" not in b
        if not isinstance(b, dict) or not (SEALED_ONLY_NEEDS if sealed_only else HOSTED_NEEDS) <= set(b) <= HOSTED:
            out.append(f"{where}: a hosted bot has {', '.join(sorted(HOSTED_NEEDS))} "
                       "and optionally awbw_username, verified and commit; a sealed bot with no server of its "
                       "own leaves out endpoint and protocol and has verified")
            continue
        if not NAME.match(n):
            out.append(f"{where}: name must be 1-32 of a-z 0-9 _ -")
        if n in seen:
            out.append(f"{where}: name used twice")
        seen.add(n)
        for k in ("title", "style"):
            if not isinstance(b[k], str) or not 0 < len(b[k].strip()) <= 200:
                out.append(f"{where}: {k} must be a string of 1-200 characters")
        if not isinstance(b["owner"], str) or not OWNER.match(b["owner"]):
            out.append(f"{where}: owner must be a GitHub username")
        if b["source"] != "closed" and not (isinstance(b["source"], str) and REPO.match(b["source"])):
            out.append(f'{where}: source must be "closed" or the public repo, https://github.com/OWNER/REPO')
        if "commit" in b:
            if b["source"] == "closed":
                out.append(f"{where}: commit needs a public source")
            elif not (isinstance(b["commit"], str) and SHA.match(b["commit"])):
                out.append(f"{where}: commit must be a full 40-hex commit id")
        elif "verified" in b and b["source"] != "closed":
            out.append(f"{where}: a verified bot with a public source gives the commit it was built from (commit)")
        p = b.get("protocol")
        known = isinstance(p, dict) and set(p) == {"name", "version"} and p["name"] in PROTOCOLS
        if sealed_only:
            pass
        elif not known or type(p["version"]) is not int or p["version"] not in PROTOCOLS[p["name"]][0]:
            out.append(f"{where}: protocol must be one of "
                       + ", ".join(f'{{"name": "{k}", "version": {v}}}' for k, (vs, _) in sorted(PROTOCOLS.items()) for v in sorted(vs)))
        else:
            e = endpoint_problem(b["endpoint"], PROTOCOLS[p["name"]][1])
            if e:
                out.append(f"{where}: {e}")
        if "awbw_username" in b and not (isinstance(b["awbw_username"], str) and AWBW_USER.match(b["awbw_username"])):
            out.append(f'{where}: awbw_username must be an AWBW username: 1-30 characters, no < > " '
                       "and no leading, trailing or double spaces")
        if "verified" in b:
            out += [f"{where}: {e}" for e in verified_problems(b["verified"], loaders)]
    return out


def run(*cmd, cwd=None):
    subprocess.run(cmd, cwd=cwd, check=True)


def git(*args, cwd=ROOT):
    return subprocess.run(["git", *args], cwd=cwd, capture_output=True, text=True).stdout.strip()


def toolchain():
    return subprocess.run(["rustc", "--version"], capture_output=True, text=True).stdout.strip()


def cache_key(b, repo, commit):
    """What a module was built from, hashed: the same key means the same build inputs."""
    path = b.get("path", ".")
    if not repo:  # a bot in this repo: the last commit touching it or the SDK
        commit = git("log", "-1", "--format=%H", "--", path, "bots/sdk") or commit
    h = hashlib.sha256(json.dumps([repo, commit, path, toolchain()]).encode()).hexdigest()[:24]
    return f"{b['name']}-{h}"


def fetch(url, sha256, dest):
    """Download url to dest, refusing anything over MAX_WASM bytes or whose sha256 isn't sha256."""
    req = urllib.request.Request(url, headers={"User-Agent": "libaw-arena"})
    h, data = hashlib.sha256(), bytearray()
    with urllib.request.urlopen(req, timeout=60) as r:
        while chunk := r.read(1 << 16):
            data += chunk
            if len(data) > MAX_WASM:
                raise SystemExit(f"{url}: over {MAX_WASM >> 20} MiB")
            h.update(chunk)
    if h.hexdigest() != sha256:
        raise SystemExit(f"{url}: sha256 is {h.hexdigest()}, but bots.json says {sha256}")
    tmp = dest + ".part"
    open(tmp, "wb").write(data)
    os.replace(tmp, dest)


def build(b, work):
    """Returns (wasm path, repo, commit, cached) for one entry."""
    repo, commit, path = b.get("repo", ""), b.get("commit", ""), b.get("path", ".")
    out = os.path.join(ROOT, "bots", "out", b["name"] + ".wasm")
    if repo:  # a submitted module: download it, check its hash
        cached = os.path.join(ROOT, "bots", "cache", "sha256-" + b["sha256"] + ".wasm")
        hit = os.path.exists(cached) and hashlib.sha256(open(cached, "rb").read()).hexdigest() == b["sha256"]
        if not hit:
            os.makedirs(os.path.dirname(cached), exist_ok=True)
            fetch(b["wasm"], b["sha256"], cached)
        shutil.copyfile(cached, out)
        return out, repo, commit, hit
    shown_repo = repo or (os.environ.get("GITHUB_SERVER_URL", "") and f"{os.environ['GITHUB_SERVER_URL']}/{os.environ.get('GITHUB_REPOSITORY', '')}")
    shown_commit = commit or git("rev-parse", "HEAD")
    cached = os.path.join(ROOT, "bots", "cache", cache_key(b, repo, commit) + ".wasm")
    if os.path.exists(cached):
        shutil.copyfile(cached, out)
        return out, shown_repo, shown_commit, True
    crate = os.path.join(ROOT, path)
    target = os.path.join(work, "target-" + b["name"])
    run("cargo", "build", "--release", "--quiet", "--target", "wasm32-unknown-unknown",
        "--manifest-path", os.path.join(crate, "Cargo.toml"), "--target-dir", target)
    rel = os.path.join(target, "wasm32-unknown-unknown", "release")
    wasms = [f for f in os.listdir(rel) if f.endswith(".wasm")]
    if len(wasms) != 1:
        raise SystemExit(f"{b['name']}: expected one .wasm from the build, got {wasms}")
    os.makedirs(os.path.dirname(cached), exist_ok=True)
    shutil.copyfile(os.path.join(rel, wasms[0]), cached)
    shutil.copyfile(cached, out)
    return out, shown_repo, shown_commit, False


def main(argv):
    reg = json.load(open(os.path.join(ROOT, "bots.json")))
    bad = problems(reg)
    if bad:
        raise SystemExit("bots.json:\n  " + "\n  ".join(bad))
    if "--check" in argv:
        print(f"bots.json: {len(reg['open'])} open bots, {len(reg.get('hosted', []))} hosted, ok")
        return
    only = None
    if "--only" in argv:
        only = set(argv[argv.index("--only") + 1].split(","))
    if "--changed-since" in argv:
        ref = argv[argv.index("--changed-since") + 1]
        old = subprocess.run(["git", "show", f"{ref}:bots.json"], cwd=ROOT, capture_output=True, text=True)
        before = {b["name"]: b for b in json.loads(old.stdout or "{}").get("open", [])}
        changed = {b["name"] for b in reg["open"] if before.get(b["name"]) != b}
        only = changed | {b["name"] for b in reg["open"] if not b.get("repo")}
        print("changed: " + (", ".join(sorted(changed)) or "none"))
        os.makedirs(os.path.join(ROOT, "bots", "out"), exist_ok=True)
        json.dump(sorted(changed), open(os.path.join(ROOT, "bots", "out", "changed.json"), "w"))
    work = os.path.join(ROOT, "bots", "work")
    os.makedirs(os.path.join(ROOT, "bots", "out"), exist_ok=True)
    os.makedirs(work, exist_ok=True)
    manifest = []
    for b in reg["open"]:
        if only and b["name"] not in only:
            continue
        wasm, repo, commit, hit = build(b, work)
        sha = hashlib.sha256(open(wasm, "rb").read()).hexdigest()
        manifest.append({"name": b["name"], "wasm": os.path.relpath(wasm, ROOT), "repo": repo, "commit": commit, "sha256": sha})
        print(f"{b['name']}: {repo or 'this repo'}@{commit[:12]} {'cached' if hit else ('downloaded' if b.get('repo') else 'built')} -> {os.path.relpath(wasm, ROOT)} {os.path.getsize(wasm)} bytes sha256 {sha[:16]}")
    json.dump(manifest, open(os.path.join(ROOT, "bots", "out", "manifest.json"), "w"), indent=1)


if __name__ == "__main__":
    main(sys.argv[1:])
