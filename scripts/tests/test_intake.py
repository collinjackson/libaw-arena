import copy, json, sys, unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import intake

L1, L2 = "sha256:" + "a" * 64, "sha256:" + "b" * 64
NEW = {"title": "My Bot", "owner": "someone", "style": "Greedy."}


def sealed(n=1, c="1", loader=L1, project="author-proj", name="my-bot"):
    public = {"name": name, "version": n, "verified": {"sealed": True, "commitment": "sha256:" + c * 64, "ciphertext": "sha256:" + c * 63 + "0", "loader": loader, "since": "2026-12-31"}}
    launch = {"bundle": f"gs://{project}-{name}-v{n}/bundle", "kms_key": f"projects/{project}/locations/us-central1/keyRings/sealed/cryptoKeys/{name}-v{n}",
              "wip": f"//iam.googleapis.com/projects/123/locations/global/workloadIdentityPools/{name}-v{n}/providers/{name}-v{n}"}
    return public, {"name": name, "version": n, "launch": launch}


def text(p, q):
    return f"hi!\n1. Public:\n{json.dumps(p, indent=1)}\n\n2. Not public:\n{json.dumps(q)}\nthanks {{}}"[:-10]


class Intake(unittest.TestCase):
    def setUp(self):
        self.reg, self.config = json.loads((intake.ROOT / "bots.json").read_text()), {"zone": "z", "bots": {}}
        for b in self.reg["hosted"]:
            if "verified" in b:
                b["verified"]["loader"] = L1

    def take(self, p, q, new=None, live=True, **k):
        did = intake.take(self.reg, self.config, text(p, q), new, {L1, L2}, **k)
        if live:
            intake.go_live(self.config, p["name"])
        return did

    def refused(self, why, p, q, new=None):
        before = copy.deepcopy((self.reg, self.config))
        with self.assertRaisesRegex(intake.Refused, why):
            self.take(p, q, new)
        self.reg, self.config = before

    def test_a_bot_through_its_life(self):
        self.assertIn("a new bot", self.take(*sealed(), NEW))
        entry = self.reg["hosted"][-1]
        self.assertEqual((entry["title"], entry["verified"]["loader"], self.config["zone"]), ("My Bot", L1, "z"))
        self.assertNotIn("launch", json.dumps(self.reg))
        self.assertNotIn("author-proj", json.dumps(self.reg))
        self.assertEqual(self.config["bots"]["my-bot"]["version"], 1)
        self.refused("already", *sealed())
        self.assertIn("same bot and rating", self.take(*sealed(loader=L2)))
        self.assertIn("placement", self.take(*sealed(2, "2")))
        self.refused("version 2", *sealed(1, "3"))
        self.refused("another Google Cloud project", *sealed(3, "3", project="other-proj"))
        self.refused("stay", *sealed(3, "3"), NEW)

    def test_the_old_place_stays_until_the_new_one_is_tested(self):
        self.take(*sealed(), NEW)
        said = self.take(*sealed(2, "2"), live=False)
        self.assertIn("someone", said)
        self.assertIn("author-proj", said)
        self.assertEqual((self.config["bots"]["my-bot"]["version"], self.config["pending"]["my-bot"]["version"]), (1, 2))
        intake.go_live(self.config, "my-bot")
        self.assertEqual((self.config["bots"]["my-bot"]["version"], self.config["previous"]["my-bot"]["version"], self.config["pending"]), (2, 1, {}))
        with self.assertRaises(intake.Refused):
            intake.go_live(self.config, "my-bot")

    def test_a_pending_place_counts(self):
        self.take(*sealed(), NEW, live=False)
        self.refused("another Google Cloud project", *sealed(2, "2", project="other-proj"))
        self.take(*sealed(3, "3"), live=False)
        self.refused("version 3", *sealed(2, "2"))
        self.assertIn("new loader", self.take(*sealed(3, "3", loader=L2), live=False))
        intake.go_live(self.config, "my-bot")
        self.take(*sealed(5, "5"), live=False)
        self.refused("version 5", *sealed(4, "4"))
        # Taken out of the private list, it needs the owner's word again.
        self.config = {"bots": {}}
        self.refused("someone sent them", *sealed(6, "6", project="other-proj"))
        self.assertIn("version 6", self.take(*sealed(6, "6", project="other-proj"), from_owner=True))

    def test_a_listed_bot_sealed_for_the_first_time(self):
        self.reg["hosted"].append({"name": "my-bot", "title": "My Bot", "owner": "someone", "source": "closed", "style": "x"})
        self.refused("someone sent them", *sealed())
        self.assertIn("someone", self.take(*sealed(), from_owner=True))

    def test_odd_blocks(self):
        p, q = sealed()
        for n in ("..", "a/../b", "a/b"):
            self.refused("bundle", p, {**q, "launch": {**q["launch"], "bundle": "gs://author-proj-my-bot-v1/" + n}}, NEW)
        self.refused("wip", p, {**q, "launch": {**q["launch"], "wip": q["launch"]["wip"].replace("123", "١٢٣")}}, NEW)
        self.refused("named after", p, {**q, "launch": {**q["launch"], "bundle": "gs://other-proj-my-bot-v1/bundle"}}, NEW)
        self.refused("number", *sealed(10**30), NEW)
        self.refused("name must", {**p, "name": ["x"]}, {**q, "name": ["x"]}, NEW)
        with self.assertRaises(intake.Refused):
            intake.blocks('{"a":' * 3000)
        with self.assertRaises(intake.Refused):
            intake.blocks("{" * 30000)

    def test_refused(self):
        p, q = sealed()
        self.refused("--title", p, q)
        self.refused("approved", *sealed(loader="sha256:" + "c" * 64), NEW)
        self.refused("belong together", p, sealed(2)[1], NEW)
        self.refused("two blocks", p, {"name": "my-bot"}, NEW)
        self.refused("other fields", {**p, "x": 1}, q, NEW)
        for k, v in (("bundle", "gs://x/y z"), ("wip", q["launch"]["wip"] + ",A=b"), ("kms_key", 5)):
            self.refused(k, p, {**q, "launch": {**q["launch"], k: v}}, NEW)
        self.take(p, q, NEW)
        self.refused("commitment of my-bot", *sealed(name="other-bot"), NEW)
        thief = sealed(c="4", name="other-bot")
        self.refused("where my-bot is kept", thief[0], {**thief[1], "launch": q["launch"]}, NEW)
        self.refused("something else", {**p, "verified": {**p["verified"], "ciphertext": L2, "loader": L2}}, q)


if __name__ == "__main__":
    unittest.main()
