import json, os, time, urllib.request, uuid
import numpy as np

URL, KEY = os.environ["BATTLE_LAB_BOT_URL"], os.environ["BATTLE_LAB_BOT_KEY"]
assert abs(np.linalg.det(np.eye(64) * 2) / 2.0 ** 64 - 1) < 1e-9
x = np.array([2463534242], dtype=np.uint32)


def number(n):
    x[:] ^= x << np.uint32(13)
    x[:] ^= x >> np.uint32(17)
    x[:] ^= x << np.uint32(5)
    return int(x[0]) % n


def call(method, path, body=None):
    q = urllib.request.Request(URL + path, method=method, data=None if body is None else json.dumps(body).encode(),
                               headers={"Authorization": "Bearer " + KEY, "Content-Type": "application/json"})
    with urllib.request.urlopen(q, timeout=60) as r:
        return json.load(r)


def turn(game):
    o = call("GET", game + "/observation")
    me, lease, asked = o["playerId"], call("POST", game + "/lease", {"workerId": "w"}), set()
    options = lambda query, **a: call("POST", game + "/options", {"expectedVersion": o["version"], "query": query, "args": {**a, "cursor": 0}})["options"]
    while o["battlefield"]["currentPlayerId"] == me:
        pick = None
        for u in o["battlefield"]["units"]:
            if u["ownerId"] == me and not u["hasActed"] and u["id"] not in asked:
                asked.add(u["id"])
                if l := options("UNIT", unitId=u["id"]):
                    pick = l[number(len(l))]
                    break
        if not pick and number(4):
            if l := options("PRODUCTION"):
                pick = l[number(len(l))]
        o = call("POST", game + "/actions", {"submissionId": str(uuid.uuid4()), "expectedVersion": o["version"], "workerId": "w", "generation": lease["generation"],
                                             **({"optionId": pick["optionId"]} if pick else {"operation": "END_TURN"})})["observation"]
        if not pick:
            return


while True:
    for g in call("GET", "/games")["games"]:
        if g["phase"] == "PLAYING" and g["currentPlayerId"] == g["playerId"]:
            turn("/games/" + g["gameId"])
    time.sleep(0.02)
