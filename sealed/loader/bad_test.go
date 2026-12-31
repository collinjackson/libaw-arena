//go:build linux

// Bots that try to hold the loader up, as an image and as one program. Whatever a bot does, every decision ends in time and the
// referee gets a signed transcript: a bot must never be able to turn a lost game into one without a result.
package main

import (
	"bufio"
	"bytes"
	"crypto/ed25519"
	"crypto/sha256"
	_ "embed"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"slices"
	"strings"
	"syscall"
	"testing"
	"time"

	"github.com/collinjackson/libaw-arena/sealed/transcript"
)

const (
	endTurn = `{"type":"end_turn"}`
	strange = `"day":-7`
)

// The ways to be bad, and how the game must end for the bot. "finish": it goes on, and the referee ends it.
var badPrograms = map[string]string{
	"stops reading":                 "bot",
	"stops answering":               "bot",
	"answers without reading":       "bot",
	"floods stdout":                 "bot", // its lines are taken as the answers to later questions: bad ones
	"a line without an end":         "bot",
	"half an answer":                "bot",
	"crashes on a strange position": "bot",
	"stalls on a strange position":  "bot",
	"closes stdin":                  "bot",
	"closes stdout":                 "bot",
	"exits, and its child goes on":  "bot",
	"fills the memory with files":   "bot",
	"keeps every CPU busy":          "finish or bot", // it may starve its own answer: the test's limit is 4 s
}
var badImages = map[string]string{
	"exits, and its child goes on": "bot",
	"fills the memory with files":  "bot",
	"keeps every CPU busy":         "finish",
	"fills /tmp and /dev/shm":      "finish",
	"holds connections open":       "finish",
	"sends half a request":         "finish",
	"sends large requests":         "finish",
	"doesn't read the answers":     "finish",
	"kills and stops what it can":  "finish or bot", // it may stop itself before it can kill itself, and then never answers
}

// bad is the bot. It first answers one question well, if it is a program.
func bad(how string) {
	in := bufio.NewReaderSize(os.Stdin, 16)
	program := os.Args[1] == "stdio"
	if program {
		if how == "answers without reading" {
			fcntl(0, 1031 /* F_SETPIPE_SZ */, 4096)
		}
		if how != "floods stdout" {
			for {
				if _, more, _ := in.ReadLine(); !more {
					break
				}
			}
			fmt.Println(endTurn)
		}
	}
	forever := func() { time.Sleep(time.Hour) }
	api := func() net.Conn {
		c, err := net.Dial("tcp4", apiAddr)
		if err != nil {
			time.Sleep(10 * time.Millisecond)
		}
		return c
	}
	many := func(f func()) {
		for i := 0; i < 300; i++ {
			go func() {
				for {
					f()
				}
			}()
		}
		forever()
	}
	switch how {
	case "crashes on a strange position", "stalls on a strange position":
		for l := bufio.NewReaderSize(os.Stdin, 1<<20); ; fmt.Println(endTurn) {
			if q, _ := l.ReadString('\n'); strings.Contains(q, strange) {
				if how[0] == 'c' {
					panic("a position that can't be")
				}
				forever()
			}
		}
	case "stops reading":
		fcntl(0, 1031, 4096)
		forever()
	case "stops answering":
		io.Copy(io.Discard, in)
	case "answers without reading":
		for i := 0; i < 100; i++ {
			fmt.Println(endTurn)
		}
		forever()
	case "floods stdout":
		w := bufio.NewWriterSize(os.Stdout, 1<<16)
		for {
			w.WriteString("{}\n")
		}
	case "a line without an end":
		for {
			os.Stdout.Write(bytes.Repeat([]byte("x"), 4096))
		}
	case "half an answer":
		fmt.Print(endTurn[:9])
		io.Copy(io.Discard, in)
	case "closes stdin":
		os.Stdin.Close()
		forever()
	case "closes stdout":
		os.Stdout.Close()
		forever()
	case "exits, and its child goes on":
		if program { // it has no file to start: a fork is enough
			if pid, _, _ := syscall.RawSyscall(57 /* fork */, 0, 0, 0); pid == 0 {
				for {
				}
			}
		} else {
			c := exec.Command("/bot", "__sleep")
			c.Stdout, c.Stderr = os.Stdout, os.Stderr
			c.SysProcAttr = &syscall.SysProcAttr{Setsid: true}
			c.Start()
		}
		os.Exit(0)
	case "fills the memory with files":
		var all []*os.File // or they'd be closed
		for {
			f, err := memfd(nil)
			if err != nil {
				continue
			}
			all = append(all, f)
			for i := 0; i < 100; i++ {
				f.Write(bytes.Repeat([]byte("x"), 1<<20))
			}
		}
	case "keeps every CPU busy":
		for i := 0; i < 500; i++ {
			go func() {
				syscall.RawSyscall(syscall.SYS_SCHED_YIELD, 0, 0, 0)
				for {
				}
			}()
			if !program {
				c := exec.Command("/bot", "__spin")
				c.Start()
			}
		}
		if program {
			for {
				for {
					if _, more, err := in.ReadLine(); err != nil {
						return
					} else if !more {
						break
					}
				}
				fmt.Println(endTurn)
			}
		}
		forever()
	case "fills /tmp and /dev/shm":
		for _, d := range []string{"/tmp", "/dev/shm"} {
			for i := 0; ; i++ {
				if err := os.WriteFile(fmt.Sprint(d, "/", i), bytes.Repeat([]byte("x"), 1<<20), 0o644); err != nil {
					break
				}
			}
			for i := 0; os.WriteFile(fmt.Sprint(d, "/e", i), nil, 0o644) == nil; i++ {
			}
		}
		forever()
	case "holds connections open":
		many(func() {
			if c := api(); c != nil {
				forever()
			}
		})
	case "sends half a request":
		many(func() {
			if c := api(); c != nil {
				fmt.Fprintf(c, "POST /playtest/api/bot/v1/games HTTP/1.1\r\nHost: x\r\nContent-Length: 1000000\r\n\r\n{")
				forever()
			}
		})
	case "sends large requests":
		big := bytes.Repeat([]byte("["), 1<<20)
		many(func() {
			if r, err := http.Post("http://"+apiAddr+"/playtest/api/bot/v1/games", "application/json", bytes.NewReader(big)); err == nil {
				r.Body.Close()
			}
		})
	case "doesn't read the answers":
		many(func() {
			if c := api(); c != nil {
				for i := 0; i < 1000; i++ {
					if _, err := fmt.Fprintf(c, "GET /playtest/api/bot/v1/games HTTP/1.1\r\nHost: x\r\n\r\n"); err != nil {
						return
					}
				}
			}
		})
	case "kills and stops what it can":
		for pid := 1; pid < 100; pid++ { // itself too, by the numbers of its threads
			if pid != os.Getpid() {
				syscall.Kill(pid, syscall.SIGSTOP)
				syscall.Kill(pid, syscall.SIGKILL)
			}
		}
		forever()
	}
	forever()
}

func fcntl(fd, cmd, arg uintptr) { syscall.Syscall(syscall.SYS_FCNTL, fd, cmd, arg) }

// A real position: the first line of the check's own referee (../runner/src/opponent.rs).
//
//go:embed testdata/position.json
var position []byte

func TestBadBots(t *testing.T) {
	inLoaderImage(t)
	obs := bytes.TrimSpace(position)
	var p struct{ Game string }
	json.Unmarshal(obs, &p)
	defer func(was time.Duration) { decisionTTL = was }(decisionTTL)
	exe, _ := os.Executable()
	self, _ := os.ReadFile(exe)

	try := func(how, want string, program bool) {
		// arena-api ends an image's turn itself, after 110 seconds; a program has the loader's limit alone.
		decisionTTL = 4 * time.Second
		bin, env, turns := bytes.Clone(self), []string{"BAD=" + how}, 6
		name := "a program that " + how
		if !program {
			bin, env = tarOf(entry{name: "start.json", body: `{"cmd":["/bot","__bad","` + how + `"]}`}, entry{name: "root/bot", body: string(self), mode: 0o755}).Bytes(), nil
			decisionTTL, turns = 150*time.Second, 1
			name = "an image that " + how
		}
		t.Run(name, func(t *testing.T) {
			if !program && how != "keeps every CPU busy" && how != "fills the memory with files" { // those would disturb the others
				t.Parallel()
			}
			play(t, &bin, env, obs, p.Game, want, turns)
		})
	}
	for how, want := range badPrograms {
		try(how, want, true)
	}
	for how, want := range badImages {
		try(how, want, false)
	}
}

func play(t *testing.T, bin *[]byte, env []string, obs []byte, game, want string, turns int) {
	ttl := decisionTTL
	b, err := startSandboxed(bin, env)
	if err != nil {
		t.Fatal(err)
	}
	pub, priv, _ := ed25519.GenerateKey(nil)
	s := &server{priv: priv, bot: b, last: time.Now(), done: make(chan struct{}), hs: &http.Server{},
		tx: &transcript.Transcript{Version: transcript.Version, Game: game, Nonce: "n", Chain: hex.EncodeToString(make([]byte, 32))}}
	terms := func(body string) int {
		w := httptest.NewRecorder()
		s.setTerms(w, httptest.NewRequest("POST", "/terms", strings.NewReader(body)))
		return w.Code
	}
	if a, b, c, d := min(terms("[1]"), terms("{\"a\":\"\xff\"}")), terms(`{"clock": 5}`), terms(`{"clock":5}`), terms(`{"clock":6}`); a != 400 || b != 204 || c != 204 || d != 409 {
		t.Error("the terms, before the first decision:", a, b, c, d)
	}
	codes, honest, asked := []int{}, obs, [][]byte{}
	for i := 0; i < turns; i++ {
		if i == 2 && strings.Contains(t.Name(), "strange") { // the referee changes the position
			obs = bytes.Replace(honest, []byte(`"day":1`), []byte(strange), 1)
		}
		asked = append(asked, obs)
		w, start := httptest.NewRecorder(), time.Now()
		s.act(w, httptest.NewRequest("POST", "/act", bytes.NewReader(obs)))
		codes = append(codes, w.Code)
		if took := time.Since(start); took > ttl+10*time.Second {
			t.Errorf("a decision took %v", took)
		}
		if w.Code != 200 {
			break
		}
	}
	w, start := httptest.NewRecorder(), time.Now()
	s.finish(w, httptest.NewRequest("POST", "/finish", nil))
	if took := time.Since(start); took > 10*time.Second {
		t.Errorf("the transcript took %v", took)
	}
	var tx transcript.Transcript
	if err := json.Unmarshal(w.Body.Bytes(), &tx); err != nil {
		t.Fatal(err)
	}
	prev := make([]byte, 32)
	for i, e := range tx.Entries {
		head, err := transcript.Next(tx.Version, prev, i, sha256.Sum256(asked[i]), e)
		sig, _ := hex.DecodeString(e.Sig)
		if err != nil || !ed25519.Verify(pub, head[:], sig) {
			t.Fatalf("entry %d: %v", i, err)
		}
		prev = head[:]
	}
	final, _ := hex.DecodeString(tx.FinalSig)
	msg, sum, _, err := transcript.Final(&tx, prev)
	if err != nil || !ed25519.Verify(pub, msg, final) {
		t.Error("the transcript isn't signed:", err)
	}
	if string(sum.Terms) != `{"clock":5}` || terms(`{"clock":7}`) != 409 {
		t.Errorf("the terms are %s", sum.Terms)
	}
	// The position it gave no answer to is signed as it was sent.
	if u := sum.Unanswered; u != nil {
		if len(asked) != len(tx.Entries)+1 || u.Obs != fmt.Sprintf("%x", sha256.Sum256(asked[len(asked)-1])) {
			t.Error("the signed position isn't the one it was asked")
		}
		t.Logf("no answer: %s after %d + %d ms", u.Why, u.MS, u.APIMS)
	}
	last := ""
	if n := len(tx.Entries); n > 0 {
		last = fmt.Sprintf("; the last: %s in %d + %d ms", tx.Entries[n-1].Action, *tx.Entries[n-1].MS, *tx.Entries[n-1].APIMS)
	}
	t.Logf("/act answered %v; the transcript has %d decisions and ends with %q%s", codes, len(tx.Entries), tx.End, last)
	if !slices.Contains(strings.Split(want, " or "), tx.End) {
		t.Errorf("it ended with %q, not %q", tx.End, want)
	}
	if dead := s.bot.cmd.Process.Signal(syscall.Signal(0)); dead == nil {
		time.Sleep(2 * time.Second)
		if s.bot.cmd.Process.Signal(syscall.Signal(0)) == nil {
			t.Error("the bot is still running")
		}
	}
}

// The other bot may think for its whole hour in one turn. That must not end this seat, and the referee's /health counts too.
func TestIdle(t *testing.T) {
	if idleTTL < 80*time.Minute || gameTTL < 2*idleTTL {
		t.Errorf("idle after %v, and a launch of %v", idleTTL, gameTTL)
	}
}

func TestLogKeepsNames(t *testing.T) {
	inLoaderImage(t)
	was := sandboxStderr
	sandboxStderr = nil
	defer func() { sandboxStderr = was }()
	img := tarOf(startFile, entry{name: "secret-name/../x"}).Bytes()
	if _, err := startSandboxed(&img, nil); err == nil || strings.Contains(err.Error(), "secret") {
		t.Error(err)
	}
}
