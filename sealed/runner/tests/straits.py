"""Prints the start of a two-player game on a small map with sea, air, pipes and a lab, for tests/parity.py.
The map was drawn for this test (CC0). The bottom half is the top one turned around."""
import json

TOP = """
~~p..f.~~~e~~.m.n.f.
~cHa..m.s~~~s..n..f.
pb.c.f...s~~..N...m.
~..b..n..~~s.f..X|X.
~s..m..T.s~~.O...A..
~~..n.f...~~s..L..n.
~e~P....n..~~~.f....""".split()
TILE = {".": 1, "m": 2, "f": 3, "~": 28, "s": 29, "e": 33, "|": 102, "X": 114, "O": 111, "n": 34, "N": 35, "A": 36, "P": 37, "T": 133, "L": 145,
        "c": 38, "b": 39, "a": 40, "p": 41, "H": 42}
rows = [[(t, 1) for t in r] for r in TOP] + [[(t, 2) for t in reversed(r)] for r in reversed(TOP)]
assert {len(r) for r in rows} == {20}
terrain, buildings = [], []
for x in range(20):
    terrain.append([])
    buildings.append([])
    for y, row in enumerate(rows):
        t, side = row[x]
        owned = t in "cbapH"
        tid = TILE[t] + (5 if owned and side == 2 else 0)
        terrain[x].append({"tiles_x": x, "tiles_y": y, "terrain_id": tid})
        if owned or t in "nNAPTLX":
            buildings[x].append({"buildings_x": x, "buildings_y": y, "terrain_id": tid, "buildings_players_id": 100 + side if owned else None, "buildings_capture": 99 if t == "X" else 20})
players = [{"players_id": 100 + n, "players_team": str(100 + n), "co_name": "Andy", "players_order": n, "players_funds": 0, "players_income": 5000, "players_eliminated": "N", "players_co_power_on": "N",
            "players_co_power": 0, "players_co_max_power": 270000, "players_co_max_spower": 540000, "countries_name": c, "countries_code": k, "users_username": f"Player {n}"}
           for n, c, k in ((1, "Orange Star", "os"), (2, "Blue Moon", "bm"))]
print(json.dumps({"day": 1, "players": [{"id": 100 + n, "funds": 0, "order": n} for n in (1, 2)],
                  "gameState": {"terrain": terrain, "buildings": buildings, "units": [], "players": players, "gameWeather": {"code": "C"}, "currentTurnPId": 101}}))
