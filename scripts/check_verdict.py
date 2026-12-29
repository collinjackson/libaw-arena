#!/usr/bin/env python3
"""Whether a pull request's check of a bot was clean, for the person who decides (check-bots.yml).

  scripts/check_verdict.py CHECK_DIR CHANGED.json > verdict.json
      After the check's games: every game verified, no strikes at all, and each changed bot made a real move
      (not only ending turns) in every game it played. Exit 1 if not."""
import json, os, subprocess, sys


def verdict(check_dir, changed):
    """{ok, games, strikes, reasons} from a check's records (CHECK_DIR/MODE/game-*.json)."""
    reasons, games, strikes = [], 0, 0
    moved = {n: [] for n in changed}
    for mode in sorted(os.listdir(check_dir)):
        d = os.path.join(check_dir, mode)
        if not os.path.isdir(d):
            continue
        for f in sorted(os.listdir(d)):
            if not (f.startswith("game-") and f.endswith(".json")):
                continue
            rec = json.load(open(os.path.join(d, f)))
            games += 1
            r = subprocess.run([os.environ.get("ARENA", "./target/release/arena"), "verify", os.path.join(d, f)], capture_output=True, text=True)
            if r.returncode != 0:
                reasons.append(f"{mode}/{f}: doesn't verify: {r.stdout.strip()[-200:]}")
            n = sum(rec.get("strikes", {}).values())
            strikes += n
            if n:
                notes = sorted({m["note"] for m in rec["moves"] if m.get("note")})
                reasons.append(f"{mode}/{f}: {n} strike(s): {'; '.join(notes)[:200]}")
            seat = {b["seat"]: b["name"] for b in rec["bots"]}
            for name in changed:
                if name in seat.values():
                    s = next(k for k, v in seat.items() if v == name)
                    moved[name].append(any(m["seat"] == s and m["action"].get("type") != "end_turn" for m in rec["moves"]))
    for name, ms in moved.items():
        if not ms:
            reasons.append(f"{name}: played no games")
        elif not all(ms):
            reasons.append(f"{name}: only ended its turn in {ms.count(False)} of {len(ms)} games")
    return {"ok": not reasons and games > 0, "games": games, "strikes": strikes, "changed": sorted(changed), "reasons": reasons}


if __name__ == "__main__":
    v = verdict(sys.argv[1], json.load(open(sys.argv[2])))
    print(json.dumps(v))
    sys.exit(0 if v["ok"] else 1)
