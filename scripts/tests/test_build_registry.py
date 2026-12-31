import hashlib, os, sys, tempfile, unittest
sys.path.insert(0, os.path.join(os.path.dirname(__file__), ".."))
import build_registry as br  # noqa: E402
from build_registry import problems, wasm_repo  # noqa: E402

C1 = "a" * 40
REL = "https://github.com/Alice/mine/releases/download/v1.0/mine.wasm"
RAW = f"https://raw.githubusercontent.com/Alice/mine/{C1}/out/mine.wasm"
MINE = {"name": "mine", "repo": "https://github.com/Alice/mine", "commit": C1, "wasm": REL, "sha256": "c" * 64}
EX = {"name": "greedy", "repo": "", "commit": "", "path": "bots/greedy"}


def errs(*bots):
    return problems({"open": list(bots)})


HOSTED = {"name": "house", "title": "House", "owner": "Alice", "endpoint": "https://bot.example.com/v1",
          "protocol": {"name": "act", "version": 1}, "source": "closed", "style": "Tree search."}


VERIFIED = {"sealed": True, "commitment": "sha256:" + "1" * 64, "ciphertext": "sha256:" + "2" * 64,
          "loader": "sha256:" + "3" * 64, "since": "2026-12-08"}


LOADERS = {VERIFIED["loader"]: ("b" * 40, "2026-12-08", "test loader")}


def hosted(loaders=LOADERS, **kw):
    return problems({"open": [], "hosted": [dict(HOSTED, **kw)]}, loaders)


class Hosted(unittest.TestCase):
    def test_a_hosted_bot_is_reached_at_its_endpoint(self):
        self.assertEqual(problems({"open": [EX], "hosted": [HOSTED]}), [])
        self.assertEqual(hosted(source="https://github.com/Alice/house", awbw_username="House Bot"), [])
        self.assertEqual(hosted(endpoint="https://bots.example.co.uk:8443"), [])

    def test_every_hosted_bot_has_an_endpoint(self):
        b = {k: v for k, v in HOSTED.items() if k != "endpoint"}
        self.assertTrue(problems({"open": [], "hosted": [b]}))
        self.assertTrue(hosted(operator=True))   # no private, endpoint-less kind

    def test_a_sealed_bot_without_a_server_leaves_out_endpoint_and_protocol(self):
        b = {k: v for k, v in HOSTED.items() if k not in ("endpoint", "protocol")}
        self.assertEqual(problems({"open": [], "hosted": [dict(b, verified=VERIFIED)]}, LOADERS), [])
        self.assertTrue(problems({"open": [], "hosted": [b]}, LOADERS))   # not without verified
        self.assertTrue(problems({"open": [], "hosted": [dict(b, verified=VERIFIED, endpoint=HOSTED["endpoint"])]}, LOADERS))
        self.assertTrue(problems({"open": [], "hosted": [dict(b, verified=VERIFIED, protocol=HOSTED["protocol"])]}, LOADERS))

    def test_a_public_source_may_name_its_commit_and_a_verified_one_must(self):
        src, c = "https://github.com/Alice/house", "a" * 40
        self.assertEqual(hosted(source=src, commit=c), [])
        self.assertEqual(hosted(source=src), [])   # unverified: optional
        self.assertEqual(hosted(source=src, commit=c, verified=VERIFIED), [])
        self.assertTrue(any("commit" in e for e in hosted(source=src, verified=VERIFIED)))
        self.assertEqual(hosted(verified=VERIFIED), [])   # a closed source has no commit to give
        self.assertTrue(hosted(commit=c))   # ... and may not claim one
        for bad in ("a" * 39, "A" * 40, "2ca9cae0", "main", 7, None):
            self.assertTrue(hosted(source=src, commit=bad), bad)

    def test_search_ai_is_an_ordinary_hosted_bot(self):
        self.assertEqual(hosted(name="search-ai", endpoint="https://battle-lab-pi.vercel.app/bots/search-ai"), [])

    def test_every_field_but_the_awbw_username_is_needed(self):
        for k in sorted(set(HOSTED)):
            b = {x: v for x, v in HOSTED.items() if x != k}
            self.assertTrue(problems({"open": [], "hosted": [b]}), k)

    def test_a_hosted_bot_never_claims_a_module(self):
        for extra in ({"repo": "https://github.com/Alice/mine"}, {"wasm": REL}, {"sha256": "c" * 64}, {"token": "x"}):
            self.assertTrue(hosted(**extra))

    def test_the_endpoint_uses_the_protocols_scheme_on_a_public_name(self):
        for bad in ("http://bot.example.com", "wss://bot.example.com", "bot.example.com", "https://",
                    "https://127.0.0.1:8080", "https://localhost:8080", "https://[::1]/", "https://bot",
                    "https://bot.example.com:99999", "https://bot.example.com/ act", 7):
            self.assertTrue(hosted(endpoint=bad), bad)

    def test_no_secrets_in_the_endpoint(self):
        for bad in ("https://me:pw@bot.example.com", "https://tok@bot.example.com",
                    "https://bot.example.com/act?token=abc", "https://bot.example.com/#abc", "https://bot.example.com/?"):
            self.assertTrue(any("credentials" in e or "secrets" in e for e in hosted(endpoint=bad)), bad)

    def test_a_known_protocol_and_version(self):
        for bad in ({"name": "act", "version": 2}, {"name": "act", "version": "1"}, {"name": "act", "version": True},
                    {"name": "bot-protocol", "version": 0}, {"name": "act"}, "act/1"):
            self.assertTrue(hosted(protocol=bad), bad)

    def test_the_owner_is_a_github_username(self):
        for good in ("alice", "Alice-B", "a1", "x" * 39):
            self.assertEqual(hosted(owner=good), [], good)
        for bad in ("-alice", "alice-", "al--ice", "al_ice", "x" * 40, "", "https://github.com/alice"):
            self.assertTrue(hosted(owner=bad), bad)

    def test_source_is_closed_or_a_public_repo(self):
        for bad in ("open", "", "https://gitlab.com/alice/house", "http://github.com/Alice/house"):
            self.assertTrue(hosted(source=bad), bad)

    def test_an_awbw_username(self):
        for good in ("MyBot", "my_bot", "My.Bot", "my-bot", "My Hosted Bot", "bot3.14", "\u5c71\u7530Bot", "x" * 30):
            self.assertEqual(hosted(awbw_username=good), [], good)
        for bad in ("", " lead", "trail ", "two  spaces", "tab\tname", "x" * 31, "<b>", 'say "hi"', None, 12):
            self.assertTrue(hosted(awbw_username=bad), bad)

    def test_names_are_unique_across_both_lists(self):
        self.assertTrue(any("twice" in e for e in problems({"open": [MINE], "hosted": [dict(HOSTED, name="mine")]})))

    def test_a_verified_hosted_bot(self):
        self.assertEqual(hosted(verified=VERIFIED), [])
        self.assertEqual(hosted(verified=dict(VERIFIED, transcripts="https://example.org/house/transcripts/")), [])

    def test_verified_needs_sealed_commitment_ciphertext_loader_and_date(self):
        for k in VERIFIED:
            b = dict(VERIFIED)
            del b[k]
            self.assertTrue(hosted(verified=b), k)
        self.assertTrue(hosted(verified="sha256:" + "a" * 64))

    def test_verified_holds_no_private_names(self):
        # The owner's project, key, pool and bucket reach the operator privately, never the registry.
        for extra in ({"bundle": "gs://b/x"}, {"kms_key": "projects/p/locations/l/keyRings/r/cryptoKeys/k"},
                      {"wip": "//iam.googleapis.com/projects/1/locations/global/workloadIdentityPools/p/providers/q"}):
            self.assertTrue(hosted(verified=dict(VERIFIED, **extra)), extra)

    def test_verified_digests_are_sha256(self):
        for k in ("commitment", "ciphertext", "loader"):
            for bad in ("a" * 64, "sha256:" + "A" * 64, "sha256:" + "a" * 63, "sha512:" + "a" * 64, 7):
                self.assertTrue(hosted(verified=dict(VERIFIED, **{k: bad})), (k, bad))

    def test_verified_since_is_a_date(self):
        for bad in ("2026-13-01", "2026-12-8", "yesterday", "20261208", 20261208):
            self.assertTrue(hosted(verified=dict(VERIFIED, since=bad)), bad)

    def test_only_sealed_bots_so_far(self):
        for bad in (False, "true", 1, None):
            self.assertTrue(hosted(verified=dict(VERIFIED, sealed=bad)), bad)

    def test_verified_transcripts_is_a_public_https_url(self):
        for bad in ("http://example.org/t", "https://10.0.0.1/t", "https://example.org/t?token=x", "gs://bucket/t"):
            self.assertTrue(any("transcripts" in e for e in hosted(verified=dict(VERIFIED, transcripts=bad))), bad)

    def test_the_loader_must_be_listed_in_loaders(self):
        other = "sha256:" + "4" * 64
        self.assertTrue(any("not an approved loader" in e for e in hosted(verified=dict(VERIFIED, loader=other))))
        self.assertEqual(hosted(loaders={other: ("b" * 40, "2026-12-09", "x")}, verified=dict(VERIFIED, loader=other)), [])
        self.assertTrue(any("not an approved loader" in e for e in hosted(loaders={}, verified=VERIFIED)))

    def test_the_real_registry_is_valid(self):
        import json
        reg = json.load(open(os.path.join(os.path.dirname(__file__), "..", "..", "bots.json")))
        self.assertEqual(problems(reg), [])


class Entries(unittest.TestCase):
    def test_a_release_asset_or_a_file_at_a_commit(self):
        self.assertEqual(errs(EX, MINE), [])
        self.assertEqual(errs(dict(MINE, wasm=RAW)), [])

    def test_the_module_must_be_in_the_bots_own_repo(self):
        self.assertTrue(any("own repo" in e for e in errs(dict(MINE, wasm=REL.replace("Alice/mine", "mallory/x")))))
        self.assertEqual(errs(dict(MINE, wasm=REL.replace("Alice", "alice"))), [])  # GitHub names ignore case

    def test_or_in_a_release_of_the_arenas_repo(self):
        arena = "https://github.com/collinjackson/libaw-arena/releases/download/mine-1/mine.wasm"
        self.assertEqual(errs(dict(MINE, wasm=arena)), [])
        # Not a file at a commit: GitHub serves a fork's commits under the parent repo's name too.
        self.assertTrue(errs(dict(MINE, wasm=f"https://raw.githubusercontent.com/collinjackson/libaw-arena/{C1}/mine.wasm")))

    def test_other_urls_are_refused(self):
        for url in ["http://github.com/Alice/mine/releases/download/v1/mine.wasm",
                    "https://example.com/mine.wasm",
                    "https://github.com/Alice/mine/blob/main/mine.wasm",
                    "https://raw.githubusercontent.com/Alice/mine/main/mine.wasm",  # a branch moves; a commit doesn't
                    f"https://raw.githubusercontent.com/Alice/mine/{C1}/../x.wasm",
                    REL + "?x=1"]:
            self.assertIsNone(wasm_repo(url), url)
            self.assertTrue(errs(dict(MINE, wasm=url)), url)

    def test_needs_the_hash_and_the_source_commit(self):
        self.assertTrue(errs(dict(MINE, sha256="C" * 64)))
        self.assertTrue(errs(dict(MINE, sha256="")))
        self.assertTrue(errs(dict(MINE, commit="main")))

    def test_submitted_bots_are_never_built_here(self):
        self.assertTrue(any("path" in e for e in errs(dict(MINE, path="."))))
        self.assertTrue(any("wasm" in e for e in errs(dict(EX, wasm=REL))))


class Fetch(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.mkdtemp()
        self.src = os.path.join(self.dir, "bot.wasm")
        with open(self.src, "wb") as f:
            f.write(b"\0asm\1\0\0\0")
        self.sha = hashlib.sha256(b"\0asm\1\0\0\0").hexdigest()
        self.url = "file://" + self.src

    def test_keeps_a_matching_module(self):
        dest = os.path.join(self.dir, "out.wasm")
        br.fetch(self.url, self.sha, dest)
        with open(dest, "rb") as f:
            self.assertEqual(f.read(), b"\0asm\1\0\0\0")

    def test_refuses_a_different_hash(self):
        dest = os.path.join(self.dir, "out.wasm")
        with self.assertRaises(SystemExit) as e:
            br.fetch(self.url, "0" * 64, dest)
        self.assertIn("sha256", str(e.exception))
        self.assertFalse(os.path.exists(dest))

    def test_refuses_an_oversized_module(self):
        old, br.MAX_WASM = br.MAX_WASM, 4
        try:
            with self.assertRaises(SystemExit):
                br.fetch(self.url, self.sha, os.path.join(self.dir, "out.wasm"))
        finally:
            br.MAX_WASM = old


class Gather(unittest.TestCase):
    def test_downloads_once_then_reuses_by_hash(self):
        root = tempfile.mkdtemp()
        os.makedirs(os.path.join(root, "bots", "out"))
        body = b"\0asm\1\0\0\0"
        sha = hashlib.sha256(body).hexdigest()
        calls = []

        def fake_fetch(url, want, dest):
            calls.append(url)
            with open(dest, "wb") as f:
                f.write(body)
        old = br.ROOT, br.fetch
        br.ROOT, br.fetch = root, fake_fetch
        try:
            for _ in range(2):
                out, repo, commit, hit = br.build(dict(MINE, sha256=sha), root)
            with open(out, "rb") as f:
                self.assertEqual(f.read(), body)
            self.assertEqual((repo, commit, hit, calls), (MINE["repo"], C1, True, [REL]))
        finally:
            br.ROOT, br.fetch = old


if __name__ == "__main__":
    unittest.main()


class Loaders(unittest.TestCase):
    def read(self, text):
        with tempfile.NamedTemporaryFile("w", suffix="LOADERS", delete=False) as f:
            f.write(text)
        try:
            return br.read_loaders(f.name)
        finally:
            os.unlink(f.name)

    D1, D2, C = "sha256:" + "1" * 64, "sha256:" + "2" * 64, "0123456789abcdef" * 2 + "01234567"

    def test_the_format(self):
        m = self.read(f"# comment\n\n{self.D1}  {self.C}  2026-12-08  First  one\n{self.D2}\t{self.C}\t2026-12-09\tnext\n")
        self.assertEqual(m, {self.D1: (self.C, "2026-12-08", "First one"), self.D2: (self.C, "2026-12-09", "next")})

    def test_malformed_lines_are_errors(self):
        for bad in (f"{self.D1} {self.C} 2026-12-08", f"sha256:abc {self.C} 2026-12-08 x",
                    f"{self.D1.upper()} {self.C} 2026-12-08 x", f"{self.D1} a03828d 2026-12-08 x",
                    f"{self.D1} {self.C} 2026-13-01 x", f"{self.D1} {self.C} 2026-12-08 x\n{self.D1} {self.C} 2026-12-09 y"):
            with self.assertRaises(ValueError, msg=bad):
                self.read(bad)

    def test_the_published_list_parses_and_covers_the_registry(self):
        import json
        m = br.read_loaders()
        self.assertTrue(m)
        reg = json.load(open(os.path.join(os.path.dirname(__file__), "..", "..", "bots.json")))
        for b in reg.get("hosted", []):
            if "verified" in b:
                self.assertIn(b["verified"]["loader"], m, b["name"])
