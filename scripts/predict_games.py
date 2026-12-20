#!/usr/bin/env python3
"""Lay out finished games for `arena predict score` (docs/predict-abi.md): one folder per game
holding meta.json (id, source, when it started/ended, link, winners) and its turns, gzipped.

    scripts/predict_games.py awbw  --zips DIR --maps DIR --libaw-tools DIR --out GAMES [--since YYYY-MM-DD]
    scripts/predict_games.py arena --turns DIR --out GAMES [--since YYYY-MM-DD]

awbw: AWBW replay zips (the game page's "Download Replay"), read with libaw's tools/awbw_zip.py;
MAPS holds AWBW map files as MAPS_ID.json (the zip has no terrain). Only finished games with a
recorded result (AWBW's GameOver) and no fog; a game whose map is missing is skipped and retried
on the next run. --since: only games that ended on or after the date.

arena: the Arena's kept turns, TURNS/GAME/NNNN.json (libaw storyboards; Battle Lab keeps them).
Only games whose last turn carries `over` (the result). The game id is its start time in Unix
seconds.

Already laid-out games are left alone; games that can never be scored (unfinished, fog, no result)
are listed in GAMES/.skipped so they aren't read again. Standard library only. No network.
"""
import argparse
import datetime as dt
import gzip
import json
import sys
from pathlib import Path


def gz_write(path, text):
    with gzip.open(path, "wt", compresslevel=6) as f:
        f.write(text)


def skipped(out):
    p = out / ".skipped"
    return p, set(p.read_text().split()) if p.exists() else set()


def awbw(a):
    sys.path.insert(0, str(Path(a.libaw_tools).resolve()))
    import awbw_zip  # noqa: E402
    out = Path(a.out)
    out.mkdir(parents=True, exist_ok=True)
    skip_f, skip = skipped(out)
    new_skips, made, no_map = [], 0, 0
    for z in sorted(Path(a.zips).glob("*.zip")):
        gid = z.stem
        key = "awbw-" + gid
        if key in skip or (out / key / "meta.json").exists():
            continue
        try:
            data = z.read_bytes()
            _, states, turns = awbw_zip.read_zip(data)
            info = awbw_zip.game_info(states[0], turns[-1][2] if turns else None)
        except Exception as e:  # a damaged zip
            print(f"{gid}: unreadable: {e}", file=sys.stderr)
            new_skips.append(key)
            continue
        over = info.get("game_over") or {}
        ended = over.get("gameEndDate")
        if info.get("fog") or not awbw_zip.finished(turns) or not ended or not over.get("winners") and not over.get("losers"):
            new_skips.append(key)
            continue
        if a.since and ended < a.since:
            continue
        mp = Path(a.maps) / f"{info['maps_id']}.json"
        if not mp.exists():
            no_map += 1
            continue
        grid = awbw_zip.terrain_grid(json.loads(mp.read_text()))
        d = out / key
        d.mkdir(exist_ok=True)
        n = 0
        try:
            for name, rec in awbw_zip.iter_records(data, grid):
                gz_write(d / (name + ".gz"), json.dumps(rec, separators=(",", ":")))
                n += 1
        except Exception as e:  # a zip whose snapshots and actions don't line up
            print(f"{gid}: unreadable: {e}", file=sys.stderr)
            for f in d.iterdir():
                f.unlink()
            d.rmdir()
            new_skips.append(key)
            continue
        meta = {"id": int(gid), "source": "awbw", "ended": ended, "started": (info.get("start_date") or "")[:10] or None,
                "link": f"https://awbw.amarriner.com/game.php?games_id={gid}", "winners": over.get("winners") or [],
                "losers": over.get("losers") or [], "turns": n}
        (d / "meta.json").write_text(json.dumps(meta))
        made += 1
    if new_skips:
        with skip_f.open("a") as f:
            f.write("".join(k + "\n" for k in new_skips))
    print(f"awbw: {made} games laid out, {len(new_skips)} skipped for good, {no_map} waiting for a map")


def arena(a):
    out = Path(a.out)
    out.mkdir(parents=True, exist_ok=True)
    skip_f, skip = skipped(out)
    made = 0
    for g in sorted(Path(a.turns).iterdir()):
        if not g.is_dir() or not g.name.isdigit():
            continue
        key = "arena-" + g.name
        if key in skip or (out / key / "meta.json").exists():
            continue
        files = sorted(g.glob("[0-9]*.json"))
        if not files:
            continue
        try:
            last = json.loads(files[-1].read_text())
        except ValueError:
            continue
        over = last.get("over")
        if not isinstance(over, dict):
            continue  # still being played, or its end wasn't kept
        started = dt.datetime.fromtimestamp(int(g.name), dt.timezone.utc)
        if a.since and started.date().isoformat() < a.since:
            continue
        d = out / key
        d.mkdir(exist_ok=True)
        for f in files:
            sb = json.loads(f.read_text())
            sb.pop("over", None)
            sb.pop("exhibition", None)
            gz_write(d / (f.name + ".gz"), json.dumps(sb, separators=(",", ":")))
        meta = {"id": int(g.name), "source": "arena", "started": started.isoformat().replace("+00:00", "Z"),
                "ended": started.date().isoformat(), "link": None, "map": (last.get("exhibition") or {}).get("map"),
                "winners": [int(w) for w in over.get("winners") or [] if str(w).isdigit()], "turns": len(files)}
        (d / "meta.json").write_text(json.dumps(meta))
        made += 1
    print(f"arena: {made} games laid out")


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("kind", choices=["awbw", "arena"])
    ap.add_argument("--zips")
    ap.add_argument("--maps")
    ap.add_argument("--libaw-tools")
    ap.add_argument("--turns")
    ap.add_argument("--out", required=True)
    ap.add_argument("--since")
    a = ap.parse_args()
    if a.kind == "awbw":
        if not (a.zips and a.maps and a.libaw_tools):
            ap.error("awbw needs --zips, --maps and --libaw-tools")
        awbw(a)
    else:
        if not a.turns:
            ap.error("arena needs --turns")
        arena(a)


if __name__ == "__main__":
    main()
