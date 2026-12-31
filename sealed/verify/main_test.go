package main

import (
	"bytes"
	"crypto"
	"crypto/ed25519"
	"crypto/rand"
	"crypto/rsa"
	"crypto/sha256"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"math/big"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/collinjackson/libaw-arena/sealed/transcript"
)

const (
	listed   = "sha256:1111111111111111111111111111111111111111111111111111111111111111"
	unlisted = "sha256:2222222222222222222222222222222222222222222222222222222222222222"
	commit   = "0123456789abcdef0123456789abcdef01234567"
)

var loadersText = "# comment\n\n" + listed + "  " + commit + "  2026-12-08  First loader, for tests\n"

// fixture writes a self-consistent transcript whose seat token names digest, signed by a test
// RSA key published in a saved JWKS, plus a LOADERS file listing only `listed`. It returns the dir.
func fixture(t *testing.T, digest string) string {
	t.Helper()
	return fixtureOf(t, digest, nil)
}

func fixtureOf(t *testing.T, digest string, edit func(*transcript.Transcript)) string {
	t.Helper()
	dir := t.TempDir()
	rk, err := rsa.GenerateKey(rand.Reader, 2048)
	if err != nil {
		t.Fatal(err)
	}
	b64 := base64.RawURLEncoding.EncodeToString
	jwks, _ := json.Marshal(map[string]any{"keys": []map[string]string{{"kid": "k1", "kty": "RSA",
		"n": b64(rk.N.Bytes()), "e": b64(big.NewInt(int64(rk.E)).Bytes())}}})
	write(t, dir, "jwks.json", jwks)
	write(t, dir, "LOADERS", []byte(loadersText))

	pub, priv, _ := ed25519.GenerateKey(rand.Reader)
	commitment := sha256.Sum256([]byte("bundle"))
	game, seat := "g1", "1"
	nonce := transcript.SeatNonce(pub, commitment[:], game, seat)
	claims := map[string]any{
		"iss": issuer, "aud": transcript.SeatAudience, "iat": 1, "exp": 2,
		"swname": "CONFIDENTIAL_SPACE", "swversion": []string{"261100"}, "hwmodel": "GCP_AMD_SEV",
		"dbgstat": "disabled-since-boot", "secboot": true, "eat_nonce": []string{nonce},
		"submods": map[string]any{
			"confidential_space": map[string]any{"support_attributes": []string{"LATEST", "STABLE", "USABLE"}},
			"container": map[string]any{"image_digest": digest, "restart_policy": "Never",
				"env": map[string]string{"GAME_ID": game, "SEAT": seat}},
			"gce": map[string]any{"project_id": "p", "instance_name": "i"},
		},
	}
	hdr, _ := json.Marshal(map[string]string{"alg": "RS256", "kid": "k1", "typ": "JWT"})
	body, _ := json.Marshal(claims)
	signing := b64(hdr) + "." + b64(body)
	h := sha256.Sum256([]byte(signing))
	sig, err := rsa.SignPKCS1v15(rand.Reader, rk, crypto.SHA256, h[:])
	if err != nil {
		t.Fatal(err)
	}

	tx := transcript.Transcript{Version: transcript.Version, Game: game, Seat: seat,
		PublicKey: hex.EncodeToString(pub), Commitment: hex.EncodeToString(commitment[:]), Nonce: nonce,
		SeatToken: signing + "." + b64(sig), Sandbox: "test", CPU: "test", Cores: 1, End: "finish"}
	if edit != nil {
		edit(&tx)
	}
	prev := make([]byte, 32)
	for i, a := range []string{`{"type":"end_turn"}`, `{"type":"end_turn"}`} {
		obs := sha256.Sum256([]byte{byte(i)})
		ms, api := int64(1500*(i+1)), int64(20)
		e := transcript.Entry{I: i, Obs: hex.EncodeToString(obs[:]), Action: a, MS: &ms, APIMS: &api}
		if tx.Version == transcript.V1 {
			e.MS, e.APIMS = nil, nil
		}
		head, err := transcript.Next(tx.Version, prev, i, obs, e)
		if err != nil {
			t.Fatal(err)
		}
		e.Chain, e.Sig = hex.EncodeToString(head[:]), hex.EncodeToString(ed25519.Sign(priv, head[:]))
		tx.Entries = append(tx.Entries, e)
		prev = head[:]
	}
	tx.Chain = hex.EncodeToString(prev)
	if tx.Version == transcript.Version && tx.Summary == "" {
		b, _ := json.Marshal(transcript.Summary{End: tx.End, Sandbox: tx.Sandbox, CPU: tx.CPU, Cores: tx.Cores})
		tx.Summary = string(b)
	}
	final, _, _, err := transcript.Final(&tx, prev)
	if err != nil {
		final = nil
	}
	tx.FinalSig = hex.EncodeToString(ed25519.Sign(priv, final))
	j, _ := json.Marshal(tx)
	write(t, dir, "transcript.json", j)
	return dir
}

func write(t *testing.T, dir, name string, b []byte) {
	t.Helper()
	if err := os.WriteFile(filepath.Join(dir, name), b, 0o644); err != nil {
		t.Fatal(err)
	}
}

func verify(t *testing.T, wd string, args ...string) (int, string) {
	t.Helper()
	var buf bytes.Buffer
	st := run(append(args, "transcript.json"), wd, &buf)
	return st, buf.String()
}

func TestSummary(t *testing.T) {
	obs := strings.Repeat("ab", 32)
	for name, c := range map[string]struct {
		end, summary, says string
		st                 int
	}{
		"no answer":           {"bot", `{"end":"bot","unanswered":{"obs_sha256":"` + obs + `","why":"silent","ms":150000,"api_ms":2},"ciphertext_sha256":"","sandbox":"test","cpu":"test","cores":1}`, "no answer (silent) to one more position, sha256 " + obs, 0},
		"terms and a new one": {"finish", `{"end":"finish","terms":{"clock":5},"later":1,"ciphertext_sha256":"","sandbox":"test","cpu":"test","cores":1}`, "the summary also has later", 0},
		"no position":         {"bot", `{"end":"bot","ciphertext_sha256":"","sandbox":"test","cpu":"test","cores":1}`, "goes with the ends", 1},
		"another end":         {"finish", `{"end":"idle","ciphertext_sha256":"","sandbox":"test","cpu":"test","cores":1}`, "differ", 1},
		"none":                {"finish", `{}`, "differ", 1},
	} {
		dir := fixtureOf(t, listed, func(tx *transcript.Transcript) { tx.End, tx.Summary = c.end, c.summary })
		st, out := verify(t, dir, "-jwks", "jwks.json", "-loaders", "LOADERS")
		if st != c.st || !strings.Contains(out, c.says) {
			t.Errorf("%s: status %d:\n%s", name, st, out)
		}
	}
	// The positions themselves, the unanswered one last.
	last := sha256.Sum256([]byte("x"))
	for file, want := range map[string]int{"\x00\n\x01\nx\n": 0, "\x00\n\x01\ny\n": 1, "\x00\n\x01\n": 1} {
		dir := fixtureOf(t, listed, func(tx *transcript.Transcript) {
			tx.End = "bot"
			tx.Summary = `{"end":"bot","unanswered":{"obs_sha256":"` + hex.EncodeToString(last[:]) + `","why":"silent","ms":1,"api_ms":0},"ciphertext_sha256":"","sandbox":"test","cpu":"test","cores":1}`
		})
		write(t, dir, "obs.jsonl", []byte(file))
		if st, out := verify(t, dir, "-jwks", "jwks.json", "-loaders", "LOADERS", "-obs", "obs.jsonl"); st != want {
			t.Errorf("%q: status %d:\n%s", file, st, out)
		}
	}
	// A summary changed after it was signed.
	dir := fixture(t, listed)
	b, _ := os.ReadFile(filepath.Join(dir, "transcript.json"))
	write(t, dir, "transcript.json", bytes.Replace(b, []byte(`\"cores\":1`), []byte(`\"cores\":1,\"terms\":{}`), 1))
	if st, out := verify(t, dir, "-jwks", "jwks.json", "-loaders", "LOADERS"); st != 1 || !strings.Contains(out, "FAIL  final signature") {
		t.Errorf("status %d:\n%s", st, out)
	}
}

func TestListedLoaderPasses(t *testing.T) {
	dir := fixture(t, listed)
	st, out := verify(t, dir, "-jwks", "jwks.json", "-loaders", "LOADERS", "-digest", listed)
	if st != 0 || !strings.Contains(out, "loader is approved in LOADERS: built from commit "+commit) {
		t.Fatalf("status %d:\n%s", st, out)
	}
}

func TestUnlistedLoaderFails(t *testing.T) {
	dir := fixture(t, unlisted)
	// Even when it is the digest the caller rebuilt: rebuilding isn't approving.
	for _, extra := range [][]string{nil, {"-digest", unlisted}} {
		st, out := verify(t, dir, append([]string{"-jwks", "jwks.json", "-loaders", "LOADERS"}, extra...)...)
		if st != 1 || !strings.Contains(out, "FAIL  loader "+unlisted+" is not in LOADERS") || !strings.Contains(out, "RESULT: FAIL") {
			t.Fatalf("%v: status %d:\n%s", extra, st, out)
		}
	}
}

func TestAllowLoaderAcceptsAnUnlistedDigest(t *testing.T) {
	dir := fixture(t, unlisted)
	st, out := verify(t, dir, "-jwks", "jwks.json", "-loaders", "LOADERS", "-allow-loader", unlisted)
	if st != 0 || !strings.Contains(out, "accepted by -allow-loader") {
		t.Fatalf("status %d:\n%s", st, out)
	}
	// Allowing another digest doesn't help.
	st, _ = verify(t, dir, "-jwks", "jwks.json", "-loaders", "LOADERS", "-allow-loader", listed)
	if st != 1 {
		t.Fatalf("allowing a different digest passed")
	}
	if st, _ := verify(t, dir, "-jwks", "jwks.json", "-allow-loader", "sha256:abc"); st != 2 {
		t.Fatalf("a malformed -allow-loader was taken")
	}
}

func TestLoadersFoundInTheCheckout(t *testing.T) {
	dir := fixture(t, listed)
	// A checkout: ROOT/sealed/LOADERS, run from ROOT/sealed/verify or from ROOT.
	root := t.TempDir()
	sub := filepath.Join(root, "sealed", "verify")
	if err := os.MkdirAll(sub, 0o755); err != nil {
		t.Fatal(err)
	}
	write(t, filepath.Join(root, "sealed"), "LOADERS", []byte(loadersText))
	for _, wd := range []string{sub, root, filepath.Join(root, "sealed")} {
		for _, f := range []string{"jwks.json", "transcript.json"} {
			b, _ := os.ReadFile(filepath.Join(dir, f))
			write(t, wd, f, b)
		}
		st, out := verify(t, wd, "-jwks", "jwks.json")
		if st != 0 || !strings.Contains(out, filepath.Join(root, "sealed", "LOADERS")) {
			t.Fatalf("from %s: status %d:\n%s", wd, st, out)
		}
	}
}

func TestNoLoadersListFails(t *testing.T) {
	dir := fixture(t, listed)
	os.Remove(filepath.Join(dir, "LOADERS"))
	if st, out := verify(t, dir, "-jwks", "jwks.json"); st != 1 || !strings.Contains(out, "no LOADERS list") {
		t.Fatalf("status %d:\n%s", st, out)
	}
	if st, _ := verify(t, dir, "-jwks", "jwks.json", "-loaders", "missing"); st != 1 {
		t.Fatalf("a missing -loaders file passed")
	}
}

func TestAnEditedActionStillFails(t *testing.T) {
	dir := fixture(t, listed)
	b, _ := os.ReadFile(filepath.Join(dir, "transcript.json"))
	write(t, dir, "transcript.json", bytes.Replace(b, []byte(`end_turn`), []byte(`end_tur_`), 1))
	if st, _ := verify(t, dir, "-jwks", "jwks.json", "-loaders", "LOADERS"); st != 1 {
		t.Fatal("an edited transcript passed")
	}
}

func TestParseLoaders(t *testing.T) {
	good := listed + " " + commit + " 2026-12-08 a b  c\n# x\n\n" + unlisted + "\t" + commit + "\t2026-12-09\tnext\n"
	m, err := ParseLoaders(strings.NewReader(good))
	if err != nil || len(m) != 2 || m[listed].Changelog != "a b c" || m[unlisted].Date != "2026-12-09" {
		t.Fatalf("%v %v", m, err)
	}
	for _, bad := range []string{
		listed + " " + commit + " 2026-12-08",                                               // no changelog
		"sha256:ABC " + commit + " 2026-12-08 x",                                            // bad digest
		strings.ToUpper(listed) + " " + commit + " 2026-12-08 x",                            // not lowercase
		listed + " a03828d 2026-12-08 x",                                                    // short commit
		listed + " " + commit + " 2026-13-01 x",                                             // bad date
		listed + " " + commit + " 2026-12-08 x\n" + listed + " " + commit + " 2026-12-09 y", // twice
	} {
		if _, err := ParseLoaders(strings.NewReader(bad)); err == nil {
			t.Errorf("accepted %q", bad)
		}
	}
}

func TestThePublishedList(t *testing.T) {
	f, err := os.Open("../LOADERS")
	if err != nil {
		t.Fatal(err)
	}
	defer f.Close()
	m, err := ParseLoaders(f)
	if err != nil || len(m) == 0 {
		t.Fatalf("sealed/LOADERS: %v (%d entries)", err, len(m))
	}
}

func TestTimes(t *testing.T) {
	args := []string{"-jwks", "jwks.json", "-loaders", "LOADERS"}
	dir := fixture(t, listed)
	if st, out := verify(t, dir, args...); st != 0 || !strings.Contains(out, "the bot 4.500 s in all, 3.000 s at most for one decision; the bot API 0.040 s") {
		t.Fatalf("status %d:\n%s", st, out)
	}
	good, _ := os.ReadFile(filepath.Join(dir, "transcript.json"))
	for what, change := range map[string][2]string{"another time": {`"ms":1500`, `"ms":1`}, "another API time": {`"api_ms":20`, `"api_ms":2000`}, "no time": {`"ms":1500,`, ``},
		"a negative time": {`"ms":1500`, `"ms":-1`}, "the old version": {"transcript-v2", "transcript-v1"}, "an unknown version": {"transcript-v2", "transcript-v3"}} {
		bad := strings.Replace(string(good), change[0], change[1], 1)
		write(t, dir, "transcript.json", []byte(bad))
		if st, out := verify(t, dir, args...); bad == string(good) || st == 0 {
			t.Errorf("%s passed:\n%s", what, out)
		}
	}
	// A transcript from a loader before the times.
	dir = fixtureOf(t, listed, func(tx *transcript.Transcript) { tx.Version = transcript.V1 })
	if st, out := verify(t, dir, args...); st != 0 || !strings.Contains(out, "no times") {
		t.Fatalf("version 1: status %d:\n%s", st, out)
	}
	good, _ = os.ReadFile(filepath.Join(dir, "transcript.json"))
	write(t, dir, "transcript.json", []byte(strings.Replace(string(good), `"chain":`, `"ms":5,"chain":`, 1)))
	if st, _ := verify(t, dir, args...); st == 0 {
		t.Error("a time that nothing signs passed")
	}
}
