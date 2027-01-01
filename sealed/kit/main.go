// Command kit is `sealed/author`: it checks a bot as the loader would run it, seals it in its author's own
// Google Cloud project, and publishes new versions. README.md has the author's side of it.
//
// It adds nothing to the trust model. The key policy is owner-setup.sh's, the encryption is seal's, and
// the loader is rebuilt here and compared with LOADERS. It runs gcloud as the person signed in to it.
package main

import (
	"bufio"
	"compress/gzip"
	"crypto/sha256"
	"encoding/json"
	"flag"
	"fmt"
	"io"
	"net/http"
	"os"
	"os/exec"
	"os/signal"
	"path/filepath"
	"regexp"
	"strconv"
	"strings"
	"sync"
	"syscall"
	"time"
)

const usage = `To get your bot verified, seal it with this tool: it then runs on the arena's machines, and we can't read it.

sealed/author check BOT                 play three short games here, as the loader would run it
sealed/author seal NAME BOT             seal it (or a new version) in your Google Cloud project
sealed/author move NAME VERSION         let the arena's new loader run it too: the same version, bot and rating
sealed/author move NAME VERSION --done  then, once the arena has switched, stop the old loader
sealed/author retire NAME VERSION       stop an old version, once the new one plays

BOT is a container image, a folder with a Dockerfile, or a folder and --start. The bot runs as it is, in any
language, and finds Battle Lab's bot API at the address in BATTLE_LAB_BOT_URL.

  --start COMMAND  how a folder's bot starts, such as "node bot.js" or "python bot.py"
  --env FILE       KEY=VALUE lines to add to the bot's environment
  --operator ACCT  the service account of the arena's bot VMs, to seal: https://battlelab.tv/bots/new shows it
  --project ID     your Google Cloud project (the current one)
  --backup yes|no  keep the salt in your project's Secret Manager too (asks)
  --yes            don't ask to go on
  --arena-own-bot  only for a bot the arena itself wrote: seal or move it in the arena's own project
`

// Files that hold the bot or its environment as they are. They go however this ends: see tidy.
var (
	temps  []string
	tempMu sync.Mutex
)

func temporary(path string) string {
	tempMu.Lock()
	defer tempMu.Unlock()
	temps = append(temps, path)
	return path
}

// tempDir is a new folder that only this user can open.
func tempDir() string {
	t, err := os.MkdirTemp("", "arena")
	if err != nil {
		stop("%v", err)
	}
	return temporary(t)
}

// tidy removes every temporary file. It runs at the end, at a stop and at a signal: os.Exit skips defers.
func tidy() {
	tempMu.Lock()
	defer tempMu.Unlock()
	for _, t := range temps {
		if err := os.RemoveAll(t); err != nil {
			fmt.Fprintf(os.Stderr, "\nCouldn't remove %s, which may hold your bot. Remove it yourself: %v\n", t, err)
		}
	}
	temps = nil
}

func tidyOnSignal() {
	c := make(chan os.Signal, 1)
	signal.Notify(c, os.Interrupt, syscall.SIGTERM, syscall.SIGHUP)
	go func() {
		<-c
		tidy()
		fmt.Fprintln(os.Stderr, "\nStopped.")
		os.Exit(130)
	}()
}

// halfway is what an author should know of a version whose sealing stops in the middle.
var halfway string

// stop is a problem said plainly: what is wrong, and what to do.
func stop(f string, a ...any) {
	tidy()
	fmt.Fprintf(os.Stderr, "\nStopped: "+f+"\n%s", append(a, halfway)...)
	os.Exit(1)
}

// say, step and ask write to stderr: only the two blocks go to stdout, so a file of it holds nothing else.
func say(f string, a ...any) { fmt.Fprintf(os.Stderr, f+"\n", a...) }

var began = time.Now()

func step(f string, a ...any) {
	fmt.Fprintf(os.Stderr, "[%3.0fs] %s\n", time.Since(began).Seconds(), fmt.Sprintf(f, a...))
}

// command is how the author started this tool, for the commands it suggests.
func command() string {
	if c := os.Getenv("AUTHOR_CMD"); c != "" {
		return c
	}
	return "sealed/author"
}

type options struct {
	env, start, project, backup, operator string
	api, yes, done, own                   bool
}

func main() {
	tidyOnSignal()
	defer tidy()
	var o options
	f := flag.NewFlagSet("author", flag.ExitOnError)
	f.Usage = func() { fmt.Fprint(os.Stderr, usage) }
	f.StringVar(&o.env, "env", "", "")
	f.StringVar(&o.start, "start", "", "")
	f.StringVar(&o.project, "project", "", "")
	f.StringVar(&o.operator, "operator", os.Getenv("ARENA_OPERATOR"), "")
	f.StringVar(&o.backup, "backup", "", "")
	f.BoolVar(&o.yes, "yes", false, "")
	f.BoolVar(&o.done, "done", false, "")
	f.BoolVar(&o.own, "arena-own-bot", false, "")
	// Options may come before or after the names.
	var words []string
	for rest := os.Args[1:]; ; {
		f.Parse(rest)
		if rest = f.Args(); len(rest) == 0 {
			break
		}
		words, rest = append(words, rest[0]), rest[1:]
	}
	if o.backup != "" && o.backup != "yes" && o.backup != "no" {
		stop("--backup is yes or no.")
	}
	again := "" // the options that sealing needs too
	if o.start != "" {
		again += fmt.Sprintf(" --start %q", o.start)
	}
	if o.env != "" {
		again += " --env " + o.env
	}
	o.env = here(o.env)
	switch {
	case len(words) == 2 && words[0] == "check":
		machine()
		namespaces(words[1])
		check(prepare(words[1], o), o)
		say("\nYour bot is ready. To get it verified, seal it: it then runs on the arena's machines, and we can't read it.\n  %s seal NAME %s%s --project PROJECT --operator ACCOUNT\nPROJECT is your Google Cloud project; %s/new shows ACCOUNT.", command(), words[1], again, signup)
	case len(words) == 3 && words[0] == "pack": // only the file that would be sealed, for tests/images.py
		if err := os.WriteFile(here(words[2]), prepare(words[1], o), 0o644); err != nil {
			stop("%v", err)
		}
	case len(words) == 3 && words[0] == "seal":
		seal(words[1], words[2], o)
	case len(words) == 3 && words[0] == "move":
		move(words[1], words[2], o)
	case len(words) == 3 && words[0] == "retire":
		retire(words[1], words[2], o)
	default:
		fmt.Fprint(os.Stderr, usage)
		os.Exit(2)
	}
}

// here is a path as the author wrote it, from the folder they are in.
func here(p string) string {
	if p == "" || filepath.IsAbs(p) {
		return p
	}
	return filepath.Join(os.Getenv("AUTHOR_WD"), p)
}

func read(p string) []byte {
	b, err := os.ReadFile(p)
	if err != nil {
		stop("%v", err)
	}
	return b
}

var answers = bufio.NewReader(os.Stdin)

func ask(q string) string {
	fmt.Fprintf(os.Stderr, "%s ", q)
	s, err := answers.ReadString('\n')
	if err != nil && s == "" {
		fmt.Fprintln(os.Stderr)
		stop("nobody is there to answer. Add --yes (and --backup yes or no) to go on without questions.")
	}
	return strings.ToLower(strings.TrimSpace(s))
}

// ---------- the bot as one program ----------

// packedIn is the SHA-256 of the runner that holds the bot, if one does.
var packedIn string

func sum(b []byte) string { return fmt.Sprintf("sha256:%x", sha256.Sum256(b)) }

// prepare gives the one Linux program that is sealed, whatever the author's bot is.
func prepare(path string, o options) []byte {
	b := prepared(path, o)
	if n := compressed(b); n > maxSealed {
		stop("it's %d MB compressed, and a sealed bot may have %d MB. A smaller base helps (a -slim one), and so does leaving build tools out.", n>>20, maxSealed>>20)
	}
	return b
}

// The loader reads no larger bundle (maxBundle there); the rest is for the env file and the salt.
const maxSealed = 1<<30 - 1<<20

type counter int64

func (c *counter) Write(b []byte) (int, error) { *c += counter(len(b)); return len(b), nil }

// compressed is how large a bot is in its bundle: seal packs it the same way.
func compressed(b []byte) int64 {
	if len(b) < maxSealed-1<<20 {
		return int64(len(b)) // it can only be a little more
	}
	var n counter
	w := gzip.NewWriter(&n)
	w.Write(b)
	w.Close()
	return int64(n)
}

func prepared(path string, o options) []byte {
	if o.env != "" {
		checkEnv(read(o.env))
	}
	// A WebAssembly module or one Linux program is sealed as it is. Anything else becomes a container image.
	if !single(path) {
		return imageTar(imageOf(path, o))
	}
	path = here(path)
	packed := func(runner, kind, main string, files []file) []byte {
		r := theRunner(runner)
		packedIn = sum(r)
		b, err := pack(r, kind, main, files)
		if err != nil {
			stop("%v", err)
		}
		return b
	}
	b := read(path)
	if strings.HasPrefix(string(b), "\x00asm") {
		step("a WebAssembly module (%d KB), packed with the arena's sandbox", len(b)>>10)
		return packed("runner", "wasm", "bot.wasm", []file{{"bot.wasm", b}})
	}
	if why := program(b); why != "" {
		stop("%s can't be sealed as it is.\n%s", filepath.Base(path), why)
	}
	step("a Linux program (%d MB) that speaks `bot stdio`", len(b)>>20)
	return b
}

func single(path string) bool {
	st, err := os.Stat(here(path))
	return err == nil && !st.IsDir() && !strings.HasSuffix(path, ".py")
}

func checkEnv(b []byte) {
	for i, l := range strings.Split(string(b), "\n") {
		l = strings.TrimSpace(l)
		if l != "" && !strings.HasPrefix(l, "#") && !strings.Contains(l, "=") {
			stop("the env file's line %d isn't KEY=VALUE, and the loader would skip it.", i+1)
		}
	}
}

// theRunner is one of the programs a bot is packed in: RUNNERS pins it by its SHA-256.
func theRunner(name string) []byte {
	if dir := os.Getenv("ARENA_RUNNERS"); dir != "" {
		say("       (using your own build of %s from %s)", name, dir)
		return read(filepath.Join(dir, name))
	}
	for _, l := range strings.Split(string(read("RUNNERS")), "\n") {
		w := strings.Fields(l)
		if len(w) != 3 || w[0] != name {
			continue
		}
		at := filepath.Join("out", name)
		if b, err := os.ReadFile(at); err == nil && fmt.Sprintf("%x", sha256.Sum256(b)) == w[1] {
			return b
		}
		step("downloading %s", w[2])
		r, err := (&http.Client{Timeout: 10 * time.Minute}).Get(w[2])
		if err != nil {
			stop("%v", err)
		}
		defer r.Body.Close()
		b, err := io.ReadAll(io.LimitReader(r.Body, 512<<20))
		if err != nil || r.StatusCode != 200 {
			stop("%s: HTTP %d %v", w[2], r.StatusCode, err)
		}
		if got := fmt.Sprintf("%x", sha256.Sum256(b)); got != w[1] {
			stop("%s isn't the file RUNNERS names (its SHA-256 is %s). Don't use it, and tell us.", w[2], got)
		}
		os.WriteFile(at, b, 0o755)
		return b
	}
	stop("RUNNERS names no %s yet. Build it (sealed/build-runner.sh) and set ARENA_RUNNERS to the folder it prints.", name)
	return nil
}

// ---------- the check ----------

func quiet(name string, args ...string) (string, error) {
	b, err := exec.Command(name, args...).CombinedOutput()
	return strings.TrimSpace(string(b)), err
}

// machine checks that this computer can run the loader, before anything slow.
func machine() {
	if out, err := quiet("docker", "version", "--format", "{{.Server.Version}} {{.Server.Arch}}"); err != nil {
		stop("this needs Docker, running: it rebuilds the loader, so you needn't take our word for its digest, and runs your bot in it.\nGoogle Cloud Shell has it: https://shell.cloud.google.com\n%s", out)
	} else if !strings.HasSuffix(out, "amd64") {
		stop("the loader's sandbox runs only on an x86-64 machine, and Docker here is %s. Use Google Cloud Shell: https://shell.cloud.google.com", out)
	}
}

var usernsLimit = "/proc/sys/kernel/apparmor_restrict_unprivileged_userns"

// namespaces stops for a system that keeps the sandbox of a container image from starting: Ubuntu, by default.
func namespaces(path string) {
	if b, err := os.ReadFile(usernsLimit); err == nil && !single(path) && strings.TrimSpace(string(b)) != "0" {
		stop("this computer blocks the sandbox your bot would run in, as Ubuntu 23.10 and later do by default. Nothing is wrong with your bot. Use Google Cloud Shell: https://shell.cloud.google.com")
	}
}

// theLoader rebuilds the loader and returns its digest and its image, for the local check. The digest must be
// the newest one in LOADERS: a key is never released to one that differs from the source here.
func theLoader() (digest, image string) {
	want := ""
	for _, l := range strings.Split(string(read("LOADERS")), "\n") {
		if strings.HasPrefix(l, "sha256:") {
			want = strings.Fields(l)[0]
		}
	}
	image = "arena-loader:" + want[7:19]
	kept, _ := os.ReadFile("out/loader.digest")
	if _, err := quiet("docker", "image", "inspect", image); err == nil && string(kept) == want+" "+source() {
		return want, image
	}
	step("rebuilding the loader from its source (1 to 8 minutes, once)")
	cmd := exec.Command("./build-loader.sh", "local")
	var log strings.Builder
	cmd.Stderr = &log
	b, err := cmd.Output()
	if err != nil {
		s := log.String()
		stop("the loader didn't build:\n%s", s[max(0, len(s)-1500):])
	}
	if digest = strings.TrimSpace(string(b)); digest != want {
		stop("the loader built from this source is %s, and the approved one is %s.\nDon't seal anything: update your copy (git pull), and if they still differ, tell everyone.", digest, want)
	}
	out, err := quiet("docker", "load", "-i", "out/loader-release.oci.tar")
	m := regexp.MustCompile(`(?m)^Loaded image(?: ID)?: (\S+)$`).FindStringSubmatch(out)
	if err != nil || m == nil {
		stop("Docker couldn't load the loader it built: %s", out)
	}
	if out, err := quiet("docker", "tag", m[1], image); err != nil {
		stop("%s", out)
	}
	os.WriteFile("out/loader.digest", []byte(want+" "+source()), 0o644)
	return digest, image
}

// source is a hash of what the loader is built from.
func source() string {
	h := sha256.New()
	files := []string{"go.mod", "build-loader.sh", "loader/Dockerfile"}
	for _, g := range []string{"loader/*.go", "transcript/*.go"} {
		m, _ := filepath.Glob(g)
		files = append(files, m...)
	}
	for _, f := range files {
		if !strings.HasSuffix(f, "_test.go") {
			h.Write(read(f))
		}
	}
	return fmt.Sprintf("%x", h.Sum(nil))
}

type report struct {
	Game, Problem, Reply, Said, Sandbox string
	OK, Won                             bool
	Decisions, Moves, Day               int
	First                               int64 `json:"first_ms"`
	Slowest                             int64 `json:"slowest_ms"`
	Bot                                 int64 `json:"bot_ms"`
	Strikes                             []string
}

// check plays the bot in the rebuilt loader's own sandbox, on the season's machine size. It stops at a problem.
func check(bot []byte, o options) (digest string) {
	digest, image := theLoader()
	step("the loader is the approved one: %s", digest)
	// Only this user can open the folder. The container reads it as root.
	kit := tempDir()
	put := func(name string, b []byte, mode os.FileMode) {
		if err := os.WriteFile(filepath.Join(kit, name), b, mode); err != nil {
			stop("%v", err)
		}
	}
	put("bot", bot, 0o700)
	put("opponent", theRunner("opponent"), 0o700)
	env := []string{"-e", "AUTHOR_BOT=/kit/bot", "-e", "AUTHOR_OPPONENT=/kit/opponent"}
	if o.env != "" {
		put("env", read(o.env), 0o600)
		env = append(env, "-e", "AUTHOR_ENV=/kit/env")
	}
	build := exec.Command("go", "test", "-c", "-o", filepath.Join(kit, "check.test"), "./loader")
	build.Env = append(os.Environ(), "GOOS=linux", "GOARCH=amd64", "CGO_ENABLED=0")
	if out, err := build.CombinedOutput(); err != nil {
		stop("the check didn't build:\n%s", out)
	}
	step("playing three short games in the loader's sandbox (2 CPUs, 8 GB, no network)")
	// The rights a container has in Confidential Space: Docker's usual ones, and no filter or profile of its own.
	args := append([]string{"run", "--rm", "--network", "none", "--cpus", "2", "--memory", "8g", "--security-opt", "no-new-privileges", "--security-opt", "seccomp=unconfined",
		"--security-opt", "apparmor=unconfined", "-v", kit + ":/kit:ro", "--entrypoint", "/kit/check.test"}, env...)
	cmd := exec.Command("docker", append(args, image, "-test.run", "^TestAuthorCheck$", "-test.timeout", "60m")...)
	pipe, _ := cmd.StdoutPipe()
	var errs strings.Builder
	cmd.Stderr = &errs
	if err := cmd.Start(); err != nil {
		stop("%v", err)
	}
	games := 0
	var slowest, perDay int64
	for sc := scanner(pipe); sc.Scan(); {
		l, ok := strings.CutPrefix(sc.Text(), "CHECK ")
		if !ok {
			continue
		}
		var r report
		if err := json.Unmarshal([]byte(l), &r); err != nil {
			stop("%v", err)
		}
		if !r.OK && r.Game != "in fog" {
			cmd.Wait()
			stop("%s", explain(r))
		}
		games++
		if !r.OK {
			say("       warning: %s\n       The season has no fog, so your bot can be verified as it is.", explain(r))
			continue
		}
		slowest, perDay = max(slowest, r.Slowest), max(perDay, r.Bot/int64(max(r.Day, 1)))
		result := "lost or undecided"
		if r.Won {
			result = "won"
		}
		say("       %s: %d replies, slowest %.1f s (the first %.1f s), %.1f s of thinking in all (%.1f s a day), %s on day %d", r.Game, r.Decisions, float64(r.Slowest)/1000, float64(r.First)/1000, float64(r.Bot)/1000, float64(r.Bot)/1000/float64(max(r.Day, 1)), result, r.Day)
		if r.Sandbox != "namespaces+seccomp" && r.Sandbox != "image" {
			say("       note: Docker here refused the sandbox its own namespaces, so this check was a little looser than a real game")
		}
	}
	if err := cmd.Wait(); err != nil || games != 3 {
		stop("the check didn't finish: %v\n%s", err, errs.String())
	}
	if slowest > 100_000 {
		stop("a reply took %d s. In a rated game one over 120 s is a strike, and one over 150 s ends the game. Make it answer within a minute or so.", slowest/1000)
	}
	if perDay*30 > 60*60*1000 {
		say("       warning: at %.0f s a day it would pass the league's limit of 60 minutes in a game of 30 days, and lose. Let it think less.", float64(perDay)/1000)
	}
	step("the check passed. Its games last 12 days on a small map; a season's can last 30 on a bigger one, where a slow bot is slower")
	return digest
}

func scanner(r io.Reader) *bufio.Scanner {
	s := bufio.NewScanner(r)
	s.Buffer(nil, 1<<20)
	return s
}

func explain(r report) string {
	kind, detail, _ := strings.Cut(r.Problem, ": ")
	var s string
	switch kind {
	case "started":
		s = detail + "."
	case "extra":
		s = "it prints more than its answers: " + detail + ". The loader takes every line on stdout as the next answer, so print anything else to stderr."
	case "noreply":
		s = "it didn't answer (" + detail + "). It can write only to /tmp, and reach only the bot API, at the address in BATTLE_LAB_BOT_URL."
	case "slow":
		s = "it chose no action in 110 seconds (" + detail + "), and in a game its turn would end there. If it was waiting: it can reach only the bot API, at the address in BATTLE_LAB_BOT_URL."
	case "schema":
		s = "an answer isn't an action the loader accepts (" + detail + "). sealed/CONTRACT.md has the form."
	case "strikes":
		s = "it gives answers a referee would refuse, and each ends its turn:\n  " + strings.Join(r.Strikes, "\n  ")
	case "idle":
		s = "it made no move: it only ended its turns, or they ended without an answer. What it printed may say why. If it never reached the bot API, see that it reads the address from BATTLE_LAB_BOT_URL."
	default:
		s = r.Problem
	}
	s = "the bot failed the check, " + r.Game + ", after " + strconv.Itoa(r.Decisions) + " replies: " + s
	if r.Reply != "" {
		s += "\nIt wrote: " + r.Reply
	}
	if t := strings.TrimSpace(r.Said); t != "" {
		s += "\nThe end of what it printed:\n" + t
	}
	return s
}
