// Command loader runs a sealed bot inside GCP Confidential Space for exactly one game and serves its
// moves to the referee, and to nothing else.
//
// At startup it:
//  1. reads the Confidential Space attestation token (an OIDC JWT the launcher writes; its claims
//     name this image's digest, the launch environment, the Confidential Space image and whether
//     debug is off);
//  2. exchanges it at Google STS for a federated access token through the owner's workload
//     identity pool provider, whose attribute condition is the key-release policy (image digest,
//     production image, and this launch's BUNDLE, KMS_KEY and WIP): any other image, or this image
//     told to run any other bundle, is refused there;
//  3. with that token, reads the sealed bundle from GCS and unwraps its data key with the owner's
//     Cloud KMS key (envelope encryption), then opens the bundle (AES-256-GCM) and computes the
//     bundle's salted commitment;
//  4. makes a fresh Ed25519 key for this seat and asks the launcher for a second attestation token
//     (custom audience) whose nonce is H(public key, commitment, game, seat): Google's signed
//     statement that this loader, running that bundle for that game and seat, holds that key;
//  5. runs the bot from memory (memfd, never on disk) in a sandbox (sandbox.go): its own user,
//     chroot to a read-only tree with only the C runtime, no network (new namespaces where the
//     container allows them, and always a seccomp filter that refuses every socket), no token, no
//     launcher socket, no /proc. It talks to the loader over stdin/stdout only (`bot stdio`, one
//     JSON line each way);
//  6. serves the referee (REFEREE_IP only): POST /act for GAME_ID only, strictly one at a time, up
//     to maxDecisions; each decision goes into a hash chain that the seat key signs. POST /finish
//     returns the signed transcript and the loader exits. So does the decision cap, an idle game
//     and the wall-clock cap: one launch is one game.
//
// The loader logs its own steps and the attestation claims (evidence, no secrets), never the
// bot's output, code or key. Its logs are not evidence of what ran; the seat token and the
// signed transcript are (sealed/verify checks them). Standard library only.
//
// Configuration (env; the image's launch policy lets the operator override only these):
//
//	BUNDLE     gs://BUCKET/PREFIX: PREFIX.dek (KMS ciphertext of the data key) and PREFIX.enc
//	           (12-byte nonce, then AES-256-GCM of a tar.gz holding `bot`, `salt` and optionally `env`)
//	KMS_KEY    projects/P/locations/L/keyRings/R/cryptoKeys/K
//	WIP        //iam.googleapis.com/projects/N/locations/global/workloadIdentityPools/POOL/providers/PROV
//	REFEREE_IP the one address allowed to call
//	GAME_ID    the one game this launch serves (each request's "game" must match)
//	SEAT       the seat it plays
package main

import (
	"archive/tar"
	"bufio"
	"bytes"
	"compress/gzip"
	"context"
	"crypto/aes"
	"crypto/cipher"
	"crypto/ed25519"
	"crypto/rand"
	"crypto/sha256"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log"
	"net"
	"net/http"
	"net/url"
	"os"
	"runtime"
	"runtime/debug"
	"strings"
	"sync"
	"time"
	"unicode/utf8"

	"github.com/collinjackson/libaw-arena/sealed/transcript"
)

const (
	tokenFile    = "/run/container_launcher/attestation_verifier_claims_token"
	teeSocket    = "/run/container_launcher/teeserver.sock"
	aad          = "awbw-cs-bundle-v1"
	maxBody      = 8 << 20 // one observation
	maxTerms     = 4 << 10
	maxReply     = 64 << 10 // one bot reply line
	maxBundle    = 1 << 30  // the sealed bundle
	maxBot       = 3 << 29  // the bot in it, unpacked: 1.5 GB
	port         = "8080"
	maxDecisions = 4000          // one game: the 2026-12-06 pilot game took 858
	gameTTL      = 4 * time.Hour // the whole launch
	lingers      = time.Minute
	readable     = 10 * time.Minute // how long a transcript waits for the referee after the game ended
)

// Not constants, for the tests.
var (
	decisionTTL = 150 * time.Second // one reply
	// Without a request from the referee. The opponent may think for all of its time in one turn, an hour in the
	// league, and that must never end this seat: the referee's /health during a long turn starts it again.
	idleTTL = 90 * time.Minute
)

var t0 = time.Now()

func step(format string, a ...any) {
	log.Printf("[%6.2fs boot %s] %s", time.Since(t0).Seconds(), uptime(), fmt.Sprintf(format, a...))
}

// uptime: seconds since the VM booted (/proc/uptime), so the log shows VM start to first move.
func uptime() string {
	b, err := os.ReadFile("/proc/uptime")
	if err != nil {
		return "?"
	}
	return strings.Fields(string(b))[0] + "s"
}

func must(v string) string {
	s := os.Getenv(v)
	if s == "" {
		log.Fatalf("loader: %s is not set", v)
	}
	return s
}

func main() {
	if len(os.Args) > 1 && os.Args[1] == sandboxArg {
		sandboxChild() // the sandbox's own first stage (sandbox.go); never returns
	}
	if len(os.Args) > 1 && os.Args[1] == imageArg {
		imageChild() // the same for an image (image.go), and its last step before the bot
	}
	if len(os.Args) > 1 && os.Args[1] == botArg {
		botChild()
	}
	log.SetFlags(log.LstdFlags | log.LUTC)
	if len(os.Args) > 1 && os.Args[1] == "selftest" {
		selftest() // local sandbox check without Confidential Space (sandbox.go)
		return
	}
	bundle, kmsKey, wip, referee := must("BUNDLE"), must("KMS_KEY"), must("WIP"), must("REFEREE_IP")
	game, seat := must("GAME_ID"), must("SEAT")
	if strings.ContainsAny(game+seat, "\n\x00") || len(game) > 128 || len(seat) > 16 {
		log.Fatalf("loader: bad GAME_ID or SEAT")
	}
	step("loader start; game %q seat %q", game, seat)
	go func() { // the wall-clock cap: one launch never outlives one game
		time.Sleep(gameTTL + readable + 5*time.Minute) // the game itself ends at gameTTL, signed (watch)
		log.Fatalf("loader: launch far older than %v; exiting", gameTTL)
	}()
	probeContainer()

	att, err := waitToken()
	if err != nil {
		log.Fatalf("loader: attestation token: %v", err)
	}
	logClaims("attestation claims", att)

	tok, err := federate(att, wip)
	if err != nil {
		// The key-release policy refused this VM (or STS is unreachable). Nothing else happens.
		log.Fatalf("loader: STS refused the attestation token: %v", err)
	}
	step("STS: federated token issued")

	u, err := url.Parse(bundle)
	if err != nil || u.Scheme != "gs" {
		log.Fatalf("loader: BUNDLE must be gs://BUCKET/PREFIX")
	}
	obj := strings.TrimPrefix(u.Path, "/")
	wrapped, err := gcsGet(tok, u.Host, obj+".dek")
	if err != nil {
		log.Fatalf("loader: read %s.dek: %v", bundle, err)
	}
	sealed, err := gcsGet(tok, u.Host, obj+".enc")
	if err != nil {
		log.Fatalf("loader: read %s.enc: %v", bundle, err)
	}
	encSum := sha256.Sum256(sealed)
	step("GCS: read sealed bundle (%d bytes, sha256 %x)", len(sealed), encSum)

	dek, err := kmsDecrypt(tok, kmsKey, wrapped)
	tok = "" // the loader calls no Google API after this
	if err != nil {
		log.Fatalf("loader: KMS decrypt: %v", err)
	}
	step("KMS: data key released")

	plain, err := open(dek, sealed)
	if err != nil {
		log.Fatalf("loader: open bundle: %v", err)
	}
	bin, envFile, salt, err := untar(plain)
	if err != nil {
		log.Fatalf("loader: bundle: %v", err)
	}
	plain, sealed = nil, nil
	commit := transcript.Commitment(salt, bin, envFile)
	step("bundle opened: commitment %x", commit)

	// The seat key and its attestation.
	pub, priv, err := ed25519.GenerateKey(rand.Reader)
	if err != nil {
		log.Fatal(err)
	}
	nonce := transcript.SeatNonce(pub, commit[:], game, seat)
	seatToken, err := customToken(transcript.SeatAudience, nonce)
	if err != nil {
		log.Fatalf("loader: seat attestation token: %v", err)
	}
	logClaims("seat token claims", seatToken)
	step("seat key %x attested (nonce %s)", pub, nonce)

	bot, err := startSandboxed(&bin, envLines(envFile))
	if err != nil {
		log.Fatalf("loader: start bot: %v", err)
	}
	step("bot started in the sandbox (%s)", bot.mode)
	debug.FreeOSMemory()

	tx := &transcript.Transcript{
		Version: transcript.Version, Game: game, Seat: seat,
		PublicKey: hex.EncodeToString(pub), Commitment: hex.EncodeToString(commit[:]),
		CiphertextSHA256: hex.EncodeToString(encSum[:]), Nonce: nonce, SeatToken: seatToken,
		Sandbox: bot.mode, CPU: cpuModel(), Cores: runtime.NumCPU(),
		Chain: hex.EncodeToString(make([]byte, 32)), Entries: []transcript.Entry{},
	}
	srv := &server{tx: tx, priv: priv, bot: bot, last: time.Now(), done: make(chan struct{})}
	go srv.watch()

	mux := http.NewServeMux()
	mux.HandleFunc("GET /health", func(w http.ResponseWriter, r *http.Request) {
		srv.mu.Lock()
		defer srv.mu.Unlock()
		srv.last = time.Now()
		writeJSON(w, map[string]any{"ok": !srv.ended, "transcript": tx.Version, "game": game, "seat": seat, "commitment": tx.Commitment,
			"ciphertext_sha256": tx.CiphertextSHA256, "public_key": tx.PublicKey, "decisions": len(tx.Entries),
			"ms": srv.botMS, "api_ms": srv.apiMS}) // so far; it answers between decisions
	})
	mux.HandleFunc("GET /attestation", func(w http.ResponseWriter, r *http.Request) {
		writeJSON(w, map[string]any{"seat_token": seatToken, "public_key": tx.PublicKey, "commitment": tx.Commitment,
			"ciphertext_sha256": tx.CiphertextSHA256, "game": game, "seat": seat, "nonce": nonce})
	})
	mux.HandleFunc("POST /act", srv.act)
	mux.HandleFunc("POST /terms", srv.setTerms)
	mux.HandleFunc("POST /finish", srv.finish)
	srv.hs = &http.Server{Addr: ":" + port, Handler: onlyFrom(referee, mux), ReadHeaderTimeout: 10 * time.Second}
	step("ready: serving referee %s on :%s", referee, port)
	if err := srv.hs.ListenAndServe(); err != nil && !errors.Is(err, http.ErrServerClosed) {
		log.Fatal(err)
	}
	<-srv.done
	step("exiting: one launch, one game (%d decisions, %s)", len(tx.Entries), tx.End)
}

type server struct {
	mu    sync.Mutex
	tx    *transcript.Transcript
	priv  ed25519.PrivateKey
	bot   *sandboxed
	hs    *http.Server
	last  time.Time
	ended bool
	botMS int64 // the sums of the entries' times
	apiMS int64
	done  chan struct{}
	// For the summary.
	unanswered *transcript.Unanswered
	terms      json.RawMessage
	asked      bool // the bot has been shown a position
	once       sync.Once
}

func (s *server) act(w http.ResponseWriter, r *http.Request) {
	body, err := io.ReadAll(io.LimitReader(r.Body, maxBody+1))
	if err != nil || len(body) > maxBody {
		http.Error(w, "bad request", 400)
		return
	}
	s.mu.Lock() // strictly one decision at a time, in order
	defer s.mu.Unlock()
	if s.ended {
		http.Error(w, "game over", 410)
		return
	}
	var req struct {
		Game  string          `json:"game"`
		State json.RawMessage `json:"state"`
	}
	if json.Unmarshal(body, &req) != nil || len(req.State) == 0 || req.State[0] != '{' {
		http.Error(w, "bad request", 400)
		return
	}
	if req.Game != s.tx.Game {
		http.Error(w, "wrong game", 403)
		return
	}
	var line bytes.Buffer
	if json.Compact(&line, body) != nil {
		http.Error(w, "bad request", 400)
		return
	}
	obs := sha256.Sum256(body)
	if len(s.tx.Entries) >= maxDecisions {
		s.unanswered = &transcript.Unanswered{Obs: hex.EncodeToString(obs[:]), Why: "cap"}
		s.end("cap")
		http.Error(w, "decision cap reached", 429)
		return
	}
	start := time.Now()
	s.asked = true
	raw, spent, err := s.bot.timed(line.Bytes(), decisionTTL)
	if err != nil {
		log.Printf("act: bot failed: %v", err)
		no := noAnswer{why: "exited"}
		errors.As(err, &no)
		s.unanswered = &transcript.Unanswered{Obs: hex.EncodeToString(obs[:]), Why: no.why, MS: spent.bot.Milliseconds(), APIMS: spent.api.Milliseconds()}
		s.end("bot")
		http.Error(w, "bot failed", 502)
		return
	}
	reply, err := transcript.ValidAction(raw)
	if err != nil {
		log.Printf("act: bad reply from bot: %v", err)
		reply = []byte(`{"error":"loader: bad reply from bot","type":"end_turn"}`)
	}
	i := len(s.tx.Entries)
	prev, _ := hex.DecodeString(s.tx.Chain)
	ms, apiMS := spent.bot.Milliseconds(), spent.api.Milliseconds()
	head := transcript.ChainNextTimed(prev, i, obs, reply, ms, apiMS)
	s.tx.Chain = hex.EncodeToString(head[:])
	s.tx.Entries = append(s.tx.Entries, transcript.Entry{I: i, Obs: hex.EncodeToString(obs[:]), Action: string(reply), MS: &ms, APIMS: &apiMS,
		Chain: s.tx.Chain, Sig: hex.EncodeToString(ed25519.Sign(s.priv, head[:]))})
	s.botMS, s.apiMS = s.botMS+ms, s.apiMS+apiMS
	s.last = time.Now()
	w.Header().Set("Content-Type", "application/json")
	w.Header().Set("X-Decision", fmt.Sprint(i))
	w.Header().Set("X-Chain", s.tx.Chain)
	w.Write(reply)
	if i == 0 {
		step("first move served")
	}
	log.Printf("act %d: %d ms, the bot %d, the API %d", i, time.Since(start).Milliseconds(), ms, apiMS)
}

// setTerms: before the first decision the referee may say what holds in this game, such as its time limit, as one JSON object. The
// loader signs it in the transcript and does nothing else with it: the bot never sees it. So the arena can sign new
// things without a new loader, and can't choose them once it has seen this bot play. (Bytes that aren't UTF-8 wouldn't
// survive the transcript's own JSON, and then its signature would fail.)
func (s *server) setTerms(w http.ResponseWriter, r *http.Request) {
	body, err := io.ReadAll(io.LimitReader(r.Body, maxTerms+1))
	var o map[string]json.RawMessage
	var terms bytes.Buffer
	if err != nil || len(body) > maxTerms || !utf8.Valid(body) || json.Unmarshal(body, &o) != nil || o == nil || json.Compact(&terms, body) != nil {
		http.Error(w, "the terms are one JSON object of at most 4096 bytes", 400)
		return
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	s.last = time.Now()
	if !bytes.Equal(s.terms, terms.Bytes()) && (s.terms != nil || s.asked || s.ended) {
		http.Error(w, "too late: the terms are given once, before the first decision", 409)
		return
	}
	s.terms = terms.Bytes()
	w.WriteHeader(204)
}

// finish: the referee says the game is over. The signed transcript is the reply, and a minute later the loader exits.
func (s *server) finish(w http.ResponseWriter, r *http.Request) {
	s.mu.Lock()
	if !s.ended {
		s.seal("finish")
	}
	b, _ := json.Marshal(s.tx)
	s.mu.Unlock()
	w.Header().Set("Content-Type", "application/json")
	w.Write(b)
	go func() { // it can ask again, if the reply was lost
		time.Sleep(lingers)
		s.stop()
	}()
}

// seal ends the game for this seat and signs the final message. Caller holds mu.
func (s *server) seal(why string) {
	s.ended = true
	s.tx.End = why
	head, _ := hex.DecodeString(s.tx.Chain)
	sum, _ := json.Marshal(transcript.Summary{End: why, Unanswered: s.unanswered, Terms: s.terms, CiphertextSHA256: s.tx.CiphertextSHA256,
		Sandbox: s.tx.Sandbox, CPU: s.tx.CPU, Cores: s.tx.Cores})
	s.tx.Summary = string(sum)
	if final, _, _, err := transcript.Final(s.tx, head); err == nil {
		s.tx.FinalSig = hex.EncodeToString(ed25519.Sign(s.priv, final))
	} else {
		log.Printf("the summary can't be signed: %v", err) // a mistake of ours
	}
	s.bot.kill()
	step("game ended (%s) after %d decisions; chain %s", why, len(s.tx.Entries), s.tx.Chain)
}

// end: the cap, an idle game or a dead bot. Caller holds mu. The signed transcript stays
// fetchable by POST /finish for ten minutes; then the loader exits anyway.
func (s *server) end(why string) {
	if !s.ended {
		s.seal(why)
	}
	go func() {
		time.Sleep(10 * time.Minute)
		s.stop()
	}()
}

func (s *server) stop() {
	s.once.Do(func() {
		time.Sleep(time.Second) // let the last reply go out
		close(s.done)
		ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
		defer cancel()
		s.hs.Shutdown(ctx)
	})
}

func (s *server) watch() {
	for {
		time.Sleep(10 * time.Second)
		s.mu.Lock()
		if !s.ended && time.Since(s.last) > idleTTL {
			s.end("idle")
		}
		if !s.ended && time.Since(t0) > gameTTL {
			s.end("expired")
		}
		s.mu.Unlock()
	}
}

// onlyFrom answers only requests from the referee's address (the firewall allows only it too).
func onlyFrom(ip string, h http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		host, _, _ := net.SplitHostPort(r.RemoteAddr)
		if host != ip {
			http.Error(w, "forbidden", 403)
			return
		}
		h.ServeHTTP(w, r)
	})
}

func writeJSON(w http.ResponseWriter, v any) {
	w.Header().Set("Content-Type", "application/json")
	_ = json.NewEncoder(w).Encode(v)
}

// probeContainer logs what the container may do (user, capabilities, seccomp), for the sandbox.
func probeContainer() {
	b, _ := os.ReadFile("/proc/self/status")
	var keep []string
	for _, l := range strings.Split(string(b), "\n") {
		for _, k := range []string{"Uid:", "CapEff:", "CapBnd:", "NoNewPrivs:", "Seccomp:"} {
			if strings.HasPrefix(l, k) {
				keep = append(keep, strings.Join(strings.Fields(l), " "))
			}
		}
	}
	m, _ := os.ReadFile("/proc/sys/user/max_user_namespaces")
	k, _ := os.ReadFile("/proc/version")
	step("container: %s; max_user_namespaces %q; kernel %q", strings.Join(keep, "; "),
		strings.TrimSpace(string(m)), strings.TrimSpace(string(k)))
}

func cpuModel() string {
	b, _ := os.ReadFile("/proc/cpuinfo")
	for _, l := range strings.Split(string(b), "\n") {
		if strings.HasPrefix(l, "model name") {
			if _, v, ok := strings.Cut(l, ":"); ok {
				return strings.TrimSpace(v)
			}
		}
	}
	return "?"
}

// waitToken waits for the launcher to write the attestation token (it is there before the
// container starts, normally).
func waitToken() (string, error) {
	for i := 0; i < 60; i++ {
		b, err := os.ReadFile(tokenFile)
		if err == nil && len(b) > 0 {
			step("attestation token read (%d bytes)", len(b))
			return strings.TrimSpace(string(b)), nil
		}
		time.Sleep(time.Second)
	}
	return "", errors.New("no token at " + tokenFile)
}

// customToken asks the launcher (its unix socket) for a token with our own audience and nonce.
func customToken(aud, nonce string) (string, error) {
	c := &http.Client{Timeout: 30 * time.Second, Transport: &http.Transport{
		DialContext: func(ctx context.Context, _, _ string) (net.Conn, error) {
			return (&net.Dialer{}).DialContext(ctx, "unix", teeSocket)
		}}}
	body, _ := json.Marshal(map[string]any{"audience": aud, "token_type": "OIDC", "nonces": []string{nonce}})
	resp, err := c.Post("http://localhost/v1/token", "application/json", bytes.NewReader(body))
	if err != nil {
		return "", err
	}
	defer resp.Body.Close()
	b, err := io.ReadAll(io.LimitReader(resp.Body, 1<<20))
	if err != nil {
		return "", err
	}
	if resp.StatusCode != 200 {
		return "", fmt.Errorf("HTTP %d: %s", resp.StatusCode, b)
	}
	return strings.TrimSpace(string(b)), nil
}

// logClaims logs a token's claims (never the token: the startup one is a bearer credential at STS).
func logClaims(what, jwt string) {
	parts := strings.Split(jwt, ".")
	if len(parts) != 3 {
		step("%s: not a JWT", what)
		return
	}
	b, err := base64.RawURLEncoding.DecodeString(parts[1])
	if err != nil {
		step("%s: bad payload", what)
		return
	}
	log.Printf("%s: %s", what, b)
}

func federate(att, wip string) (string, error) {
	req, _ := json.Marshal(map[string]string{
		"grantType":          "urn:ietf:params:oauth:grant-type:token-exchange",
		"audience":           wip,
		"scope":              "https://www.googleapis.com/auth/cloud-platform",
		"requestedTokenType": "urn:ietf:params:oauth:token-type:access_token",
		"subjectTokenType":   "urn:ietf:params:oauth:token-type:jwt",
		"subjectToken":       att,
	})
	var out struct {
		AccessToken string `json:"access_token"`
	}
	if err := call("POST", "https://sts.googleapis.com/v1/token", "", req, &out); err != nil {
		return "", err
	}
	return out.AccessToken, nil
}

func gcsGet(tok, bucket, obj string) ([]byte, error) {
	u := "https://storage.googleapis.com/storage/v1/b/" + url.PathEscape(bucket) + "/o/" + url.PathEscape(obj) + "?alt=media"
	var raw []byte
	err := call("GET", u, tok, nil, &raw)
	return raw, err
}

func kmsDecrypt(tok, key string, ct []byte) ([]byte, error) {
	req, _ := json.Marshal(map[string]string{"ciphertext": base64.StdEncoding.EncodeToString(ct)})
	var out struct {
		Plaintext string `json:"plaintext"`
	}
	if err := call("POST", "https://cloudkms.googleapis.com/v1/"+key+":decrypt", tok, req, &out); err != nil {
		return nil, err
	}
	return base64.StdEncoding.DecodeString(out.Plaintext)
}

// call makes one HTTPS request; out is *[]byte for a raw body, else a JSON target.
func call(method, u, tok string, body []byte, out any) error {
	req, err := http.NewRequest(method, u, bytes.NewReader(body))
	if err != nil {
		return err
	}
	if tok != "" {
		req.Header.Set("Authorization", "Bearer "+tok)
	}
	if body != nil {
		req.Header.Set("Content-Type", "application/json")
	}
	c := &http.Client{Timeout: 5 * time.Minute} // an image can be a few hundred MB
	resp, err := c.Do(req)
	if err != nil {
		return err
	}
	defer resp.Body.Close()
	b, err := io.ReadAll(io.LimitReader(resp.Body, maxBundle+1))
	if err != nil {
		return err
	}
	if len(b) > maxBundle {
		return fmt.Errorf("%s: more than %d MB", method, maxBundle>>20)
	}
	if resp.StatusCode != 200 {
		return fmt.Errorf("%s %s: HTTP %d: %s", method, strings.SplitN(u, "?", 2)[0], resp.StatusCode, b)
	}
	if raw, ok := out.(*[]byte); ok {
		*raw = b
		return nil
	}
	return json.Unmarshal(b, out)
}

func open(dek, sealed []byte) ([]byte, error) {
	if len(dek) != 32 || len(sealed) < 12 {
		return nil, errors.New("bad key or bundle size")
	}
	blk, err := aes.NewCipher(dek)
	if err != nil {
		return nil, err
	}
	g, err := cipher.NewGCM(blk)
	if err != nil {
		return nil, err
	}
	return g.Open(sealed[12:12], sealed[:12], sealed[12:], []byte(aad)) // in place: an image is large
}

func untar(tgz []byte) (bin, env, salt []byte, err error) {
	zr, err := gzip.NewReader(bytes.NewReader(tgz))
	if err != nil {
		return nil, nil, nil, err
	}
	tr := tar.NewReader(zr)
	for {
		h, err := tr.Next()
		if err == io.EOF {
			break
		}
		if err != nil {
			return nil, nil, nil, err
		}
		if h.Size < 0 || h.Size > maxBot {
			return nil, nil, nil, fmt.Errorf("a file in it is over %d MB", maxBot>>20)
		}
		b := make([]byte, h.Size) // no more than it needs: an image is large
		if _, err := io.ReadFull(tr, b); err != nil {
			return nil, nil, nil, err
		}
		switch strings.TrimPrefix(h.Name, "./") {
		case "bot":
			bin = b
		case "env":
			env = b
		case "salt":
			salt = b
		}
	}
	if bin == nil {
		return nil, nil, nil, errors.New("no `bot` in bundle")
	}
	if len(salt) != 32 {
		return nil, nil, nil, errors.New("no 32-byte `salt` in bundle (reseal with the current seal)")
	}
	return bin, env, salt, nil
}

func envLines(b []byte) []string {
	var env []string
	for _, l := range strings.Split(string(b), "\n") {
		l = strings.TrimSpace(l)
		if l != "" && !strings.HasPrefix(l, "#") && strings.Contains(l, "=") {
			env = append(env, l)
		}
	}
	return env
}

// botLines reads the bot's stdout a line at a time (each at most maxReply), for ask.
func botLines(r io.Reader) <-chan []byte {
	ch := make(chan []byte)
	go func() {
		sc := bufio.NewScanner(r)
		sc.Buffer(make([]byte, 64<<10), maxReply)
		for sc.Scan() {
			ch <- append([]byte(nil), sc.Bytes()...)
		}
		close(ch)
	}()
	return ch
}
