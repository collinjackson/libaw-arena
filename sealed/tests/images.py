"""Plays the bots of images/ as they are, in whole games: once in plain Docker against Battle Lab's own bot API, and once
sealed, in the sandbox of the loader's image. Every move must be the same.

  python3 images.py BATTLE_LAB LIBAW_BIN LIBAW_DATA PARITY_BIN LOADER_IMAGE FOLDER IMAGE... < LIST

The first four are games.py's. FOLDER has IMAGE.tar for each image, as `sealed/author` packs it. LIST has a line
"START SEED DAYS" for each game. The bot plays both sides, each from a container of its own; a sealed one has no network.
All images play the same bot, so their games are also compared with each other. It exits 1 if a move differs."""
import asyncio, collections, json, os, subprocess, sys, time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "runner/tests"))
import games
from parity import Lab, bot_api
from aiohttp import web

loader, folder, images = sys.argv[5], os.path.abspath(sys.argv[6]), sys.argv[7:]
RIGHTS = ["--security-opt", "no-new-privileges", "--security-opt", "seccomp=unconfined", "--security-opt", "apparmor=unconfined"]


async def docker(*args, **kw):
    return await asyncio.create_subprocess_exec("docker", "run", "--rm", "-i", "--cpus", "2", *args, **kw)


class Open:
    """One side in plain Docker, asking Battle Lab's own API over HTTP."""

    async def start(self, image, me):
        self.me, self.lab, self.n = me, Lab(), 0
        self.api, entry = self.lab.api, self.lab.entry
        await self.api._tables()

        async def caller(r):
            return entry
        self.api._bot, self.api._count = caller, lambda *a: None
        self.api.records["bot"] = collections.defaultdict(int, id="bot", log=[], name="bot")
        self.api.ladder = self.api.practice = None
        app = web.Application()
        bot_api.routes(app, self.api)
        self.run = web.AppRunner(app)
        await self.run.setup()
        site = web.TCPSite(self.run, "127.0.0.1", 0)
        await site.start()
        port = site._server.sockets[0].getsockname()[1]
        self.ctx = {"pid": "p", "n": 1, "at": time.time(), "max_days": 30, "deletes": False, "turn_s": 300, "seeds": collections.defaultdict(str)}
        self.name = f"open-{os.getpid()}-{me}"
        self.p = await docker("--name", self.name, "--network", "host", "-e", f"BATTLE_LAB_BOT_URL=http://127.0.0.1:{port}{bot_api.PREFIX}", "-e", "BATTLE_LAB_BOT_KEY=k", image, stdin=subprocess.DEVNULL)

    async def move(self, p):
        obs = p["obs"]
        self.lab.entry["rules"] = {"cos": [q["co_name"] for q in bot_api.flat(obs["state"]["gameState"]["players"]) if int(q["players_id"]) == self.me]}
        return (await self.api.ask(self.lab.entry, {**self.ctx, "funds": p["funds"], "lab_units": obs["lab_units"]}, {**obs, "seams": obs.get("seams", False)}))[0]

    async def end(self):
        await (await asyncio.create_subprocess_exec("docker", "kill", self.name, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)).wait()
        await self.p.wait()
        await self.run.cleanup()


class Sealed:
    """One side in the loader's sandbox."""

    async def start(self, image, me):
        self.p = await docker("--network", "none", *RIGHTS, "-v", f"{folder}:/kit:ro", loader, "selftest", f"/kit/{image}.tar", stdin=subprocess.PIPE, stdout=subprocess.PIPE, limit=1 << 24)

    async def move(self, p):
        self.p.stdin.write((json.dumps(p["obs"], separators=(",", ":")) + "\n").encode())
        await self.p.stdin.drain()
        line = await self.p.stdout.readline()
        if not line:
            raise RuntimeError("the sandbox ended")
        return json.loads(line)

    async def end(self):
        self.p.stdin.close()
        await self.p.wait()


async def play(kind, image, start, seed, days):
    ref, sides, moves, slowest, first = games.Referee(start, seed, days), {}, [], 0, 0
    try:
        while True:
            p = ref.position()
            if p.get("over"):
                return moves, p["day"], (slowest, first)
            me = p["obs"]["player_id"]
            t, new = time.time(), me not in sides
            if new:
                sides[me] = kind()
                await sides[me].start(image, me)
            a = await asyncio.wait_for(sides[me].move(p), 150)
            if new:     # with the container's start
                first = max(first, time.time() - t)
            else:
                slowest = max(slowest, time.time() - t)
            if "error" in a:
                raise RuntimeError(f"move {len(moves)}: {a}")
            moves.append(a)
            ref.play(a)
    finally:
        for s in sides.values():
            await s.end()
        ref.close()


async def main():
    bad = n = 0
    for line in sys.stdin:
        start, seed, days = line.split()
        first = None
        for image in images:
            a, day, slow = await play(Open, image, start, seed, days)
            b, _, fast = await play(Sealed, image, start, seed, days)
            first, n = first or a, n + 1
            same = a == b == first
            bad += not same
            at = next((i for i, (x, y) in enumerate(zip(a, b)) if x != y), min(len(a), len(b)))
            print(f"{'same' if same else f'DIFFERENT at {at}'}  {image:8} {start.split('/')[-1]} seed {seed}: {len(a)} moves unsealed, {len(b)} sealed, to day {day}"
                  f"{'' if a == first else ', and another game than ' + images[0]}; slowest move {slow[0]:.2f} s, sealed {fast[0]:.2f} s; first {slow[1]:.1f} s, sealed {fast[1]:.1f} s", flush=True)
    print("RESULT:", f"{bad} DIFFERENT" if bad or not n else "SAME", f"({n} pairs of games)")
    return bool(bad) or not n


if __name__ == "__main__":
    sys.exit(asyncio.run(main()))
