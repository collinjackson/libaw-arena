import http.client, json, os, threading, time, urllib.error, urllib.request, uuid

URL = os.environ.get("BATTLE_LAB_BOT_URL", "https://battlelab.tv/playtest/api/bot/v1").rstrip("/")
KEY = os.environ["BATTLE_LAB_BOT_KEY"]
WORKER = "example-1"


class Refused(Exception):
    def __init__(self, status, code):
        super().__init__(f"{status} {code}")
        self.status, self.code = status, code


def call(method, path, body=None):
    """One request. If the server is busy or the answer is lost, wait and send the same thing again."""
    for attempt in range(10):
        request = urllib.request.Request(
            URL + path, method=method, data=None if body is None else json.dumps(body).encode(),
            headers={"Authorization": "Bearer " + KEY, "Content-Type": "application/json", "User-Agent": "example-bot/1"})
        wait = min(2 ** attempt, 15)
        try:
            with urllib.request.urlopen(request, timeout=40) as answer:
                return json.load(answer)
        except urllib.error.HTTPError as e:
            if e.code != 429 and e.code < 500:
                try:
                    code = json.load(e)["error"]["code"]
                except (ValueError, KeyError, TypeError):
                    code = "NO_CODE"
                raise Refused(e.code, code)
            wait = int(e.headers.get("Retry-After") or wait)
        except (OSError, ValueError, http.client.HTTPException):
            pass
        time.sleep(wait)
    raise SystemExit("the server can't be reached")


def options(game, version, query, **args):
    """Every choice of one kind, page by page."""
    cursor = 0
    while cursor is not None:
        page = call("POST", game + "/options", {"expectedVersion": version, "query": query, "args": {**args, "cursor": cursor}})
        yield from page["options"]
        cursor = page["nextCursor"]


def choose(game, seen, passed):
    """The next option to play, or None to end the turn. `passed`: what this turn has already asked about."""
    board, me, version = seen["battlefield"], seen["playerId"], seen["version"]
    if "power" not in passed:
        passed.add("power")
        for option in options(game, version, "POWER"):
            return option
    goals = [(p["x"], p["y"]) for p in board["properties"] if p["ownerId"] != me]
    far = lambda x, y: min((abs(x - a) + abs(y - b) for a, b in goals), default=0)
    for unit in board["units"]:
        if unit["ownerId"] != me or unit["hasActed"] or unit["id"] in passed:
            continue
        passed.add(unit["id"])
        best, best_score = None, 0
        for option in options(game, version, "UNIT", unitId=unit["id"]):
            first, last = option["actions"][0], option["actions"][-1]
            if last["type"] == "CAPTURE":
                score = 200
            elif last["type"] == "ATTACK":
                score = 100
            elif first["type"] == "MOVE" and last["type"] in ("MOVE", "WAIT"):      # a plain move: only if it gets closer
                end = first["path"][-1]
                score = far(unit["x"], unit["y"]) - far(end["x"], end["y"])
            else:       # anything else, or a type this bot doesn't know
                continue
            if score > best_score:
                best, best_score = option, score
        if best:
            return best
    if sum(u["ownerId"] == me for u in board["units"]) < 12:
        for option in options(game, version, "PRODUCTION"):
            if option["actions"][0]["unitType"] == "INFANTRY":
                return option
    return None


def set_up(game):
    """Pick a CO before the game starts: Sami for her Infantry, else the first on offer."""
    try:
        seen = call("GET", game + "/cos")
        offer = [co["id"] for co in seen["cos"] if co["available"]]
        seen = call("POST", game + "/co", {"expectedVersion": seen["version"], "coId": "sami" if "sami" in offer else offer[0]})
        call("POST", game + "/ready", {"expectedVersion": seen["version"], "ready": True})
    except Refused as e:
        print(game, e, flush=True)      # if it has started without us, play on


def play_turn(game):
    seen = call("GET", game + "/observation")
    lease, leased_at, passed = None, 0, set()
    while seen["phase"] == "PLAYING" and seen["battlefield"]["currentPlayerId"] == seen["playerId"]:
        option = choose(game, seen, passed)
        if time.monotonic() - leased_at > 20:       # take the lease, and renew it well within its 60 seconds
            lease, leased_at = call("POST", game + "/lease", {"workerId": WORKER}), time.monotonic()
        decision = {"submissionId": str(uuid.uuid4()), "expectedVersion": seen["version"], "workerId": WORKER, "generation": lease["generation"]}
        decision.update({"optionId": option["optionId"]} if option else {"operation": "END_TURN"})
        seen = call("POST", game + "/actions", decision)["observation"]


def turn(game):
    try:
        play_turn(game)
    except Refused as e:
        print(game, e, flush=True)      # main reads the game again, and goes on from there


def main():
    finished, chosen, playing = set(), set(), {}        # a thread for each game, so that they don't wait for each other
    while True:
        for g in call("GET", "/games")["games"]:
            game = "/games/" + g["gameId"]
            if g["phase"] == "GAME_OVER":
                if g["gameId"] not in finished:
                    finished.add(g["gameId"])
                    end = call("GET", game + "/observation")
                    print(g["gameId"], "won" if end["winnerId"] == end["playerId"] else "lost" if end["winnerId"] else "no winner", end["endReason"], flush=True)
            elif g["phase"] == "SETUP":
                if game not in chosen:
                    chosen.add(game)
                    set_up(game)
            elif g["currentPlayerId"] == g["playerId"] and g["runtime"]["status"] != "PAUSED":
                if game not in playing or not playing[game].is_alive():
                    playing[game] = threading.Thread(target=turn, args=(game,), daemon=True)
                    playing[game].start()
        time.sleep(3)


if __name__ == "__main__":
    main()
