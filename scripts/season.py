#!/usr/bin/env python3
"""A rated season: its schedule, its dice, its standings, and checking its transcripts.

A season lives in seasons/N/ (docs/seasons.md):

  season.json     the definition: entrants, map pool, rules, time control, machine, rating method
  schedule.json   every game, made from season.json (`schedule`), then the dice drawn from a drand
                  round published after the schedule was committed (`draw`): each game's seed and
                  the COs on its seats
  results.json    what happened to each scheduled game (played, forfeit or void), written by the
                  operator's runner
  standings.json  ratings and records made from results.json (`standings`)

Usage:
  scripts/season.py schedule seasons/0            write schedule.json (no dice yet)
  scripts/season.py draw seasons/0 [--round N]    draw the dice: the next drand quicknet round, or N
  scripts/season.py standings seasons/0           write standings.json from results.json
  scripts/season.py check seasons/0               check results.json against the schedule
  scripts/season.py verify seasons/0 [--only I,...]
                                                  fetch each sealed seat's signed transcript, check its
                                                  sha256 against results.json and run sealed/verify on it
  scripts/season.py rerun seasons/0 [--only I,...] [--arena BIN] [--bots]
                                                  fetch each game's referee record and its sealed seats'
                                                  transcripts and rerun it (`arena rerun`, docs/observations.md):
                                                  every observation, action and state, and the signatures;
                                                  with --bots, also re-execute each open seat's module,
                                                  found by the sha256 results.json pins (module_for)

Only the Python standard library (and Go, for `verify` and `rerun`; the arena binary for `rerun`:
cargo build --release --bin arena).
"""
import argparse, hashlib, json, math, os, random, subprocess, sys, tempfile, time, urllib.request

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DRAND = "https://api.drand.sh/52db9ba70e0cc0f6eaf7803dd07447a1f5477735fd3f661792ba94600c84e971"
STATUSES = ("played", "forfeit", "void")


def load(d, name):
    with open(os.path.join(d, name)) as f:
        return json.load(f)


def save(d, name, doc):
    p = os.path.join(d, name)
    with open(p + ".tmp", "w") as f:
        json.dump(doc, f, indent=1)
        f.write("\n")
    os.replace(p + ".tmp", p)


# -- the schedule ---------------------------------------------------------------------------------

def make_schedule(season):
    """Every pairing of entrants on every map, once from each seat (a double round robin per map).
    Seat 1 moves first. A pairing's two games ("legs") have the same map, COs and countries on the
    same seats; only the bots change seats."""
    names = [e["name"] for e in season["entrants"]]
    games = []
    for m in season["maps"]:
        for a in range(len(names)):
            for b in range(a + 1, len(names)):
                pair = f"{names[a]}~{names[b]}"
                for leg, (s1, s2) in enumerate(((names[a], names[b]), (names[b], names[a])), 1):
                    games.append({"i": len(games), "map": m["name"], "pair": pair, "leg": leg,
                                  "seats": {"1": {"bot": s1}, "2": {"bot": s2}}})
    return {"season": season["season"], "games": games, "draw": None}


def seed_of(randomness, i):
    """Game i's seed: the first 8 bytes (big-endian) of sha256("libaw-arena/RANDOMNESS/i"), as in
    docs/arena-rules.md; never 0."""
    h = hashlib.sha256(f"libaw-arena/{randomness}/{i}".encode()).digest()
    return int.from_bytes(h[:8], "big") or 1


def tier_window(tiers, rng, span):
    ts = sorted(tiers, key=int)
    span = max(1, min(span, len(ts)))
    k = rng.randrange(len(ts) - span + 1)
    return [c for t in ts[k:k + span] for c in tiers[t]]


def cos_of(season, randomness, map_name, pair):
    """The COs of a pairing's games on a map: {"1": CO, "2": CO}, the same for both legs. A window
    of `span` adjacent tiers of the season's tier list, then each seat a CO from it, from a
    generator seeded by the beacon, the map and the pairing."""
    c = season["cos"]
    rng = random.Random(f"libaw-arena/{randomness}/cos/{map_name}/{pair}")
    window = tier_window(c["tiers"], rng, c.get("span", 2))
    return {"1": rng.choice(window), "2": rng.choice(window)}


def apply_draw(season, sched, rnd, randomness):
    if not (isinstance(randomness, str) and len(randomness) == 64 and all(ch in "0123456789abcdef" for ch in randomness)):
        raise ValueError("randomness must be 64 lowercase hex characters")
    for g in sched["games"]:
        g["seed"] = seed_of(randomness, g["i"])
        cos = cos_of(season, randomness, g["map"], g["pair"])
        for k in ("1", "2"):
            g["seats"][k]["co"] = cos[k]
    sched["draw"] = {"beacon": "drand quicknet", "round": rnd, "randomness": randomness,
                     "url": f"{DRAND}/public/{rnd}"}
    return sched


def fetch_round(rnd=None):
    """(round, randomness): round rnd, or the next quicknet round once it is out."""
    if rnd is None:
        with urllib.request.urlopen(f"{DRAND}/public/latest", timeout=20) as r:
            rnd = json.load(r)["round"] + 1
    for _ in range(30):
        try:
            with urllib.request.urlopen(f"{DRAND}/public/{rnd}", timeout=20) as r:
                return rnd, json.load(r)["randomness"]
        except Exception:
            time.sleep(2)
    raise SystemExit(f"drand round {rnd} not out")


# -- standings ------------------------------------------------------------------------------------

def score_of(g, seat):
    """1, 0.5 or 0 for the bot on `seat` in a counted game."""
    w = g.get("winner")
    return 0.5 if w is None else (1.0 if str(w) == seat else 0.0)


def counted(g):
    """A game counts if it was played or forfeited and is ranked (every sealed seat verified)."""
    return g.get("status") in ("played", "forfeit") and g.get("ranked", False)


def bradley_terry(names, games, prior=1.0, iters=10000, tol=1e-10):
    """Ratings (Elo scale, the field's reference at 1500) and their standard errors from a
    Bradley-Terry model fitted by maximum a posteriori. games: [(a, b, score of a)], a draw a half.
    The prior: each bot also plays `prior` drawn games against a fixed reference rated 1500, which
    keeps a perfect or winless record finite. Errors from the inverse of the observed information."""
    idx = {n: k for k, n in enumerate(names)}
    n = len(names)
    wins = [0.5 * prior] * n                 # half of each prior game
    pairs = {}
    for a, b, s in games:
        i, j = idx[a], idx[b]
        wins[i] += s
        wins[j] += 1 - s
        key = (min(i, j), max(i, j))
        pairs[key] = pairs.get(key, 0) + 1
    g = [1.0] * n
    for _ in range(iters):
        new = []
        for i in range(n):
            den = prior / (g[i] + 1.0)
            for (x, y), c in pairs.items():
                if i in (x, y):
                    j = y if i == x else x
                    den += c / (g[i] + g[j])
            new.append(wins[i] / den)
        diff = max(abs(math.log(new[i]) - math.log(g[i])) for i in range(n)) if n else 0
        g = new
        if diff < tol:
            break
    th = [math.log(x) for x in g]
    # Observed information in theta = ln gamma (the reference is fixed, so it is invertible).
    info = [[0.0] * n for _ in range(n)]
    for i in range(n):
        p = 1 / (1 + math.exp(-th[i]))
        info[i][i] += prior * p * (1 - p)
    for (i, j), c in pairs.items():
        p = 1 / (1 + math.exp(th[j] - th[i]))
        v = c * p * (1 - p)
        info[i][i] += v
        info[j][j] += v
        info[i][j] -= v
        info[j][i] -= v
    cov = invert(info)
    k = 400 / math.log(10)
    return {names[i]: (1500 + k * th[i], k * math.sqrt(max(cov[i][i], 0))) for i in range(n)}


def invert(m):
    n = len(m)
    a = [row[:] + [1.0 if i == j else 0.0 for j in range(n)] for i, row in enumerate(m)]
    for c in range(n):
        p = max(range(c, n), key=lambda r: abs(a[r][c]))
        a[c], a[p] = a[p], a[c]
        piv = a[c][c]
        a[c] = [x / piv for x in a[c]]
        for r in range(n):
            if r != c and a[r][c]:
                f = a[r][c]
                a[r] = [x - f * y for x, y in zip(a[r], a[c])]
    return [row[n:] for row in a]


def standings(season, results, scheduled=0):
    ents = season["entrants"]
    names = [e["name"] for e in ents]
    rec = {nm: {"games": 0, "wins": 0, "draws": 0, "losses": 0, "forfeits": 0} for nm in names}
    pairs = []
    voids = 0
    for g in results.get("games", []):
        if g.get("status") == "void":
            voids += 1
        if not counted(g):
            continue
        a, b = g["seats"]["1"]["bot"], g["seats"]["2"]["bot"]
        s = score_of(g, "1")
        pairs.append((a, b, s))
        for bot, sc in ((a, s), (b, 1 - s)):
            r = rec[bot]
            r["games"] += 1
            r["wins" if sc == 1 else "draws" if sc == 0.5 else "losses"] += 1
        if g.get("status") == "forfeit" and g.get("forfeited"):
            rec[g["seats"][str(g["forfeited"])]["bot"]]["forfeits"] += 1
    rp = season.get("rating", {})
    rt = bradley_terry(names, pairs, prior=rp.get("prior_draws", 1.0))
    rows = []
    for e in ents:
        r, se = rt[e["name"]]
        x = rec[e["name"]]
        rows.append({"name": e["name"], "title": e.get("title", e["name"]), "kind": e["kind"],
                     "rating": round(r), "pm": round(2 * se), **x, "points": 2 * x["wins"] + x["draws"]})
    rows.sort(key=lambda r: (-r["rating"], -r["points"], r["name"]))
    for k, r in enumerate(rows, 1):
        r["rank"] = k
    return {"season": season["season"], "title": season["title"], "status": season.get("status", ""),
            "rating": "Bradley-Terry, Elo scale (reference 1500), ± two standard errors",
            "counted": len(pairs), "void": voids, "scheduled": scheduled,
            "updated": results.get("updated"), "rows": rows}


# -- checks ---------------------------------------------------------------------------------------

def check(season, sched, results):
    """Problems with results.json: games not in the schedule, seats, seeds or COs that differ from
    the draw, unknown statuses, a void without its reason, a counted game without its record."""
    out = []
    by_i = {g["i"]: g for g in sched["games"]}
    seen = {}
    for g in results.get("games", []):
        i = g.get("i")
        s = by_i.get(i)
        if s is None:
            out.append(f"game {i}: not in the schedule")
            continue
        if g.get("status") not in STATUSES:
            out.append(f"game {i}: status {g.get('status')!r}")
        if g.get("status") == "void" and not g.get("reason"):
            out.append(f"game {i}: void without a reason")
        for k in ("1", "2"):
            if g["seats"][k]["bot"] != s["seats"][k]["bot"]:
                out.append(f"game {i}: seat {k} is {g['seats'][k]['bot']}, scheduled {s['seats'][k]['bot']}")
            if s["seats"][k].get("co") and g["seats"][k].get("co") != s["seats"][k]["co"]:
                out.append(f"game {i}: seat {k} CO {g['seats'][k].get('co')}, drawn {s['seats'][k]['co']}")
        if s.get("seed") and g.get("seed") != s["seed"]:
            out.append(f"game {i}: seed {g.get('seed')}, drawn {s['seed']}")
        seen.setdefault(i, []).append(g)
    for i, gs in seen.items():
        live = [g for g in gs if g.get("status") != "void"]
        if len(live) > 1:
            out.append(f"game {i}: {len(live)} results that aren't void")
        if len(gs) > 2:
            out.append(f"game {i}: {len(gs)} attempts (a void game is rescheduled once)")
    return out


# -- verifying transcripts ------------------------------------------------------------------------

def get(url):
    with urllib.request.urlopen(url, timeout=60) as r:
        return r.read()


def verify(season, results, only=None):
    """Each sealed seat's transcript: fetched, its sha256 checked, then sealed/verify with the
    game's saved JWKS. Returns the number of failures."""
    reg = json.load(open(os.path.join(ROOT, "bots.json")))
    commit = {h["name"]: h.get("verified", {}) for h in reg.get("hosted", [])}
    bad = 0
    for g in results.get("games", []):
        if only and g["i"] not in only:
            continue
        for seat, t in (g.get("transcripts") or {}).items():
            bot = g["seats"][seat]["bot"]
            v = commit.get(bot) or {}
            with tempfile.TemporaryDirectory() as d:
                try:
                    body = get(t["url"])
                    if hashlib.sha256(body).hexdigest() != t["sha256"]:
                        raise ValueError("sha256 differs from results.json")
                    tx = os.path.join(d, "t.json")
                    open(tx, "wb").write(body)
                    args = ["go", "run", "./verify", "-digest", t.get("loader") or v["loader"],
                            "-commitment", (t.get("commitment") or v["commitment"]).split(":", 1)[-1]]
                    if t.get("jwks"):
                        j = os.path.join(d, "jwks.json")
                        open(j, "wb").write(get(t["jwks"]))
                        args += ["-jwks", j]
                    r = subprocess.run(args + [tx], cwd=os.path.join(ROOT, "sealed"), capture_output=True, text=True)
                    ok = r.returncode == 0
                    print(f"game {g['i']} seat {seat} ({bot}): {'ok' if ok else 'FAIL'}")
                    if not ok:
                        print(r.stdout + r.stderr)
                        bad += 1
                except Exception as e:
                    print(f"game {g['i']} seat {seat} ({bot}): FAIL {e}")
                    bad += 1
    return bad


def record_url(g):
    """A game's referee record: its `record` link, else beside its transcripts
    (.../transcripts/GAME-SEAT.json -> .../records/GAME.json)."""
    if g.get("record"):
        return g["record"]
    for t in (g.get("transcripts") or {}).values():
        if t.get("url") and "/transcripts/" in t["url"]:
            return t["url"].rsplit("/transcripts/", 1)[0] + f"/records/{g['game']}.json"
    return None


def module_for(season_dir, sha):
    """An open bot's module by the sha256 a season pinned for it: the season's own copy
    (seasons/N/modules/SHA.wasm, for this repo's example bots as the season built them), else the
    bots.json entry with that sha256, downloaded from its pinned URL into bots/cache/ (as
    build_registry.py keeps them). None if neither has it. Its bytes are checked either way."""
    for p in (os.path.join(season_dir, "modules", f"{sha}.wasm"), os.path.join(ROOT, "bots", "cache", f"sha256-{sha}.wasm")):
        if os.path.exists(p):
            if hashlib.sha256(open(p, "rb").read()).hexdigest() != sha:
                raise ValueError(f"{p}: sha256 differs from its name")
            return p
    reg = json.load(open(os.path.join(ROOT, "bots.json")))
    for b in reg.get("open", []):
        if b.get("sha256") == sha and b.get("wasm"):
            body = get(b["wasm"])
            if hashlib.sha256(body).hexdigest() != sha:
                raise ValueError(f"{b['name']}: {b['wasm']} isn't the pinned sha256")
            p = os.path.join(ROOT, "bots", "cache", f"sha256-{sha}.wasm")
            os.makedirs(os.path.dirname(p), exist_ok=True)
            open(p, "wb").write(body)
            return p
    return None


def rerun(results, only=None, arena=None, bots_dir=None):
    """Each game with a sealed seat: its referee record and transcripts fetched (each transcript's
    sha256 checked against results.json), then `arena rerun` with sealed/verify. With bots_dir (the
    season's folder), `--bots` too: every open seat's module, by its pinned sha256 (module_for),
    re-executed at each of its decisions. Returns the number of failures."""
    arena = arena or os.path.join(ROOT, "target", "release", "arena")
    bad = 0
    for g in results.get("games", []):
        if (only and g["i"] not in only) or not g.get("transcripts"):
            continue
        name = f"game {g['i']} ({g['game']})"
        with tempfile.TemporaryDirectory() as d:
            try:
                url = record_url(g)
                if not url:
                    raise ValueError("no referee record")
                rec = os.path.join(d, "record.json")
                open(rec, "wb").write(get(url))
                args = [arena, "rerun", rec]
                if bots_dir:
                    args.append("--bots")
                    for seat, st in g["seats"].items():
                        if st.get("kind") != "open":
                            continue
                        m = st.get("sha256") and module_for(bots_dir, st["sha256"])
                        if not m:
                            raise ValueError(f"seat {seat} ({st.get('bot')}): no module with sha256 {st.get('sha256')}")
                        args += ["--bot", f"{seat}={m}@{st['sha256']}"]
                for seat, t in g["transcripts"].items():
                    body = get(t["url"])
                    if hashlib.sha256(body).hexdigest() != t["sha256"]:
                        raise ValueError(f"seat {seat}: transcript sha256 differs from results.json")
                    tx = os.path.join(d, f"t{seat}.json")
                    open(tx, "wb").write(body)
                    args += ["--transcript", f"{seat}={tx}"]
                    if t.get("loader"):
                        args += ["--digest", t["loader"]]
                    if t.get("commitment"):
                        args += ["--commitment", t["commitment"]]
                    if t.get("jwks") and "--jwks" not in args:
                        j = os.path.join(d, "jwks.json")
                        open(j, "wb").write(get(t["jwks"]))
                        args += ["--jwks", j]
                r = subprocess.run(args, cwd=ROOT, capture_output=True, text=True)
                last = (r.stdout.strip().splitlines() or [""])[-1]
                print(f"{name}: {last}")
                if r.returncode != 0:
                    print(r.stdout + r.stderr)
                    bad += 1
            except Exception as e:
                print(f"{name}: FAIL {e}")
                bad += 1
    return bad


def main(argv=None):
    ap = argparse.ArgumentParser()
    ap.add_argument("cmd", choices=["schedule", "draw", "standings", "check", "verify", "rerun"])
    ap.add_argument("dir")
    ap.add_argument("--round", type=int)
    ap.add_argument("--only")
    ap.add_argument("--arena", help="the arena binary for rerun (default target/release/arena)")
    ap.add_argument("--bots", action="store_true", help="rerun: also re-execute the open seats' modules")
    a = ap.parse_args(argv)
    season = load(a.dir, "season.json")
    if a.cmd == "schedule":
        p = os.path.join(a.dir, "schedule.json")
        if os.path.exists(p) and load(a.dir, "schedule.json").get("draw"):
            raise SystemExit("schedule.json already has its draw; a drawn schedule is never remade")
        save(a.dir, "schedule.json", make_schedule(season))
        print(f"{len(make_schedule(season)['games'])} games")
    elif a.cmd == "draw":
        sched = load(a.dir, "schedule.json")
        if sched.get("draw"):
            raise SystemExit(f"already drawn: round {sched['draw']['round']}")
        rnd, rand = fetch_round(a.round)
        save(a.dir, "schedule.json", apply_draw(season, sched, rnd, rand))
        print(f"drand quicknet round {rnd}: {rand}")
    elif a.cmd == "standings":
        n = len(load(a.dir, "schedule.json")["games"])
        save(a.dir, "standings.json", standings(season, load(a.dir, "results.json"), n))
    elif a.cmd == "check":
        probs = check(season, load(a.dir, "schedule.json"), load(a.dir, "results.json"))
        print("\n".join(probs) or "ok")
        sys.exit(1 if probs else 0)
    elif a.cmd == "verify":
        only = {int(x) for x in a.only.split(",")} if a.only else None
        sys.exit(1 if verify(season, load(a.dir, "results.json"), only) else 0)
    elif a.cmd == "rerun":
        only = {int(x) for x in a.only.split(",")} if a.only else None
        sys.exit(1 if rerun(load(a.dir, "results.json"), only, a.arena, a.dir if a.bots else None) else 0)


if __name__ == "__main__":
    main()
