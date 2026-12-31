#!/usr/bin/env python3
"""Takes in a bot that an author sealed: the two blocks that `sealed/author seal` printed, pasted into one file.

  python3 scripts/intake.py BLOCKS --config PRIVATE.json --title "My Bot" --owner GITHUB_USERNAME --style "How it plays."
  python3 scripts/intake.py BLOCKS --config PRIVATE.json            a new version, or the same one with a new loader

It checks both blocks and changes two files: bots.json here, with the public block, and PRIVATE.json, the arena's own
list of where each sealed bot is, with the other. PRIVATE.json never goes in this repository. Nothing is sent
anywhere: --check only says what would change. A block that doesn't fit is refused, and then neither file changes.

The entry isn't proof that the bot runs. Before the change to bots.json is merged, play one private game with the new
version and run `sealed/verify` on its transcript with this commitment and ciphertext."""
import argparse, json, os, re, sys, tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import build_registry as registry

LAUNCH = {"bundle": r"gs://([a-z0-9][a-z0-9._-]{1,220})/([A-Za-z0-9._/-]{1,200})",
          "kms_key": r"projects/([a-z][a-z0-9:.-]{4,62})/locations/([a-z0-9-]+)/keyRings/([\w-]{1,63})/cryptoKeys/([\w-]{1,63})",
          "wip": r"//iam\.googleapis\.com/projects/(\d{1,20})/locations/global/workloadIdentityPools/([a-z0-9-]{4,32})/providers/([a-z0-9-]{4,32})"}


ROOT = Path(registry.ROOT).resolve()


class Refused(Exception):
    pass


def blocks(text):
    """The two JSON objects in the text, whatever is written around them."""
    out, at, d = [], 0, json.JSONDecoder()
    while (at := text.find("{", at)) >= 0:
        try:
            o, at = d.raw_decode(text, at)
            out.append(o)
        except ValueError:
            at += 1
    public, private = [b for b in out if "verified" in b], [b for b in out if "launch" in b]
    if len(out) != 2 or len(public) != 1 or len(private) != 1:
        raise Refused("this needs the two blocks that `sealed/author seal` printed, and no others")
    return public[0], private[0]["launch"] if set(private[0]) == {"name", "version", "launch"} and (private[0]["name"], private[0]["version"]) == (
        public[0].get("name"), public[0].get("version")) else None


def take(reg, config, text, new=None, loaders=None):
    """Changes reg and config, and says what it did. new: title, owner and style for a bot that isn't listed yet."""
    public, launch = blocks(text)
    if set(public) != {"name", "version", "verified"} or launch is None:
        raise Refused("the two blocks don't belong together, or have other fields than `seal` prints")
    name, n, verified = public["name"], public["version"], public["verified"]
    if type(n) is not int or n < 1:
        raise Refused("the version isn't a number")
    if set(launch) != set(LAUNCH):
        raise Refused(f"the second block needs {', '.join(LAUNCH)}")
    for k, form in LAUNCH.items():
        if not isinstance(launch[k], str) or not re.fullmatch(form, launch[k]):
            raise Refused(f"{k} isn't in the form that `seal` prints")
    problems = registry.verified_problems(verified, registry.read_loaders() if loaders is None else loaders)
    if problems:
        raise Refused("; ".join(problems))
    bots = config.setdefault("bots", {})
    for other, b in bots.items():
        if other != name and any(b.get(k) == launch[k] for k in LAUNCH):
            raise Refused(f"this is where {other} is kept")
    for b in reg["hosted"]:
        if b["name"] != name and b.get("verified", {}).get("commitment") == verified["commitment"]:
            raise Refused(f"this is the commitment of {b['name']}")
    old = next((b for b in reg["hosted"] if b["name"] == name), None)
    if any(b["name"] == name for b in reg["open"]):
        raise Refused(f"{name} is an open bot")
    if old is None:
        if not new or not all(new.values()):
            raise Refused(f"{name} isn't in bots.json yet, so this also needs --title, --owner and --style")
        reg["hosted"].append({"name": name, "title": new["title"], "owner": new["owner"], "source": "closed", "style": new["style"], "verified": verified})
        did = f"a new bot, {name}, version {n}"
    else:
        if new and any(new.values()):
            raise Refused(f"{name} is in bots.json already, so its title, owner and style stay")
        had, before = old.get("verified", {}), bots.get(name, {})
        if had.get("commitment") == verified["commitment"]:
            if {k: v for k, v in before.items() if k in LAUNCH} not in ({}, launch) or had.get("ciphertext") != verified["ciphertext"] or before.get("version", n) != n:
                raise Refused("the commitment is the one we have, and yet something else than the loader changed")
            if had.get("loader") == verified["loader"]:
                raise Refused(f"version {n} of {name} is in bots.json already")
            did = f"{name} version {n} with a new loader: the same bot and rating"
        else:
            if n <= before.get("version", 0):
                raise Refused(f"we have version {before['version']} of {name}, and this says {n}")
            project = lambda l: re.fullmatch(LAUNCH["kms_key"], l["kms_key"])[1]
            if before.get("kms_key") and project(before) != project(launch):
                raise Refused(f"{name} was in another Google Cloud project before. If its author says that it moved, take {name} out of the private list first")
            did = f"{name} version {n}: a new bot program, so it plays its placement games"
        if "transcripts" in had:
            verified = {**verified, "transcripts": had["transcripts"]}
        old["verified"] = verified
    bots[name] = {**bots.get(name, {}), **launch, "version": n}
    problems = registry.problems(reg, loaders)
    if problems:
        raise Refused("; ".join(problems))
    return did


def save(path, doc, private=False):
    path = Path(path)
    mode = 0o600 if private else (path.stat().st_mode & 0o777)
    fd, tmp = tempfile.mkstemp(dir=path.parent, prefix=path.name)
    with os.fdopen(fd, "w") as f:
        f.write(json.dumps(doc, indent=2, ensure_ascii=False) + "\n")
    os.chmod(tmp, mode)
    os.replace(tmp, path)


def main():
    a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    a.add_argument("blocks")
    a.add_argument("--config", required=True)
    a.add_argument("--check", action="store_true")
    for k in ("title", "owner", "style"):
        a.add_argument("--" + k)
    a = a.parse_args()
    config = Path(a.config).expanduser().resolve()
    if ROOT in config.parents:
        sys.exit("The private list must not be in this repository.")
    listed = ROOT / "bots.json"
    reg, private = json.loads(listed.read_text()), json.loads(config.read_text()) if config.exists() else {}
    try:
        did = take(reg, private, Path(a.blocks).read_text(), {"title": a.title, "owner": a.owner, "style": a.style})
    except Refused as e:
        sys.exit(f"Refused: {e}. Nothing was changed.")
    if a.check:
        return print("This would add", did)
    save(config, private, private=True)
    save(listed, reg)
    print(f"Added {did}.\nNext: one private game with it, then sealed/verify on its transcript, and only then merge bots.json.")


if __name__ == "__main__":
    main()
