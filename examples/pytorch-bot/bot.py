"""A neural bot for Battle Lab's bot API: the network's policy picks a few options, and its value compares where they lead.

The API's side is the guide's own bot (https://battlelab.tv/bots/guide). It reads two variables: BATTLE_LAB_BOT_URL, the
API's address (sealed/author sets it), and BATTLE_LAB_BOT_KEY."""
import copy, http.client, json, os, sys, time, urllib.error, urllib.request, uuid

import numpy as np

import net

URL = os.environ.get("BATTLE_LAB_BOT_URL", "https://battlelab.tv/playtest/api/bot/v1").rstrip("/")
KEY = os.environ["BATTLE_LAB_BOT_KEY"]
NET = os.environ.get("NET", "weights.pt")
WIDTH = int(os.environ.get("WIDTH", 6))     # how many options the value network compares
# A private bot has 60 minutes of thinking for a whole game of up to 30 days. That, not the 110 seconds for a decision, is the limit to plan for.
TURN = float(os.environ.get("TURN_SECONDS", 90))


class Refused(Exception):
    pass


def call(method, path, body=None):
    """One request. If the server is busy or the answer is lost, wait and send the same thing again."""
    for failures in range(10):
        request = urllib.request.Request(URL + path, method=method, data=None if body is None else json.dumps(body).encode(),
                                         headers={"Authorization": "Bearer " + KEY, "Content-Type": "application/json", "User-Agent": "pytorch-bot/1"})
        wait = min(2 ** failures, 15)
        try:
            with urllib.request.urlopen(request, timeout=40) as answer:
                return json.load(answer)
        except urllib.error.HTTPError as e:
            if e.code != 429 and e.code < 500:
                raise Refused(f"{e.code} {e.read(500).decode(errors='replace')}")
            wait = int(e.headers.get("Retry-After") or wait)
        except (OSError, ValueError, http.client.HTTPException):
            pass
        time.sleep(wait)
    raise SystemExit("the server can't be reached")


def options(game, version, query, **args):
    cursor = 0
    while cursor is not None:
        page = call("POST", game + "/options", {"expectedVersion": version, "query": query, "args": {**args, "cursor": cursor}})
        yield from page["options"]
        cursor = page["nextCursor"]


def prior(policy, option, board):
    """The policy's score of an option: what its planes say at its tiles, added up."""
    first, last = option["actions"][0], option["actions"][-1]
    kind = last["type"]
    if kind == "BUILD":
        p = next(p for p in board["properties"] if p["id"] == last["propertyId"])
        return policy[net.B[last["unitType"]], p["y"], p["x"]]
    if kind == "ACTIVATE_POWER":
        return policy[net.A[kind]].mean()
    if "path" in first:
        start, end = first["path"][0], first["path"][-1]
    else:
        start = end = next(u for u in board["units"] if u["id"] in (first.get("transportId"), first.get("unitId")))
    return policy[0, start["y"], start["x"]] + policy[1, end["y"], end["x"]] + policy[net.A[kind], end["y"], end["x"]]


def after(game, version, option, board):
    """The board after an option. For an attack the preview has the damage, and this takes its middle."""
    seen = call("POST", game + "/preview", {"expectedVersion": version, "optionId": option["optionId"]})["preview"]
    if "projectedBattlefield" in seen:
        return seen["projectedBattlefield"]
    board, attack = copy.deepcopy(board), option["actions"][-1]
    units = {u["id"]: u for u in board["units"]}
    me, end = units[attack["unitId"]], attack["path"][-1]
    me.update(x=end["x"], y=end["y"], hasActed=True)
    for unit, damage in (units.get(attack.get("targetId")), seen.get("attackDamage")), (me, seen.get("counterDamage")):
        if unit and damage and unit["hp"]:
            unit["hp"] = max(0, unit["hp"] - (damage["min"] + damage["max"]) / 2)
    board["units"] = [u for u in board["units"] if u["hp"] != 0]
    return board


def pick(evaluate, game, seen, found, width):
    """The best of `found` by a search one option deep."""
    board, me = seen["battlefield"], seen["playerId"]
    policy = evaluate(net.encode(board, me)[None])[0][0]
    scored = sorted(((prior(policy, o, board), i) for i, o in enumerate(found) if o["actions"][-1]["type"] in net.A or o["actions"][-1]["type"] == "BUILD"), reverse=True)
    best = [found[i] for _, i in scored[:max(width, 1)]]
    if len(best) < 2:
        return best[0] if best else None
    boards = [after(game, seen["version"], o, board) for o in best]
    values = evaluate(np.stack([net.encode(b, me) for b in boards]))[1]      # all at once: a batch is faster than one by one
    return best[int(values.argmax())]


def choose(evaluate, game, seen, passed, width):
    """The next option to play, or None to end the turn: a power, each unit once, then builds."""
    board, me, version = seen["battlefield"], seen["playerId"], seen["version"]
    if "power" not in passed:
        passed.add("power")
        for option in options(game, version, "POWER"):
            return option
    for unit in board["units"]:
        if unit["ownerId"] == me and not unit["hasActed"] and unit["id"] not in passed:
            passed.add(unit["id"])
            if option := pick(evaluate, game, seen, list(options(game, version, "UNIT", unitId=unit["id"])), width):
                return option
    return pick(evaluate, game, seen, list(options(game, version, "PRODUCTION")), width)


def play_turn(evaluate, game):
    seen = call("GET", game + "/observation")
    lease, leased_at, passed, began = None, 0, set(), time.monotonic()
    while seen["phase"] == "PLAYING" and seen["battlefield"]["currentPlayerId"] == seen["playerId"]:
        option = choose(evaluate, game, seen, passed, WIDTH if time.monotonic() - began < TURN else 1)     # late: the policy alone
        if lease is None or time.monotonic() - leased_at > 20:
            lease, leased_at = call("POST", game + "/lease", {"workerId": "pytorch-bot"}), time.monotonic()
        decision = {"submissionId": str(uuid.uuid4()), "expectedVersion": seen["version"], "workerId": "pytorch-bot", "generation": lease["generation"]}
        decision.update({"optionId": option["optionId"]} if option else {"operation": "END_TURN"})
        seen = call("POST", game + "/actions", decision)["observation"]


def main():
    evaluate = net.Runner(NET)
    print("the network is loaded", file=sys.stderr, flush=True)
    while True:
        for g in call("GET", "/games")["games"]:       # one game at a time; the guide's bot shows how to play several
            if g["phase"] == "PLAYING" and g["currentPlayerId"] == g["playerId"]:
                try:
                    play_turn(evaluate, "/games/" + g["gameId"])
                except Refused as e:
                    print(g["gameId"], e, file=sys.stderr, flush=True)     # read the game again, and go on from there
        time.sleep(0.2 if "127.0.0.1" in URL else 3)


if __name__ == "__main__":
    main()
