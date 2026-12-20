#!/usr/bin/env python3
"""Checks models/models.json (docs/predict-abi.md): every entry has a unique name, an author, a kind,
a module whose sha256 matches, and a submission time (empty only on a pull request, for the
maintainer to fill in); and every module loads in the sandbox (`arena predict check`).

    scripts/check_models.py [--arena target/release/arena]
"""
import argparse, hashlib, json, re, subprocess, sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
NAME = re.compile(r"^[a-z0-9][a-z0-9_-]{1,31}$")
WHEN = re.compile(r"^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$")


def check(reg, arena=None):
    errs, names = [], set()
    for e in reg:
        n = e.get("name", "")
        if not NAME.match(n) or n in names:
            errs.append(f"{n!r}: name must be unique, 2-32 of a-z 0-9 - _")
        names.add(n)
        if e.get("kind") not in ("entry", "baseline"):
            errs.append(f"{n}: kind is entry or baseline")
        if not e.get("author"):
            errs.append(f"{n}: no author")
        if e.get("submitted") and not WHEN.match(e["submitted"]):
            errs.append(f"{n}: submitted is YYYY-MM-DDTHH:MM:SSZ (UTC), or empty for the maintainer to fill in")
        w = ROOT / "models" / e.get("wasm", "")
        if not w.is_file() or w.parent.parent != ROOT / "models":
            errs.append(f"{n}: wasm {e.get('wasm')!r} isn't models/NAME/model.wasm")
            continue
        sha = hashlib.sha256(w.read_bytes()).hexdigest()
        if sha != e.get("sha256"):
            errs.append(f"{n}: sha256 is {sha}, the entry says {e.get('sha256')}")
        if arena:
            r = subprocess.run([arena, "predict", "check", str(w)], capture_output=True, text=True)
            if r.returncode:
                errs.append(f"{n}: {r.stdout.strip()}")
    return errs


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--arena")
    a = ap.parse_args()
    reg = json.loads((ROOT / "models/models.json").read_text())
    errs = check(reg, a.arena)
    for e in errs:
        print("models.json:", e)
    print(f"{len(reg)} models, {len(errs)} problems")
    sys.exit(1 if errs else 0)


if __name__ == "__main__":
    main()
