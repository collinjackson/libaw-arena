//go:build linux

// The author's local check (`sealed/author check`): the bot in this package's own sandbox, asked and
// checked by the same code a sealed game uses (startSandboxed, ask, decisionTTL, envLines, ValidAction),
// against a small referee beside it (sealed/runner, `opponent`). It is a test file, so it is no part of
// the loader image (build-loader.sh leaves *_test.go out).
//
//	AUTHOR_BOT=/kit/bot AUTHOR_ENV=/kit/env AUTHOR_OPPONENT=/kit/opponent check.test -test.run '^TestAuthorCheck$'
//
// It runs inside the loader's image, as root, and prints one line, `CHECK {...}`, for each game.
package main

import (
	"bufio"
	"bytes"
	"encoding/json"
	"fmt"
	"io"
	"os"
	"os/exec"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/collinjackson/libaw-arena/sealed/transcript"
)

type tail struct {
	mu sync.Mutex
	b  []byte
}

func (t *tail) Write(p []byte) (int, error) {
	t.mu.Lock()
	defer t.mu.Unlock()
	t.b = append(t.b, p...)
	if n := len(t.b) - 4000; n > 0 {
		t.b = t.b[n:]
	}
	return len(p), nil
}

type gameReport struct {
	Game      string   `json:"game"`
	OK        bool     `json:"ok"`
	Problem   string   `json:"problem,omitempty"`
	Reply     string   `json:"reply,omitempty"`
	Said      string   `json:"said,omitempty"` // the end of what the bot wrote to stderr
	Sandbox   string   `json:"sandbox"`
	Decisions int      `json:"decisions"`
	Moves     int      `json:"moves"` // other than ending the turn
	FirstMS   int64    `json:"first_ms"`
	SlowestMS int64    `json:"slowest_ms"`
	BotMS     int64    `json:"bot_ms"` // its own time in all, as a transcript signs it
	Strikes   []string `json:"strikes,omitempty"`
	Won       bool     `json:"won"`
	Day       int      `json:"day"`
}

func TestAuthorCheck(t *testing.T) {
	bot := os.Getenv("AUTHOR_BOT")
	if bot == "" {
		t.Skip("run by sealed/author check")
	}
	bin, err := os.ReadFile(bot)
	if err != nil {
		t.Fatal(err)
	}
	var env []byte
	if f := os.Getenv("AUTHOR_ENV"); f != "" {
		if env, err = os.ReadFile(f); err != nil {
			t.Fatal(err)
		}
	}
	for _, g := range []struct {
		name string
		args []string
	}{{"moving first", []string{"--seat", "1"}}, {"moving second", []string{"--seat", "2"}}, {"in fog", []string{"--seat", "1", "--fog"}}} {
		r := authorGame(bin, env, g.args)
		r.Game = g.name
		b, _ := json.Marshal(r)
		fmt.Printf("CHECK %s\n", b)
		if !r.OK && g.name != "in fog" { // the season has none, so that one is only told
			t.FailNow()
		}
	}
}

func authorGame(bin, env []byte, args []string) (r gameReport) {
	said := &tail{}
	defer func() {
		said.mu.Lock()
		r.Said = strings.ToValidUTF8(string(said.b), "?")
		said.mu.Unlock()
	}()
	fail := func(f string, a ...any) gameReport {
		r.Problem = fmt.Sprintf(f, a...)
		return r
	}
	sandboxStderr = said
	bot, err := startSandboxed(&bin, envLines(env))
	if err != nil {
		return fail("the bot didn't start: %v", err)
	}
	defer bot.kill()
	r.Sandbox = bot.mode
	short := func(b []byte) string { return strings.ToValidUTF8(string(b[:min(len(b), 300)]), "?") }
	// A line it wasn't asked for would be taken as the answer to the next question.
	extra := func(wait time.Duration) bool {
		select {
		case l, ok := <-bot.out:
			if ok {
				r.Reply = short(l)
			}
			return ok
		case <-time.After(wait):
			return false
		}
	}
	if extra(2 * time.Second) {
		return fail("extra: the bot wrote a line to stdout before it was asked anything")
	}
	ref := exec.Command(os.Getenv("AUTHOR_OPPONENT"), args...)
	ref.Stderr = os.Stderr
	in, _ := ref.StdinPipe()
	out, _ := ref.StdoutPipe()
	if err := ref.Start(); err != nil {
		return fail("the check's own referee didn't start: %v", err)
	}
	defer func() { ref.Process.Kill(); ref.Wait() }()
	lines := bufio.NewReaderSize(out, 1<<20)
	for {
		line, err := lines.ReadBytes('\n')
		if err != nil {
			if err == io.EOF {
				return fail("the check's own referee stopped")
			}
			return fail("the check's own referee: %v", err)
		}
		line = bytes.TrimSpace(line)
		var m struct {
			Obs    string
			Strike string
			Day    int
			Reply  json.RawMessage
			Won    bool
			Result struct{ Day int }
		}
		if err := json.Unmarshal(line, &m); err != nil {
			return fail("the check's own referee: %v", err)
		}
		switch {
		case m.Strike != "":
			if len(r.Strikes) < 5 {
				r.Strikes = append(r.Strikes, fmt.Sprintf("day %d: %s: %s", m.Day, m.Strike, short(m.Reply)))
			}
		case m.Obs != "":
			start := time.Now()
			raw, spent, err := bot.timed(line, decisionTTL)
			ms := time.Since(start).Milliseconds()
			if err != nil {
				return fail("noreply: decision %d: %v", r.Decisions+1, err)
			}
			if r.Decisions == 0 {
				r.FirstMS = ms
			}
			r.SlowestMS = max(r.SlowestMS, ms)
			r.Decisions++
			r.BotMS += spent.bot.Milliseconds()
			action, err := transcript.ValidAction(raw)
			if err != nil {
				r.Reply = short(raw)
				return fail("schema: decision %d: %v", r.Decisions, err)
			}
			if bytes.Contains(action, []byte(`"error":"no answer in time"`)) { // arena-api's (runner/src/api.rs)
				return fail("slow: decision %d", r.Decisions)
			}
			if !bytes.Contains(action, []byte(`"type":"end_turn"`)) {
				r.Moves++
			}
			wait := 5 * time.Millisecond
			if r.Decisions < 20 {
				wait = 50 * time.Millisecond
			}
			if extra(wait) {
				return fail("extra: the bot wrote a second line after decision %d", r.Decisions)
			}
			if _, err := in.Write(append(action, '\n')); err != nil {
				return fail("the check's own referee: %v", err)
			}
		default:
			r.Day, r.Won = m.Result.Day, m.Won
			switch {
			case len(r.Strikes) > 0:
				return fail("strikes: a referee would refuse some of its replies")
			case r.Moves == 0:
				return fail("idle: the bot only ended its turns")
			}
			r.OK = true
			return r
		}
	}
}
