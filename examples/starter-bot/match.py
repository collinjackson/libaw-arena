#!/usr/bin/env python3
"""Play the starter bot against another bot on the arena's map and count the results.

    python3 match.py --against ../../bots/out/greedy.wasm --games 100
    python3 match.py --against ../../bots/out/random.wasm --games 100 --mode fog

Each pair of games swaps who goes first; each pair has its own luck seed. Prints wins, losses
and draws for the starter bot, its score (a win is 1, a draw 1/2) and the score's standard error.
Needs the referee built (`cargo build --release` at the repo root) and the bot built
(`cd bot && cargo build --release --target wasm32-unknown-unknown`).
"""
import argparse, json, math, subprocess, sys, tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ARENA = HERE.parent.parent


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--against", required=True, help="the other bot's .wasm")
    ap.add_argument("--games", type=int, default=100)
    ap.add_argument("--bot", default=str(HERE / "bot/target/wasm32-unknown-unknown/release/starter_bot.wasm"))
    ap.add_argument("--map", default=str(ARENA / "maps/skirmish.json"))
    ap.add_argument("--mode", default="standard", help="standard, high-funds or fog (modes.json)")
    ap.add_argument("--seed", type=int, default=0, help="first seed")
    a = ap.parse_args()
    a.bot, a.against, a.map = (str(Path(x).resolve()) for x in (a.bot, a.against, a.map))
    referee = ARENA / "target/release/arena"
    other = Path(a.against).stem.removeprefix("bot_")
    name = "starter" if other != "starter" else "starter-a"
    w = l = d = 0
    with tempfile.TemporaryDirectory() as out:
        for k in range(math.ceil(a.games / 2)):
            # round-robin plays both seat orders, seeds seed and seed + 1.
            seed = a.seed + 2 * k
            subprocess.run([str(referee), "round-robin", "--map", a.map, "--mode", a.mode, "--seed", str(seed),
                            "--bot", f"{name}={a.bot}", "--bot", f"{other}={a.against}", "--out", out],
                           check=True, stdout=subprocess.DEVNULL, cwd=ARENA)
            row = next(r for r in json.loads(Path(out, "standings.json").read_text())["standings"] if r["bot"] == name)
            w, l, d = w + row["won"], l + row["lost"], d + row["drawn"]
            print(f"\r{w + l + d} games: {w}-{l}-{d}", end="", file=sys.stderr, flush=True)
    print(file=sys.stderr)
    n = w + l + d
    score = (w + d / 2) / n
    # Standard error of the mean score per game.
    var = (w * (1 - score) ** 2 + d * (0.5 - score) ** 2 + l * score ** 2) / n
    se = math.sqrt(var / n)
    print(json.dumps({"against": other, "mode": a.mode, "games": n, "won": w, "lost": l, "drawn": d,
                      "score": round(score, 3), "se": round(se, 3)}))


if __name__ == "__main__":
    main()
