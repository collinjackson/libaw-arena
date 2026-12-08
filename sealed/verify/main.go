// Command verify checks a seat's signed transcript (what the loader returns from POST /finish)
// against its Confidential Space seat token, so anyone can check which bundle played a rated game:
//
//	verify [-digest sha256:...] [-commitment HEX] [-obs FILE] [-jwks FILE] transcript.json
//
// It checks:
//  1. the seat token's signature (RS256) against Google's Confidential Space JWKS (fetched from the
//     issuer's OpenID configuration, or -jwks, a saved copy, for checking after a key rotation);
//  2. its claims: issuer, the seat audience, CONFIDENTIAL_SPACE, debug disabled since boot, secure
//     boot, a STABLE image, the loader image digest (-digest: the digest you rebuilt), and the
//     launch's GAME_ID and SEAT;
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
	"slices"
	"strings"
	"time"

	"github.com/collinjackson/libaw-arena/sealed/transcript"
)

const issuer = "https://confidentialcomputing.googleapis.com"

var failed bool

func check(ok bool, what string, a ...any) {
	if ok {
		fmt.Printf("ok    %s\n", fmt.Sprintf(what, a...))
	} else {
		fmt.Printf("FAIL  %s\n", fmt.Sprintf(what, a...))
		failed = true
	}
}

func main() {
	digest := flag.String("digest", "", "expected loader image digest (sha256:...)")
	commitment := flag.String("commitment", "", "the owner's published commitment (hex)")
	obsFile := flag.String("obs", "", "observations: one request body per line, in order")
	jwksFile := flag.String("jwks", "", "a saved JWKS (default: fetch from the issuer)")
	flag.Parse()
	if flag.NArg() != 1 {
		flag.Usage()
		os.Exit(2)
	}
	b, err := os.ReadFile(flag.Arg(0))
	if err != nil {
		fatal(err)
	}
	var tx transcript.Transcript
	if err := json.Unmarshal(b, &tx); err != nil {
		fatal(err)
	}
	check(tx.Version == transcript.Version, "version %s", tx.Version)

	// 1. The seat token's signature.
	parts := strings.Split(tx.SeatToken, ".")
	if len(parts) != 3 {
		fatal(fmt.Errorf("seat token is not a JWT"))
	}
	var hdr struct{ Alg, Kid string }
	decodeSeg(parts[0], &hdr)
	keys := jwks(*jwksFile)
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
		fmt.Printf("info  image digest %s (not checked: no -digest)\n", c.Submods.Container.Digest)
	}
	env := c.Submods.Container.Env
	check(env["GAME_ID"] == tx.Game && env["SEAT"] == tx.Seat, "launch env GAME_ID %q SEAT %q", env["GAME_ID"], env["SEAT"])
	fmt.Printf("info  hwmodel %s; project %s; instance %s; BUNDLE %s\n", c.Hwmodel, c.Submods.GCE.Project, c.Submods.GCE.Instance, env["BUNDLE"])
	fmt.Printf("info  token issued %s (expiry %s; the signature, not the expiry, is what matters afterward)\n",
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
		fmt.Printf("info  commitment %s (not checked: no -commitment)\n", tx.Commitment)
	}

	// 5. The chain.
	var obs [][32]byte
	if *obsFile != "" {
		f, err := os.Open(*obsFile)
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
	for i, e := range tx.Entries {
		o, err := hex.DecodeString(e.Obs)
		var oh [32]byte
		copy(oh[:], o)
		head := transcript.ChainNext(prev, i, oh, []byte(e.Action))
		sig, _ := hex.DecodeString(e.Sig)
		canon, verr := transcript.ValidAction([]byte(e.Action))
		ok := err == nil && e.I == i && hex.EncodeToString(head[:]) == e.Chain && ed25519.Verify(pub, head[:], sig) &&
			verr == nil && string(canon) == e.Action
		if obs != nil {
			ok = ok && i < len(obs) && obs[i] == oh
		}
		if !ok {
			if bad < 5 {
				fmt.Printf("FAIL  entry %d\n", i)
			}
			bad++
		}
		prev = head[:]
	}
	check(bad == 0, "%d entries: indices, hash chain, signatures, reply schema%s", len(tx.Entries), map[bool]string{true: ", observation hashes", false: ""}[obs != nil])
	if obs != nil {
		check(len(obs) == len(tx.Entries), "%d observations for %d entries", len(obs), len(tx.Entries))
	}
	check(hex.EncodeToString(prev) == tx.Chain, "chain head %s", tx.Chain)
	fs, _ := hex.DecodeString(tx.FinalSig)
	check(ed25519.Verify(pub, transcript.FinalMessage(tx.Nonce, prev, len(tx.Entries), tx.End), fs),
		"final signature: %d decisions, ended by %q", len(tx.Entries), tx.End)
	fmt.Printf("info  sandbox %s; cpu %s x%d\n", tx.Sandbox, tx.CPU, tx.Cores)
	if failed {
		fmt.Println("RESULT: FAIL")
		os.Exit(1)
	}
	fmt.Println("RESULT: OK")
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
	fmt.Println("FAIL ", err)
	fmt.Println("RESULT: FAIL")
	os.Exit(1)
}
