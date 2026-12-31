// Command verify checks a seat's signed transcript (what the loader returns from POST /finish)
// against its Confidential Space seat token, so anyone can check which bundle played a rated game:
//
//	verify [-digest sha256:...] [-commitment HEX] [-obs FILE] [-jwks FILE]
//	       [-loaders FILE] [-allow-loader sha256:...] transcript.json
//
// It checks:
//  1. the seat token's signature (RS256) against Google's Confidential Space JWKS (fetched from the
//     issuer's OpenID configuration, or -jwks, a saved copy, for checking after a key rotation);
//  2. its claims: issuer, the seat audience, CONFIDENTIAL_SPACE, debug disabled since boot, secure
//     boot, a STABLE image, the loader image digest (-digest: the digest you rebuilt), and the
//     launch's GAME_ID and SEAT;
//     2a. that the loader digest is an approved one: listed in sealed/LOADERS (found by walking up
//     from the current directory, or -loaders FILE), or named with -allow-loader (repeatable) by
//     someone who has reviewed and rebuilt an unlisted loader themselves;
//  3. that its eat_nonce is H(public key, commitment, game, seat), so Google's statement covers the
//     key that signed the moves, the bundle that made them, and this game and seat;
//  4. the commitment against the owner's published one (-commitment);
//  5. every entry: index in order, the hash chain, the seat key's signature, and that the action is
//     in the reply schema; then the final signature over the head, the count and the end reason;
//  6. optionally (-obs, one request body per line, as the referee sent them) every observation hash.
//
// Exit status 0 only if every check passes. Standard library only.
package main

import (
	"bufio"
	"crypto"
	"crypto/ed25519"
	"crypto/rsa"
	"crypto/sha256"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"flag"
	"fmt"
	"io"
	"math/big"
	"net/http"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"time"

	"github.com/collinjackson/libaw-arena/sealed/transcript"
)

const issuer = "https://confidentialcomputing.googleapis.com"

// out and failed are the report so far: run sets them, check and fatal write to them.
var (
	out    io.Writer = os.Stdout
	failed bool
)

// exitErr carries fatal's exit out of run (a panic, recovered there).
type exitErr struct{}

func check(ok bool, what string, a ...any) {
	if ok {
		fmt.Fprintf(out, "ok    %s\n", fmt.Sprintf(what, a...))
	} else {
		fmt.Fprintf(out, "FAIL  %s\n", fmt.Sprintf(what, a...))
		failed = true
	}
}

func info(format string, a ...any) { fmt.Fprintf(out, "info  "+format+"\n", a...) }

func main() {
	wd, _ := os.Getwd()
	os.Exit(run(os.Args[1:], wd, os.Stdout))
}

// run is the whole command: args without the program name, the directory to look for LOADERS
// from, and where the report goes. It returns the exit status.
func run(args []string, wd string, w io.Writer) (status int) {
	out, failed = w, false
	defer func() {
		if r := recover(); r != nil {
			if _, ok := r.(exitErr); !ok {
				panic(r)
			}
			status = 1
		}
	}()
	fl := flag.NewFlagSet("verify", flag.ContinueOnError)
	fl.SetOutput(w)
	digest := fl.String("digest", "", "expected loader image digest (sha256:...)")
	commitment := fl.String("commitment", "", "the owner's published commitment (hex)")
	obsFile := fl.String("obs", "", "observations: one request body per line, in order")
	jwksFile := fl.String("jwks", "", "a saved JWKS (default: fetch from the issuer)")
	loadersFile := fl.String("loaders", "", "the approved loader list (default: sealed/LOADERS in this checkout)")
	var allow []string
	fl.Func("allow-loader", "also accept this loader digest (sha256:...), not in LOADERS; repeatable", func(s string) error {
		if !digestRe.MatchString(s) {
			return fmt.Errorf("want sha256: and 64 lowercase hex digits")
		}
		allow = append(allow, s)
		return nil
	})
	if err := fl.Parse(args); err != nil || fl.NArg() != 1 {
		if err == nil {
			fl.Usage()
		}
		return 2
	}

	// The approved loaders, read before anything else is checked.
	path := *loadersFile
	if path == "" {
		path = findLoaders(wd)
	} else if !filepath.IsAbs(path) {
		path = filepath.Join(wd, path)
	}
	loaders := map[string]Loader{}
	if path != "" {
		f, err := os.Open(path)
		if err != nil {
			fatal(err)
		}
		loaders, err = ParseLoaders(f)
		f.Close()
		if err != nil {
			fatal(fmt.Errorf("%s: %w", path, err))
		}
		info("approved loaders: %d in %s", len(loaders), path)
	} else if len(allow) == 0 {
		fatal(fmt.Errorf("no LOADERS list: run in a libaw-arena checkout, or give -loaders FILE (or -allow-loader)"))
	}

	b, err := os.ReadFile(resolve(wd, fl.Arg(0)))
	if err != nil {
		fatal(err)
	}
	var tx transcript.Transcript
	if err := json.Unmarshal(b, &tx); err != nil {
		fatal(err)
	}
	check(tx.Version == transcript.Version || tx.Version == transcript.V1, "version %s", tx.Version)

	// 1. The seat token's signature.
	parts := strings.Split(tx.SeatToken, ".")
	if len(parts) != 3 {
		fatal(fmt.Errorf("seat token is not a JWT"))
	}
	var hdr struct{ Alg, Kid string }
	decodeSeg(parts[0], &hdr)
	keys := jwks(resolve(wd, *jwksFile))
	pk, ok := keys[hdr.Kid]
	check(ok && hdr.Alg == "RS256", "token key %s (%s) is in Google's Confidential Space JWKS", hdr.Kid, hdr.Alg)
	if ok {
		sig, _ := base64.RawURLEncoding.DecodeString(parts[2])
		h := sha256.Sum256([]byte(parts[0] + "." + parts[1]))
		check(rsa.VerifyPKCS1v15(pk, crypto.SHA256, h[:], sig) == nil, "token signature")
	}

	// 2. Claims.
	var c struct {
		Iss     string   `json:"iss"`
		Aud     any      `json:"aud"`
		Iat     int64    `json:"iat"`
		Exp     int64    `json:"exp"`
		Swname  string   `json:"swname"`
		Swver   []string `json:"swversion"`
		Hwmodel string   `json:"hwmodel"`
		Dbgstat string   `json:"dbgstat"`
		Secboot bool     `json:"secboot"`
		Nonce   any      `json:"eat_nonce"`
		Submods struct {
			CS struct {
				Support []string `json:"support_attributes"`
			} `json:"confidential_space"`
			Container struct {
				Digest  string            `json:"image_digest"`
				Restart string            `json:"restart_policy"`
				Env     map[string]string `json:"env"`
			} `json:"container"`
			GCE struct {
				Project  string `json:"project_id"`
				Instance string `json:"instance_name"`
			} `json:"gce"`
		} `json:"submods"`
	}
	decodeSeg(parts[1], &c)
	check(c.Iss == issuer, "issuer %s", c.Iss)
	check(audHas(c.Aud, transcript.SeatAudience), "audience %v", c.Aud)
	check(c.Swname == "CONFIDENTIAL_SPACE", "swname %s, swversion %v", c.Swname, c.Swver)
	check(c.Dbgstat == "disabled-since-boot", "dbgstat %s", c.Dbgstat)
	check(c.Secboot, "secure boot")
	check(slices.Contains(c.Submods.CS.Support, "STABLE"), "support attributes %v", c.Submods.CS.Support)
	check(c.Submods.Container.Restart == "Never", "restart policy %s", c.Submods.Container.Restart)
	if *digest != "" {
		check(c.Submods.Container.Digest == *digest, "image digest %s", c.Submods.Container.Digest)
	} else {
		info("image digest %s (not checked against a rebuild: no -digest)", c.Submods.Container.Digest)
	}
	if l, ok := loaders[c.Submods.Container.Digest]; ok {
		check(true, "loader is approved in LOADERS: built from commit %s, %s (%s)", l.Commit, l.Date, l.Changelog)
	} else if slices.Contains(allow, c.Submods.Container.Digest) {
		check(true, "loader %s is not in LOADERS, accepted by -allow-loader", c.Submods.Container.Digest)
	} else {
		check(false, "loader %s is not in LOADERS (accept an unlisted loader you have rebuilt with -allow-loader)", c.Submods.Container.Digest)
	}
	env := c.Submods.Container.Env
	check(env["GAME_ID"] == tx.Game && env["SEAT"] == tx.Seat, "launch env GAME_ID %q SEAT %q", env["GAME_ID"], env["SEAT"])
	info("hwmodel %s; project %s; instance %s; BUNDLE %s", c.Hwmodel, c.Submods.GCE.Project, c.Submods.GCE.Instance, env["BUNDLE"])
	info("token issued %s (expiry %s; the signature, not the expiry, is what matters afterward)",
		time.Unix(c.Iat, 0).UTC().Format(time.RFC3339), time.Unix(c.Exp, 0).UTC().Format(time.RFC3339))

	// 3. The nonce.
	pub, err := hex.DecodeString(tx.PublicKey)
	commit, err2 := hex.DecodeString(tx.Commitment)
	if err != nil || err2 != nil || len(pub) != ed25519.PublicKeySize || len(commit) != 32 {
		fatal(fmt.Errorf("bad public key or commitment"))
	}
	want := transcript.SeatNonce(pub, commit, tx.Game, tx.Seat)
	check(want == tx.Nonce, "nonce = H(public key, commitment, game %q, seat %q)", tx.Game, tx.Seat)
	check(audHas(c.Nonce, want), "token eat_nonce carries that nonce")

	// 4. The commitment.
	if *commitment != "" {
		check(strings.EqualFold(*commitment, tx.Commitment), "commitment %s matches the published one", tx.Commitment)
	} else {
		info("commitment %s (not checked: no -commitment)", tx.Commitment)
	}

	// 5. The chain.
	var obs [][32]byte
	if *obsFile != "" {
		f, err := os.Open(resolve(wd, *obsFile))
		if err != nil {
			fatal(err)
		}
		sc := bufio.NewScanner(f)
		sc.Buffer(make([]byte, 1<<20), 64<<20)
		for sc.Scan() {
			obs = append(obs, sha256.Sum256(sc.Bytes()))
		}
	}
	prev := make([]byte, 32)
	bad := 0
	var bot, api, longest int64
	for i, e := range tx.Entries {
		o, err := hex.DecodeString(e.Obs)
		var oh [32]byte
		copy(oh[:], o)
		head, terr := transcript.Next(tx.Version, prev, i, oh, e)
		sig, _ := hex.DecodeString(e.Sig)
		canon, verr := transcript.ValidAction([]byte(e.Action))
		ok := err == nil && terr == nil && e.I == i && hex.EncodeToString(head[:]) == e.Chain && ed25519.Verify(pub, head[:], sig) &&
			verr == nil && string(canon) == e.Action
		if obs != nil {
			ok = ok && i < len(obs) && obs[i] == oh
		}
		if !ok {
			if bad < 5 {
				fmt.Fprintf(out, "FAIL  entry %d\n", i)
			}
			bad++
		}
		prev = head[:]
		if terr == nil && e.MS != nil {
			bot, api, longest = bot+*e.MS, api+*e.APIMS, max(longest, *e.MS)
		}
	}
	check(bad == 0, "%d entries: indices, hash chain, signatures, reply schema%s", len(tx.Entries), map[bool]string{true: ", observation hashes", false: ""}[obs != nil])
	check(hex.EncodeToString(prev) == tx.Chain, "chain head %s", tx.Chain)
	fs, _ := hex.DecodeString(tx.FinalSig)
	final, sum, extra, err := transcript.Final(&tx, prev)
	if err != nil {
		check(false, "the end: %v", err)
	}
	check(err == nil && ed25519.Verify(pub, final, fs), "final signature: %d decisions, ended by %q", len(tx.Entries), tx.End)
	if u := sum.Unanswered; u != nil {
		info("no answer (%s) to one more position, sha256 %s, after %.3f s of the bot and %.3f s of the bot API: compare it with the game's, as arena rerun does", u.Why, u.Obs, float64(u.MS)/1000, float64(u.APIMS)/1000)
	}
	if obs != nil {
		n := len(tx.Entries)
		if u := sum.Unanswered; u != nil {
			check(len(obs) > n && hex.EncodeToString(obs[n][:]) == u.Obs, "the last observation is the one that got no answer")
			n++
		}
		check(len(obs) == n, "%d observations for %d positions", len(obs), n)
	}
	if sum.Terms != nil {
		info("the referee's terms, given before the first decision: %s", sum.Terms)
	}
	if extra != nil {
		info("the summary also has %s, which this verify doesn't know", strings.Join(extra, ", "))
	}
	if tx.Version == transcript.V1 {
		info("no times: this loader didn't sign them")
	} else {
		info("time by the VM's own clock: the bot %.3f s in all, %.3f s at most for one decision; the bot API %.3f s on its behalf", float64(bot)/1000, float64(longest)/1000, float64(api)/1000)
	}
	info("sandbox %s; cpu %s x%d", tx.Sandbox, tx.CPU, tx.Cores)
	if failed {
		fmt.Fprintln(out, "RESULT: FAIL")
		return 1
	}
	fmt.Fprintln(out, "RESULT: OK")
	return 0
}

func resolve(wd, p string) string {
	if p == "" || filepath.IsAbs(p) {
		return p
	}
	return filepath.Join(wd, p)
}

func audHas(v any, s string) bool {
	switch a := v.(type) {
	case string:
		return a == s
	case []any:
		for _, x := range a {
			if x == s {
				return true
			}
		}
	}
	return false
}

func decodeSeg(seg string, v any) {
	b, err := base64.RawURLEncoding.DecodeString(seg)
	if err != nil {
		fatal(err)
	}
	if err := json.Unmarshal(b, v); err != nil {
		fatal(err)
	}
}

func jwks(file string) map[string]*rsa.PublicKey {
	var raw []byte
	if file != "" {
		b, err := os.ReadFile(file)
		if err != nil {
			fatal(err)
		}
		raw = b
	} else {
		var oc struct {
			JwksURI string `json:"jwks_uri"`
		}
		json.Unmarshal(fetch(issuer+"/.well-known/openid-configuration"), &oc)
		if oc.JwksURI == "" {
			fatal(fmt.Errorf("no jwks_uri at the issuer"))
		}
		raw = fetch(oc.JwksURI)
	}
	var set struct {
		Keys []struct{ Kid, Kty, N, E string }
	}
	if err := json.Unmarshal(raw, &set); err != nil {
		fatal(err)
	}
	out := map[string]*rsa.PublicKey{}
	for _, k := range set.Keys {
		if k.Kty != "RSA" {
			continue
		}
		n, _ := base64.RawURLEncoding.DecodeString(k.N)
		e, _ := base64.RawURLEncoding.DecodeString(k.E)
		out[k.Kid] = &rsa.PublicKey{N: new(big.Int).SetBytes(n), E: int(new(big.Int).SetBytes(e).Int64())}
	}
	return out
}

func fetch(u string) []byte {
	r, err := (&http.Client{Timeout: 20 * time.Second}).Get(u)
	if err != nil {
		fatal(err)
	}
	defer r.Body.Close()
	b, _ := io.ReadAll(io.LimitReader(r.Body, 1<<20))
	if r.StatusCode != 200 {
		fatal(fmt.Errorf("%s: HTTP %d", u, r.StatusCode))
	}
	return b
}

func fatal(err error) {
	fmt.Fprintln(out, "FAIL ", err)
	fmt.Fprintln(out, "RESULT: FAIL")
	panic(exitErr{})
}
