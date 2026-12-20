#!/usr/bin/env python3
"""Train the starter bot: learn to pick moves like the people in recorded AWBW games.

    python3 train.py --games 3000            # download games, extract, train, write the weights
    python3 train.py --data DIR --games 3000 # use replays you already have (same layout)

Steps (each is a function below, and the notebook walks through the same ones):

1. download_dataset(): AWBW replay zips and their maps from the public dataset.
2. extract(): libaw's tools/awbw_zip.py turns each zip into turn records, and the Rust extractor
   (extract/) replays every recorded action in libaw's engine. At each action it describes the
   move the player chose and a few other legal moves, with the same features the bot uses in play.
3. fit(): a small neural network (numpy only) learns to give the chosen move the highest score.
4. save_weights(): writes model/weights.bin, which the bot builds in.
5. evaluate(): on games it never trained on, how often its top move is the one the person made.

Needs Python 3.9+, numpy, a Rust toolchain (rustup), and git. Runs on a laptop CPU.
"""
import argparse, json, os, shutil, subprocess, sys, time, urllib.request, zipfile
from pathlib import Path

import numpy as np

HERE = Path(__file__).resolve().parent
ARENA = HERE.parent.parent
CACHE = HERE / ".cache"

# The public AWBW replay dataset on Hugging Face (https://huggingface.co/datasets/battlelab/awbw-replays):
# an index with one row per game, and the replays packed into one zstd-compressed tar per month.
DATASET_URL = "https://huggingface.co/datasets/battlelab/awbw-replays/resolve/main"
# The replays have no terrain; that comes from the map, which AWBW serves by id. Each map is
# fetched once and kept, MAP_PAUSE seconds apart: AWBW is run by volunteers, so go gently.
AWBW_MAP = "https://awbw.amarriner.com/api/map/map_info.php?maps_id={mid}"
MAP_PAUSE = 5
USER_AGENT = "libaw-arena-starter-bot/0.1 (+https://github.com/collinjackson/libaw-arena)"

LIBAW_REPO = "https://github.com/collinjackson/libaw"


def log(*a):
    print(*a, flush=True)


# -- 1. Data ---------------------------------------------------------------------------------
# A data folder holds:
#   index.jsonl            one JSON object per game: id, maps_id, nplayers, team, fog
#   replays/<id>.zip       AWBW's "Download Replay" zip
#   maps/<maps_id>.json    AWBW's map_info JSON (with "Terrain Map")
# download_dataset() makes one from the public dataset; --data uses one you made yourself.

def _fetch(url, dest):
    if dest.exists():
        return
    dest.parent.mkdir(parents=True, exist_ok=True)
    tmp = dest.with_suffix(dest.suffix + ".part")
    req = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
    with urllib.request.urlopen(req, timeout=120) as r, open(tmp, "wb") as f:
        shutil.copyfileobj(r, f)
    tmp.rename(dest)


def wanted(game):
    """Two-player games without fog or teams: the kind the arena plays most."""
    return game.get("nplayers") == 2 and not game.get("team") and not game.get("fog")


def _zstd_reader(path):
    """A file object that decompresses a .zst file: Python 3.14's compression.zstd, else the
    zstandard package, else the zstd command."""
    try:
        from compression import zstd
        return zstd.open(path, "rb")
    except ImportError:
        pass
    try:
        import zstandard
        return zstandard.ZstdDecompressor().stream_reader(open(path, "rb"))
    except ImportError:
        pass
    if shutil.which("zstd"):
        return subprocess.Popen(["zstd", "-dc", str(path)], stdout=subprocess.PIPE).stdout
    sys.exit("Reading the dataset needs zstd: Python 3.14+, `pip install zstandard`, or the zstd command.")


def _unpack(shard, ids, replays):
    """Writes each game in `ids` from a dataset shard as an AWBW replay zip: the shard holds
    each game's two text files, which are the two files of AWBW's zip."""
    import tarfile
    texts = {}
    with tarfile.open(fileobj=_zstd_reader(shard), mode="r|") as tar:
        for m in tar:
            parts = m.name.split("/")
            if len(parts) != 2 or not m.isfile() or parts[0] not in ids:
                continue
            gid = parts[0]
            texts.setdefault(gid, {})[parts[1].removesuffix(".txt")] = tar.extractfile(m).read()
            if len(texts[gid]) == 2:
                with zipfile.ZipFile(replays / f"{gid}.zip", "w", zipfile.ZIP_DEFLATED) as z:
                    for name, data in texts.pop(gid).items():
                        z.writestr(name, data)


def download_dataset(dest=CACHE / "dataset", games=3000, url=DATASET_URL):
    """Downloads `games` games from the public dataset into `dest` (a data folder, see above),
    keeping what it has from earlier runs. It picks finished two-player games without fog or
    teams whose replays libaw's engine reproduces, from the most-played maps first, so it needs
    few maps from AWBW."""
    import csv, gzip
    dest = Path(dest)
    _fetch(f"{url}/index/games.csv.gz", dest / "games.csv.gz")
    rows = list(csv.DictReader(gzip.open(dest / "games.csv.gz", "rt", encoding="utf-8")))
    rows = [r for r in rows if r["nplayers"] == "2" and r["fog"] == "False" and r["team"] == "False"
            and r["finished"] == "True" and r.get("libaw_status", "ok") == "ok"]
    plays = {}
    for r in rows:
        plays[r["maps_id"]] = plays.get(r["maps_id"], 0) + 1
    rows.sort(key=lambda r: (-plays[r["maps_id"]], int(r["id"])))
    rows = rows[:games]
    (dest / "index.jsonl").write_text("".join(json.dumps({"id": int(r["id"]), "maps_id": int(r["maps_id"]),
        "nplayers": 2, "team": False, "fog": False}) + "\n" for r in rows))
    replays = dest / "replays"
    replays.mkdir(parents=True, exist_ok=True)
    by_shard = {}
    for r in rows:
        if not (replays / f"{r['id']}.zip").exists():
            by_shard.setdefault(r["shard"], set()).add(r["id"])
    for shard, ids in sorted(by_shard.items()):
        log(f"downloading {shard} for {len(ids)} games")
        _fetch(f"{url}/{shard}", dest / shard)
        _unpack(dest / shard, ids, replays)
    maps = sorted({r["maps_id"] for r in rows if not (dest / "maps" / f"{r['maps_id']}.json").exists()})
    for i, mid in enumerate(maps):
        log(f"fetching map {mid} from AWBW ({i + 1}/{len(maps)})")
        if i:
            time.sleep(MAP_PAUSE)
        m = dest / "maps" / f"{mid}.json"
        try:
            _fetch(AWBW_MAP.format(mid=mid), m)
            if not json.loads(m.read_text()).get("Terrain Map"):
                raise ValueError("no terrain")
        except (OSError, ValueError) as e:
            log(f"map {mid}: {e}; skipping its games")
            m.unlink(missing_ok=True)
    return dest


def read_index(data):
    p = Path(data) / "index.jsonl"
    return [json.loads(l) for l in p.read_text().splitlines() if l.strip()] if p.exists() else []


def games_in(data, games):
    """[(zip path, map path)] for up to `games` usable games in `data`, in a fixed order."""
    data = Path(data)
    index = read_index(data)
    if index:
        rows = [(g["id"], g["maps_id"]) for g in index if wanted(g)]
    else:   # no index: read each zip's map id (slower)
        aw = awbw_zip()
        rows = []
        for z in sorted((data / "replays").glob("*.zip")):
            info = aw.game_info(aw.read_zip(z.read_bytes())[1][0])
            rows.append((z.stem, info["maps_id"]))
    out = []
    for gid, mid in rows:
        z, m = data / "replays" / f"{gid}.zip", data / "maps" / f"{mid}.json"
        if z.exists() and m.exists():
            out.append((z, m))
        if len(out) == games:
            break
    return out


# -- 2. Extract ------------------------------------------------------------------------------

def libaw_dir(path=None):
    """A checkout of libaw (for tools/awbw_zip.py): --libaw, $LIBAW_DIR, a clone next to this
    repo, or a fresh shallow clone in .cache/."""
    for p in (path, os.environ.get("LIBAW_DIR"), ARENA.parent / "libaw", CACHE / "libaw"):
        if p and (Path(p) / "tools" / "awbw_zip.py").exists():
            return Path(p)
    log("cloning libaw (for its replay reader) into .cache/libaw")
    subprocess.run(["git", "clone", "--depth", "1", LIBAW_REPO, str(CACHE / "libaw")], check=True)
    return CACHE / "libaw"


def awbw_zip(libaw=None):
    sys.path.insert(0, str(libaw_dir(libaw) / "tools"))
    import awbw_zip as aw
    return aw


def extractor():
    """Builds the Rust extractor (once) and returns its path."""
    subprocess.run(["cargo", "build", "--release", "--quiet", "-p", "starter-extract"], cwd=ARENA, check=True)
    return ARENA / "target" / "release" / "starter-extract"


def _feed(games, args, libaw):
    """Runs the extractor with `args`, streaming the games' turn records into it; returns its
    JSON summary."""
    aw = awbw_zip(libaw)
    p = subprocess.Popen([str(extractor())] + args, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    t0 = time.time()
    for i, (z, m) in enumerate(games):
        try:
            grid = aw.terrain_grid(json.loads(Path(m).read_text()))
            for _, rec in aw.iter_records(Path(z).read_bytes(), grid):
                p.stdin.write(json.dumps(rec, separators=(",", ":")) + "\n")
        except (ValueError, KeyError, IndexError, zipfile.BadZipFile, OSError) as e:
            log(f"skipping {Path(z).name}: {e}")
        p.stdin.write("END\n")
        if (i + 1) % 100 == 0:
            log(f"  {i + 1}/{len(games)} games, {time.time() - t0:.0f} s")
    p.stdin.close()
    out = p.stdout.read()
    if p.wait() != 0:
        sys.exit("the extractor failed")
    return json.loads(out)


def _shard(job):
    games, out, negatives, keep, seed, libaw = job
    return _feed(games, ["data", str(out), "--negatives", str(negatives), "--keep", str(keep), "--seed", str(seed)], libaw)


def extract(games, out=CACHE / "features", negatives=15, keep=0.25, jobs=1, libaw=None):
    """Training data from `games`: returns (X, n), X of shape (decisions, 1 + negatives,
    features) with the chosen move first, n the number of legal moves at each decision."""
    out = Path(out)
    shutil.rmtree(out, ignore_errors=True)
    shards = [(games[i::jobs], out / f"shard-{i}", negatives, keep, i + 1, libaw) for i in range(jobs)]
    if jobs == 1:
        stats = [_shard(shards[0])]
    else:
        from multiprocessing import Pool
        with Pool(jobs) as pool:
            stats = pool.map(_shard, shards)
    total = {k: sum(s[k] for s in stats) for k in ("games", "decisions", "unmatched", "bad_turns", "kept")}
    total.update(features=stats[0]["features"], rows_per_decision=stats[0]["rows_per_decision"])
    (out / "summary.json").write_text(json.dumps(total))
    log(f"extracted {json.dumps(total)}")
    return load_features(out)


def load_features(out=CACHE / "features"):
    """The training data extract() wrote, to train again without extracting again."""
    out = Path(out)
    info = json.loads((out / "summary.json").read_text())
    shards = sorted(out.glob("shard-*"))
    X = np.concatenate([np.fromfile(d / "x.f32", dtype="<f4") for d in shards])
    X = X.reshape(-1, info["rows_per_decision"], info["features"])
    n = np.concatenate([np.fromfile(d / "n.u32", dtype="<u4") for d in shards])
    return X, n


# -- 3. Train --------------------------------------------------------------------------------

def init(n_in, hidden, seed=0):
    rng = np.random.default_rng(seed)
    return {"W1": rng.normal(0, np.sqrt(2 / n_in), (hidden, n_in)).astype(np.float32),
            "b1": np.zeros(hidden, np.float32),
            "w2": rng.normal(0, np.sqrt(1 / hidden), hidden).astype(np.float32),
            "b2": np.zeros(1, np.float32)}


def forward(p, X):
    """Scores for X (..., features): the network the bot runs (features/src/lib.rs, Model)."""
    z = X @ p["W1"].T + p["b1"]
    h = np.maximum(z, 0)
    return h @ p["w2"] + p["b2"][0], (z, h)


# Columns of a feature row (features/src/lib.rs): column 0 says "end the turn", and the last 11
# describe the whole position, the same for every move of a decision.
END_TURN_COL, POSITION_COLS = 0, 11


def with_end_turn(X, n):
    """Adds the end-the-turn move to each decision as an extra last row, and returns it with the
    logit offsets the loss needs, (B, R + 1). Ending the turn is one move among hundreds, so a
    random sample rarely includes it; scoring it every time teaches the model when to stop.

    Each sampled move stands for (n - 1) / K of the legal moves it was drawn from, so its score
    gets log((n - 1) / K) added: an estimate of the softmax over every legal move without scoring
    them all. Sampled copies of end-the-turn are left out (it has its own row), and its own row is
    left out when it's the chosen move (row 0)."""
    B, R, F = X.shape
    end = np.zeros((B, 1, F), X.dtype)
    end[:, 0, END_TURN_COL] = 1
    end[:, 0, F - POSITION_COLS:] = X[:, 0, F - POSITION_COLS:]
    offset = np.zeros((B, R + 1), np.float32)
    offset[:, 1:R] = np.log((n.astype(np.float32) - 1) / (R - 1))[:, None]
    offset[:, 1:R][X[:, 1:, END_TURN_COL] == 1] = -1e9
    offset[X[:, 0, END_TURN_COL] == 1, R] = -1e9
    return np.concatenate([X, end], 1), offset


def loss_and_grads(p, X, offset):
    """Softmax cross-entropy with the chosen move in row 0, scores shifted by `offset`
    (with_end_turn). Returns the loss, how often row 0 scores best, and the gradients."""
    B, R, F = X.shape
    s, (z, h) = forward(p, X)
    logits = s + offset
    m = logits.max(1, keepdims=True)
    e = np.exp(logits - m)
    prob = e / e.sum(1, keepdims=True)
    loss = float(np.mean(-np.log(prob[:, 0] + 1e-12)))
    acc = float(np.mean(logits.argmax(1) == 0))
    g = prob
    g[:, 0] -= 1
    g /= B                                  # d loss / d score, (B, R)
    gh = g[..., None] * p["w2"]             # (B, R, H)
    gz = gh * (z > 0)
    grads = {"w2": np.einsum("br,brh->h", g, h), "b2": np.array([g.sum()], np.float32),
             "W1": np.einsum("brh,brf->hf", gz, X), "b1": gz.sum((0, 1))}
    return loss, acc, grads


def fit(X, n, hidden=32, epochs=6, batch=256, lr=3e-3, seed=0, val_share=0.05, minutes=25):
    """Trains with Adam on (X, n); returns (params, mean, std, history). Features are scaled to
    mean 0 and spread 1 for training; save_weights() folds that back into the first layer."""
    rng = np.random.default_rng(seed)
    flat = X.reshape(-1, X.shape[-1])
    sample = flat[rng.choice(len(flat), min(len(flat), 200_000), replace=False)]
    mean, std = sample.mean(0), sample.std(0) + 1e-3
    order = rng.permutation(len(X))
    nval = max(1, int(len(X) * val_share))
    val, tr = order[:nval], order[nval:]
    def norm(idx):
        Xb, offset = with_end_turn(X[idx], n[idx])
        return (Xb - mean) / std, offset
    p = init(X.shape[-1], hidden, seed)
    m = {k: np.zeros_like(v) for k, v in p.items()}
    v = {k: np.zeros_like(v) for k, v in p.items()}
    t, t0, history = 0, time.time(), []
    for ep in range(epochs):
        rng.shuffle(tr)
        tl, ta, nb = 0.0, 0.0, 0
        for i in range(0, len(tr), batch):
            idx = np.sort(tr[i:i + batch])
            loss, acc, g = loss_and_grads(p, *norm(idx))
            t += 1
            for k in p:
                m[k] = 0.9 * m[k] + 0.1 * g[k]
                v[k] = 0.999 * v[k] + 0.001 * g[k] ** 2
                p[k] -= (lr * (m[k] / (1 - 0.9 ** t)) / (np.sqrt(v[k] / (1 - 0.999 ** t)) + 1e-8)).astype(np.float32)
            tl, ta, nb = tl + loss, ta + acc, nb + 1
        vl, va, _ = loss_and_grads(p, *norm(np.sort(val)))
        history.append({"epoch": ep + 1, "train_loss": tl / nb, "train_acc": ta / nb, "val_loss": vl, "val_acc": va,
                        "seconds": round(time.time() - t0)})
        log(f"epoch {ep + 1}: train loss {tl / nb:.3f}, val loss {vl:.3f}, val acc (vs {X.shape[1]} others) {va:.3f}, "
            f"{time.time() - t0:.0f} s")
        if time.time() - t0 > minutes * 60:
            log("time's up")
            break
    return p, mean, std, history


# -- 4. Save and check -----------------------------------------------------------------------

def save_weights(p, mean, std, path=HERE / "model" / "weights.bin"):
    """Writes the weights in the format the bot reads (Model in features/src/lib.rs), with the
    feature scaling folded in: W1 x' = (W1 / std) x - (W1 / std) mean."""
    W1 = p["W1"] / std
    b1 = p["b1"] - W1 @ mean
    hidden, n_in = W1.shape
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    with open(path, "wb") as f:
        f.write(b"SBM1" + np.array([n_in, hidden], "<u4").tobytes())
        for a in (W1, b1, p["w2"], p["b2"]):
            f.write(np.asarray(a, "<f4").ravel().tobytes())
    log(f"wrote {path} ({path.stat().st_size} bytes)")
    return path


def evaluate(games, weights=HERE / "model" / "weights.bin", libaw=None):
    """Top-1 accuracy over the whole legal list on `games`, next to picking at random."""
    r = _feed(games, ["eval", str(weights)], libaw)
    log(f"held-out games: picks the person's move {r['top1']:.1%} of the time (random: {r['random_top1']:.1%}), "
        f"{r['decisions']} decisions in {r['games']} games")
    return r


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--data", help="a folder of replays (index.jsonl, replays/, maps/); default: download")
    ap.add_argument("--games", type=int, default=3000, help="games to train on (default 3000)")
    ap.add_argument("--eval-games", type=int, default=100, help="held-out games to check it on (default 100)")
    ap.add_argument("--negatives", type=int, default=15, help="other legal moves sampled per decision")
    ap.add_argument("--keep", type=float, default=0.25, help="share of decisions kept (memory)")
    ap.add_argument("--hidden", type=int, default=32, help="hidden units")
    ap.add_argument("--epochs", type=int, default=6)
    ap.add_argument("--minutes", type=float, default=25, help="stop training after this long")
    ap.add_argument("--jobs", type=int, default=1, help="games converted in parallel")
    ap.add_argument("--libaw", help="a libaw checkout (default: next to this repo, else cloned)")
    ap.add_argument("--reuse", action="store_true", help="train on the data the last run extracted (.cache/features)")
    ap.add_argument("--out", default=str(HERE / "model" / "weights.bin"))
    a = ap.parse_args()

    data = Path(a.data) if a.data else download_dataset(games=a.games + a.eval_games)
    games = games_in(data, a.games + a.eval_games)
    train_games, eval_games = games[:-a.eval_games] if a.eval_games else games, games[len(games) - a.eval_games:]
    log(f"{len(train_games)} games to train on, {len(eval_games)} held out")
    t0 = time.time()
    if a.reuse:
        X, n = load_features()
    else:
        X, n = extract(train_games, negatives=a.negatives, keep=a.keep, jobs=a.jobs, libaw=a.libaw)
    t1 = time.time()
    log(f"{len(X)} decisions, {X.nbytes / 1e9:.2f} GB, extracted in {t1 - t0:.0f} s")
    p, mean, std, history = fit(X, n, hidden=a.hidden, epochs=a.epochs, minutes=a.minutes)
    t2 = time.time()
    log(f"trained in {t2 - t1:.0f} s")
    w = save_weights(p, mean, std, a.out)
    report = {"games": len(train_games), "decisions": int(len(X)), "extract_seconds": round(t1 - t0),
              "train_seconds": round(t2 - t1), "history": history}
    if eval_games:
        report["held_out"] = evaluate(eval_games, w, a.libaw)
    Path(w).with_name("train-report.json").write_text(json.dumps(report, indent=1) + "\n")


if __name__ == "__main__":
    main()
