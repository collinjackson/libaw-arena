"""Puts the same positions through Battle Lab's bot API and the one packed in the runner, and compares every answer.

  parity positions... | python3 parity.py BATTLE_LAB LIBAW_BIN LIBAW_DATA PARITY_BIN [--show N]

BATTLE_LAB: a battle-lab checkout (its server/bot_api.py is what runs). LIBAW_BIN: libaw's awbw-replay with --legal.
LIBAW_DATA: libaw's data folder. PARITY_BIN: this crate's `parity` (--features parity). Positions come on
stdin (src/parity.rs). It prints a count for each kind of difference, with an example, and exits 1 if there is one.

Left out of the comparison, because they differ by design (../README.md, "Where the API differs"): ids of the game and the
bot, versions, option ids, times, the bot's seed, the turn's seconds, and whether the game says it is in fog."""
import asyncio, collections, json, random, subprocess, sys, time
from pathlib import Path
from types import SimpleNamespace

lab, libaw_bin, data, parity = sys.argv[1:5]
SHOW = int(sys.argv[sys.argv.index("--show") + 1]) if "--show" in sys.argv else 1
sys.path.insert(0, str(Path(lab) / "server"))
import bot_api

DROP = {"gameId", "botId", "version", "committedVersion", "optionId", "updatedAt", "turnStartedAt", "expiresAt", "botSeed", "turnTimeLimitSeconds", "fogOfWar",
        "submissionId", "generation", "lastSeenAt", "createdAt"}
found, examples, compared = collections.Counter(), {}, collections.Counter()


def clean(v):
    if isinstance(v, dict):
        return {k: clean(x) for k, x in v.items() if k not in DROP}
    if isinstance(v, list):
        return [clean(x) for x in v]
    return float(v) if isinstance(v, (int, float)) and not isinstance(v, bool) else v


def keyed(l):
    """A list of things that have an id (or a unit table's type), by it."""
    for k in ("id", "type"):
        if l and all(isinstance(x, dict) and k in x for x in l) and len({x[k] for x in l}) == len(l):
            return {x[k]: x for x in l}


def differ(a, b, path=""):
    """(path, Battle Lab's, the runner's) for every leaf that differs. Lists of things with ids are compared by id."""
    if isinstance(a, dict) and isinstance(b, dict):
        for k in sorted(set(a) | set(b)):
            if k not in a or k not in b:
                yield f"{path}.{k}", a.get(k, "(absent)"), b.get(k, "(absent)")
            else:
                yield from differ(a[k], b[k], f"{path}.{k}")
    elif isinstance(a, list) and isinstance(b, list):
        x, y = keyed(a), keyed(b)
        if x is not None and y is not None:
            for k in sorted(set(x) | set(y)):
                if k not in x or k not in y:
                    yield f"{path}[].missing", x.get(k, "(absent)"), y.get(k, "(absent)")
                else:
                    yield from differ(x[k], y[k], f"{path}[]")
            if list(x) != list(y) and set(x) == set(y):
                yield f"{path}.order", list(x)[:6], list(y)[:6]
        elif len(a) != len(b):
            yield f"{path}.length", len(a), len(b)
        else:
            for p, q in zip(a, b):
                yield from differ(p, q, f"{path}[]")
    elif a != b:
        yield path, a, b


class Packed:
    def __init__(self):
        self.p = subprocess.Popen([parity, "serve"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)

    def tell(self, m):
        self.p.stdin.write(json.dumps(m) + "\n")
        self.p.stdin.flush()
        return json.loads(self.p.stdout.readline())


class Lab:
    """Battle Lab's API with no server: one bot, one game, the referee's request by hand."""

    def __init__(self):
        load = lambda n: json.loads((Path(data) / n).read_text())
        entry = {"name": "bot", "mode": "session", "enabled": True, "caps": {"at_once": 9}}
        reg = SimpleNamespace(health={}, get=lambda n: entry)
        self.api = bot_api.BotApi(SimpleNamespace(get=lambda pid: None, cos=list(load("cos.json"))), reg, None, libaw_bin, load("terrain.json"), load("units.json"), load("cos.json"))
        self.api.records["bot"] = {"id": "bot"}
        self.api.gone = lambda name: False
        self.api.online = lambda name: True
        self.api._check = lambda s: None
        self.entry, self.n = entry, 0

    async def position(self, p):
        self.n += 1
        obs = p["obs"]
        # Its CO is chosen already, so that is the one on offer.
        self.entry["rules"] = {"cos": [p["co_name"] for p in bot_api.flat(obs["state"]["gameState"]["players"]) if int(p["players_id"]) == obs["player_id"]]}
        ctx = {"pid": "p", "n": self.n, "at": time.time(), "funds": p["funds"], "max_days": 30, "lab_units": obs["lab_units"], "deletes": False, "turn_s": 300,
               "seeds": collections.defaultdict(str)}
        self.asked = asyncio.ensure_future(self.api.ask(self.entry, ctx, {**obs, "seams": obs.get("seams", False)}))
        while not (self.api.seats and (s := next(reversed(self.api.seats.values()))).mine and s.ctx["n"] == self.n):
            await asyncio.sleep(0)
        self.seat = s
        await self.api.take_lease(s, {"workerId": "w"}, self.entry)
        self.gen = s.generation

    async def ask(self, what, body):
        try:
            return 200, await {"observation": self.api.observation, "cos": self.api.cos, "options": self.api.query, "preview": self.api.preview, "actions": self.api.submit}[what](self.seat, body, self.entry)
        except bot_api.Refused as e:
            return e.status, {"error": {"code": e.code}}

    def close(self):
        self.asked.cancel()
        self.api.seats.clear()


async def main():
    packed, real, dice, count, aboard = Packed(), Lab(), random.Random(1), 0, 0
    await real.api._tables()
    for line in sys.stdin:
        pos = json.loads(line)
        count += 1
        obs = pos["obs"]
        await real.position(pos)
        packed.tell({"obs": obs})
        game = packed.tell({"ask": ["GET", "/games", None]})[1]["games"][0]
        path, ver = "/games/" + game["gameId"], {"real": real.seat.version, "packed": game["version"]}
        lease = packed.tell({"ask": ["POST", path + "/lease", {"workerId": "w"}]})[1]

        async def both(what, body=None, packed_body=None, tag=None):
            """The same request to each, with each one's own version; the two answers."""
            post = body is not None
            b1 = {"expectedVersion": ver["real"], **body} if post else {}
            b2 = {"expectedVersion": ver["packed"], **(packed_body or body)} if post else None
            r1 = await real.ask(what, b1)
            r2 = packed.tell({"ask": ["POST" if post else "GET", f"{path}/{what}", b2]})
            name = tag or what
            compared[name] += 1
            for at, a, b in differ([clean(r1[1]), r1[0]], [clean(r2[1]), r2[0]]):
                # A board is the same thing wherever it comes back.
                key = "battlefield" + at.split("attlefield", 1)[1] if "attlefield" in at else f"{name}{at}"
                found[key] += 1
                if len(examples.setdefault(key, [])) < SHOW:
                    examples[key].append((pos["from"], json.dumps(body)[:160], json.dumps(a)[:300], json.dumps(b)[:300]))
            return r1[1], r2[1]

        o, _ = await both("observation")
        await both("cos")
        field = o["battlefield"]
        seen = collections.Counter()

        async def pages(query, **args):
            cursor = 0
            while cursor is not None:
                a, b = await both("options", {"query": query, "args": {**args, "cursor": cursor}}, tag=f"options {query}")
                if "options" not in a or "options" not in b:
                    return
                # One preview of each kind of action, and a few attacks. At once: Battle Lab forgets the oldest options of a turn.
                pairs = [(x, y) for x, y in zip(a["options"], b["options"]) if x["actions"] == y["actions"]]
                for x, y in dice.sample(pairs, len(pairs)):
                    kind = x["actions"][-1]["type"]
                    if seen[kind] < (3 if kind == "ATTACK" else 1):
                        seen[kind] += 1
                        await both("preview", {"optionId": x["optionId"]}, {"optionId": y["optionId"]}, tag=f"preview {kind}")
                cursor = a["nextCursor"]

        await pages("POWER")
        await pages("PRODUCTION")
        mine = [u for u in field["units"] if u["ownerId"] == o["playerId"]]
        for u in dice.sample(mine, len(mine)):
            await pages("UNIT", unitId=u["id"])
        for u in dice.sample(mine, min(2, len(mine))):
            await both("options", {"query": "UNIT", "args": {"unitId": u["id"], "destination": {"x": u["x"], "y": u["y"]}}}, tag="options UNIT to")
        for p in dice.sample(field["properties"], min(2, len(field["properties"]))):
            await both("options", {"query": "PRODUCTION", "args": {"propertyId": p["id"]}}, tag="options PRODUCTION at")
        # Requests that must be refused, and how.
        carried = {u["id"] for u in field["units"] if u["ownerId"] != o["playerId"] and "carriedBy" in u}
        aboard += bool(carried)
        for c in sorted(carried):
            await both("options", {"query": "UNIT", "args": {"unitId": c}}, tag="refused")
        theirs = next((u["id"] for u in field["units"] if u["ownerId"] != o["playerId"]), "infantry_1")
        for q in ({"query": "UNIT", "args": {}}, {"query": "UNIT", "args": {"unitId": "none_1"}}, {"query": "UNIT", "args": {"unitId": theirs}}, {"query": "MAP"}, {"query": "POWER", "args": {"unitId": "x"}},
                  {"query": "POWER", "args": {"cursor": -1}}, {"query": "PRODUCTION", "args": {"propertyId": "city_99_99"}}, {"query": "UNIT", "args": {"unitId": theirs, "destination": {"x": 999, "y": 0}}},
                  {"query": "POWER", "more": 1}, {"query": "POWER", "expectedVersion": 1}):
            await both("options", q, tag="refused")
        await both("preview", {"optionId": "opt_none"}, tag="refused")
        # The end of the turn: the board as the opponent's turn begins.
        turn = {"submissionId": "s1", "workerId": "w", "operation": "END_TURN"}
        await both("actions", {**turn, "operation": "RESIGN", "generation": real.gen}, {**turn, "operation": "RESIGN", "generation": lease["generation"]}, tag="refused")
        await both("actions", {**turn, "generation": real.gen}, {**turn, "generation": lease["generation"]}, tag="end of turn")
        real.close()
    if count > 50 and not aboard:
        sys.exit("no position had an enemy's loaded transport in sight, so that wasn't compared")
    print(f"{aboard} positions with an enemy's loaded transport in sight")
    print(f"{count} positions; answers compared: {dict(compared)}")
    for key, n in found.most_common():
        print(f"\n{n:7} {key}")
        for where, body, a, b in examples[key]:
            print(f"        at {where}, asked {body}\n        Battle Lab: {a}\n        packed:     {b}")
    print("\nRESULT:", "DIFFERENT" if found else "SAME")
    return bool(found)


if __name__ == "__main__":
    sys.exit(asyncio.run(main()))
