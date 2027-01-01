"""Plays whole games through Battle Lab's bot API and again through the one packed in the runner, and compares them.

  python3 games.py BATTLE_LAB LIBAW_BIN LIBAW_DATA PARITY_BIN < LIST        (the same arguments as parity.py)

LIST has a line "START SEED DAYS" for each game: a start file, or a referee record whose start and COs are used. The same
bot plays both sides, picking by the seed from the options it is given, and each API has a referee of its own with the
same dice. So the two games stay the same only if every answer does. It compares every request, answer and move,
and stops a game at the first difference. The bot also sends requests that must be refused, between its moves:
an old version, an option of an earlier position, another lease, a resignation, a repeated submission, a
repeated name for another move, and questions in the other side's turn. It exits 1 if anything differs."""
import asyncio, collections, json, random, subprocess, sys, time

import parity
from parity import Lab, bot_api, clean, differ


class Referee:
    def __init__(self, start, seed, days):
        self.p = subprocess.Popen([parity.parity, "referee", start, str(seed), str(days)], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)

    def position(self):
        line = self.p.stdout.readline()
        if not line:
            raise RuntimeError("the referee stopped: it refused a move, or the start isn't for two")
        return json.loads(line)

    def play(self, action):
        self.p.stdin.write(json.dumps(action) + "\n")
        self.p.stdin.flush()

    def close(self):
        self.p.kill()
        self.p.wait()


class Real(Lab):
    """Battle Lab's side of a game, with a seat for each player."""
    n = 0

    def start(self):
        Real.n += 1
        self.at, self.players, self.asked, self.sent = time.time(), {}, {}, None

    async def question(self, me, p):
        obs = p["obs"]
        self.entry["rules"] = {"cos": [q["co_name"] for q in bot_api.flat(obs["state"]["gameState"]["players"]) if int(q["players_id"]) == me]}
        ctx = {"pid": "p", "n": Real.n, "at": self.at, "funds": p["funds"], "max_days": 30, "lab_units": obs["lab_units"], "deletes": False, "turn_s": 300,
               "seeds": collections.defaultdict(str)}
        self.asked[me] = asyncio.ensure_future(self.api.ask(self.entry, ctx, {**obs, "seams": obs.get("seams", False)}))
        while not any(s.player == me and s.ctx["n"] == Real.n and s.mine for s in self.api.seats.values()):
            await asyncio.sleep(0)
        self.players[me] = next(s for s in self.api.seats.values() if s.player == me and s.ctx["n"] == Real.n)

    async def call(self, me, what, body=None):
        self.seat = self.players[me]
        if what == "lease":
            return 200, await self.api.take_lease(self.seat, body, self.entry)
        return await self.ask(what, body or {})

    async def submit(self, me, body):
        """("move", action), or ("refused", answer)."""
        self.seat = self.players[me]
        self.sent = asyncio.ensure_future(self.ask("actions", body))
        await asyncio.wait({self.sent, self.asked[me]}, return_when=asyncio.FIRST_COMPLETED)
        if not self.asked[me].done():
            return "answer", self.sent.result()
        return "move", self.asked[me].result()[0]

    async def answer(self, me):
        return await self.sent

    def end(self):
        for t in [*self.asked.values(), self.sent]:
            if t:
                t.cancel()
        self.api.seats.clear()


class Packed:
    """The runner's side: a process for each player."""

    def start(self):
        self.players, self.paths = {}, {}

    async def question(self, me, p):
        new = me not in self.players
        if new:
            self.players[me] = parity.Packed()
        self.players[me].tell({"obs" if new else "next": p["obs"]})
        if new:
            self.paths[me] = "/games/" + self.players[me].tell({"ask": ["GET", "/games", None]})[1]["games"][0]["gameId"] + "/"

    async def call(self, me, what, body=None):
        return self.players[me].tell({"ask": ["POST" if body is not None else "GET", self.paths[me] + what, body]})

    async def submit(self, me, body):
        got = self.players[me].tell({"submit": ["POST", self.paths[me] + "actions", body]})
        return ("move", got["decided"]) if "decided" in got else ("answer", got["answer"])

    async def answer(self, me):
        return self.players[me].tell({"answer": True})["answer"]

    def end(self):
        for p in self.players.values():
            p.p.kill()
            p.p.wait()


class Bot:
    """One side's player. It knows only what the API tells it."""

    def __init__(self, api, me, seed, log):
        self.api, self.me, self.dice, self.log = api, me, random.Random(f"{seed} {me}"), log
        self.moves, self.n, self.last, self.old = 0, 0, None, None

    async def call(self, what, body=None, note=None):
        r = await self.api.call(self.me, what, body)
        self.log.append((what, note, clean(list(r))))
        return r[1]

    async def refused(self, name, body):
        kind, r = await self.api.submit(self.me, body)
        self.log.append(("refused " + name, kind, clean(r if kind == "move" else list(r))))
        if kind == "move":
            raise RuntimeError(name + " was taken as a move")

    async def options(self, ver, query, **args):
        out, cursor = [], 0
        # Battle Lab remembers 256 options of a position (KEPT_OPTIONS) and the runner all of them, so no more than 9 pages of 24.
        while cursor is not None and self.pages < 9:
            self.pages += 1
            r = await self.call("options", {"expectedVersion": ver, "query": query, "args": {**args, "cursor": cursor}}, [query, args, cursor])
            out += r.get("options", [])
            cursor = r.get("nextCursor")
        return out

    async def decide(self):
        dice = self.dice
        o = await self.call("observation")
        gen = (await self.call("lease", {"workerId": "w"}))["generation"]
        ver, self.n, self.pages = o["version"], self.n + 1, 0
        base = {"expectedVersion": ver, "workerId": "w", "generation": gen}
        field = o["battlefield"]
        found = []
        if self.moves == 0 or dice.random() < .1:
            found = await self.options(ver, "POWER")
        if not found and self.moves < 25:
            mine = [u for u in field["units"] if u["ownerId"] == o["playerId"] and not u["hasActed"]]
            for u in dice.sample(mine, min(3, len(mine))):
                found += await self.options(ver, "UNIT", unitId=u["id"])
            if not found or dice.random() < .15:
                found += await self.options(ver, "PRODUCTION")
        weight = {"ATTACK": 12, "CAPTURE": 12, "LAUNCH": 12, "UNLOAD": 6, "LOAD": 4, "JOIN": 2, "WAIT": 1}
        pick = dice.choices(found, [weight.get(x["actions"][-1]["type"], 4) for x in found])[0] if found else None
        if pick and dice.random() < .3:
            await self.call("preview", {"expectedVersion": ver, "optionId": pick["optionId"]}, pick["actions"])
        # What must be refused, some of the time.
        sid = f"s{self.n}"
        wrong = {"an old version": {**base, "expectedVersion": ver - 1, "submissionId": sid, "operation": "END_TURN"},
                 "another lease": {**base, "generation": gen + 7, "submissionId": sid, "operation": "END_TURN"},
                 "another worker": {**base, "workerId": "x", "submissionId": sid, "operation": "END_TURN"},
                 "a resignation": {**base, "submissionId": sid, "operation": "RESIGN"},
                 "no such option": {**base, "submissionId": sid, "optionId": "opt_1_999999"},
                 "an option and an operation": {**base, "submissionId": sid, "optionId": "opt_1_1", "operation": "END_TURN"}}
        if self.old:
            wrong["an earlier option"] = {**base, "submissionId": sid, "optionId": self.old}
        if self.last:
            wrong["a repeated submission"] = self.last
            wrong["a name used before"] = {**self.last, "expectedVersion": ver}
        for name in sorted(wrong):
            if dice.random() < .06:
                await self.refused(name, wrong[name])
        body = {**base, "submissionId": sid, **({"optionId": pick["optionId"]} if pick else {"operation": "END_TURN"})}
        if pick:
            self.old = pick["optionId"]
        self.last, self.moves = body, self.moves + 1 if pick else 0
        kind, action = await self.api.submit(self.me, body)
        self.log.append(("move", pick and pick["actions"], [kind, clean(action)]))
        if kind != "move":
            raise RuntimeError(f"a move wasn't taken: {action}")
        return action


async def play(api, start, seed, days):
    """The log of a game: every request with its answer, and every move."""
    log, bots, notes = [], {}, collections.Counter()
    ref = Referee(start, seed, days)
    api.start()
    waiting = None
    try:
        while True:
            p = ref.position()
            notes.update(k for k, v in p["note"].items() if v)
            if p.get("over"):
                return log, notes, p["day"]
            me = p["obs"]["player_id"]
            await api.question(me, p)
            if waiting is not None:
                log.append(("the move's answer", None, clean(list(await api.answer(waiting)))))
                waiting = None
            bot = bots.setdefault(me, Bot(api, me, seed, log))
            action = await bot.decide()
            notes["moves"] += 1
            if action["type"] == "end_turn":
                log.append(("the turn's end", None, clean(list(await api.answer(me)))))
                # Now it is the other side's turn.
                o = await bot.call("observation")
                await bot.call("options", {"expectedVersion": o["version"], "query": "POWER"})
            else:
                waiting = me
            ref.play(action)
    finally:
        api.end()
        ref.close()


async def main():
    real, bad, total = Real(), 0, collections.Counter()
    await real.api._tables()
    for line in sys.stdin:
        start, seed, days = line.split()
        a, notes, day = await play(real, start, int(seed), int(days))
        try:
            b, other, _ = await play(Packed(), start, int(seed), int(days))
        except Exception as e:      # the same bot went another way, so it met a difference before
            sys.exit(f"{start} seed {seed}: the packed API's game stopped: {type(e).__name__}: {e}")
        total.update(notes)
        total.update(games=1, compared=len(a))
        total.update("asked: " + x[0] for x in a)
        at = next((i for i, (x, y) in enumerate(zip(a, b)) if x != y), None if len(a) == len(b) else min(len(a), len(b)))
        print(f"{'DIFFERENT' if at is not None else 'same'}  {start.split('/')[-1]} seed {seed}: {len(a)} answers and moves, to day {day}, {dict(notes)}", flush=True)
        if at is not None:
            bad += 1
            x, y = (l[at] if at < len(l) else ("the end", None, None) for l in (a, b))
            print(f"   at {at}: {x[0]}, asked {json.dumps(x[1])[:300]}")
            for where, p, q in list(differ(list(x), list(y)))[:6]:
                print(f"   {where}\n     Battle Lab: {json.dumps(p)[:300]}\n     packed:     {json.dumps(q)[:300]}")
    print("\nTOTAL:", json.dumps(total, sort_keys=True))
    print("RESULT:", f"{bad} DIFFERENT" if bad or not total["games"] else "SAME")
    return bool(bad) or not total["games"]


if __name__ == "__main__":
    sys.exit(asyncio.run(main()))
