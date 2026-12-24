import json, os, sys, unittest
sys.path.insert(0, os.path.join(os.path.dirname(__file__), ".."))
import season as sn  # noqa: E402

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
R = "ab" * 32
BARRED = "fl" + "ak"   # a name never published here


def mini():
    return {"season": "t", "title": "Test", "entrants": [{"name": n, "kind": "open"} for n in ("a", "b", "c")],
            "maps": [{"name": "M1"}, {"name": "M2"}],
            "cos": {"span": 2, "tiers": {"0": ["Andy"], "1": ["Sami", "Max"], "2": ["Grit"]}}}


def played(i, s1, s2, winner, status="played", ranked=True, **kw):
    return {"i": i, "status": status, "ranked": ranked, "winner": winner,
            "seats": {"1": {"bot": s1}, "2": {"bot": s2}}, **kw}


class Schedule(unittest.TestCase):
    def test_double_round_robin_per_map(self):
        s = sn.make_schedule(mini())
        self.assertEqual(len(s["games"]), 2 * 3 * 2)
        self.assertEqual([g["i"] for g in s["games"]], list(range(12)))
        legs = [g for g in s["games"] if g["map"] == "M1" and g["pair"] == "a~b"]
        self.assertEqual([(g["seats"]["1"]["bot"], g["seats"]["2"]["bot"]) for g in legs], [("a", "b"), ("b", "a")])

    def test_draw_seeds_and_cos(self):
        season = mini()
        s = sn.apply_draw(season, sn.make_schedule(season), 123, R)
        self.assertEqual(s["draw"]["round"], 123)
        self.assertEqual(len({g["seed"] for g in s["games"]}), 12)
        g0 = s["games"][0]
        self.assertEqual(g0["seed"], int.from_bytes(__import__("hashlib").sha256(f"libaw-arena/{R}/0".encode()).digest()[:8], "big"))
        # Both legs of a pairing on a map: the same COs on the same seats.
        a, b = s["games"][0], s["games"][1]
        self.assertEqual(a["pair"], b["pair"])
        self.assertEqual([a["seats"][k]["co"] for k in "12"], [b["seats"][k]["co"] for k in "12"])
        # Reproducible.
        s2 = sn.apply_draw(season, sn.make_schedule(season), 123, R)
        self.assertEqual(s, s2)
        with self.assertRaises(ValueError):
            sn.apply_draw(season, sn.make_schedule(season), 1, "xyz")

    def test_real_season_files(self):
        d = os.path.join(ROOT, "seasons", "0")
        season = sn.load(d, "season.json")
        with open(os.path.join(ROOT, "bots.json")) as f:
            reg = json.load(f)
        known = {b["name"] for b in reg["open"]} | {h["name"] for h in reg["hosted"]}
        for e in season["entrants"]:
            self.assertIn(e["name"], known)
            self.assertNotIn(BARRED, json.dumps(e).lower())
        self.assertNotIn(BARRED, json.dumps(season["cos"]).lower())
        if os.path.exists(os.path.join(d, "schedule.json")):
            sched = sn.load(d, "schedule.json")
            fresh = sn.make_schedule(season)
            self.assertEqual([(g["i"], g["map"], g["pair"], g["leg"]) for g in sched["games"]],
                             [(g["i"], g["map"], g["pair"], g["leg"]) for g in fresh["games"]])
            if sched.get("draw"):
                redo = sn.apply_draw(season, fresh, sched["draw"]["round"], sched["draw"]["randomness"])
                self.assertEqual(redo["games"], sched["games"])
        if os.path.exists(os.path.join(d, "results.json")):
            self.assertEqual(sn.check(season, sn.load(d, "schedule.json"), sn.load(d, "results.json")), [])


class Ratings(unittest.TestCase):
    def test_symmetric_field_is_level(self):
        rt = sn.bradley_terry(["a", "b"], [("a", "b", 1), ("b", "a", 1)])
        self.assertAlmostEqual(rt["a"][0], 1500, places=6)
        self.assertAlmostEqual(rt["b"][0], 1500, places=6)

    def test_order_and_finite_for_perfect_records(self):
        g = [("a", "b", 1)] * 5 + [("b", "c", 1)] * 5 + [("a", "c", 1)] * 5
        rt = sn.bradley_terry(["a", "b", "c"], g)
        self.assertGreater(rt["a"][0], rt["b"][0])
        self.assertGreater(rt["b"][0], rt["c"][0])
        for r, se in rt.values():
            self.assertTrue(0 < se < 1000 and 0 < r < 3000)

    def test_more_games_less_uncertainty(self):
        few = sn.bradley_terry(["a", "b"], [("a", "b", 1), ("a", "b", 0)])
        many = sn.bradley_terry(["a", "b"], [("a", "b", 1), ("a", "b", 0)] * 20)
        self.assertLess(many["a"][1], few["a"][1])

    def test_standings_count_only_ranked_non_void(self):
        season = mini()
        res = {"games": [
            played(0, "a", "b", "1"),
            played(1, "b", "a", None),
            played(2, "a", "c", "1", status="void", ranked=False, reason="seat VM lost"),
            played(3, "c", "a", "2", ranked=False),
            played(4, "b", "c", "2", status="forfeit", forfeited=1),
        ]}
        st = sn.standings(season, res, 12)
        rows = {r["name"]: r for r in st["rows"]}
        self.assertEqual(st["counted"], 3)
        self.assertEqual(st["void"], 1)
        self.assertEqual((rows["a"]["wins"], rows["a"]["draws"], rows["a"]["losses"]), (1, 1, 0))
        self.assertEqual(rows["a"]["points"], 3)
        self.assertEqual((rows["b"]["games"], rows["b"]["losses"], rows["b"]["forfeits"]), (3, 2, 1))
        self.assertEqual(rows["c"]["wins"], 1)
        self.assertEqual([r["rank"] for r in st["rows"]], [1, 2, 3])


class Check(unittest.TestCase):
    def test_problems(self):
        season = mini()
        sched = sn.apply_draw(season, sn.make_schedule(season), 1, R)
        g = sched["games"][0]
        ok = played(0, "a", "b", "1", seed=g["seed"])
        for k in "12":
            ok["seats"][k]["co"] = g["seats"][k]["co"]
        self.assertEqual(sn.check(season, sched, {"games": [ok]}), [])
        bad = json.loads(json.dumps(ok))
        bad["seed"] = 5
        bad["seats"]["1"]["bot"] = "c"
        self.assertEqual(len(sn.check(season, sched, {"games": [bad]})), 2)
        void = dict(ok, status="void")
        self.assertIn("void without a reason", sn.check(season, sched, {"games": [void]})[0])
        two = [dict(ok), dict(ok)]
        self.assertTrue(any("aren't void" in p for p in sn.check(season, sched, {"games": two})))
        self.assertTrue(sn.check(season, sched, {"games": [dict(ok, i=99)]}))


class Modules(unittest.TestCase):
    def test_every_open_seat_of_the_pilot_has_its_pinned_module(self):
        # In-repo example bots are kept in seasons/0/modules; submitted ones are pinned in bots.json.
        d = os.path.join(ROOT, "seasons", "0")
        reg = {b.get("sha256") for b in json.load(open(os.path.join(ROOT, "bots.json")))["open"]}
        for g in json.load(open(os.path.join(d, "results.json")))["games"]:
            for st in g["seats"].values():
                if st["kind"] == "open":
                    p = os.path.join(d, "modules", st["sha256"] + ".wasm")
                    self.assertTrue(os.path.exists(p) or st["sha256"] in reg, st)
        for f in os.listdir(os.path.join(d, "modules")):
            self.assertEqual(sn.module_for(d, f[:-5]), os.path.join(d, "modules", f))


if __name__ == "__main__":
    unittest.main()
