// Command kit is `sealed/author`: it checks a bot as the loader would run it, seals it in its author's own
// Google Cloud project, and publishes new versions. README.md has the author's side of it.
//
// It adds nothing to the trust model. The key policy is owner-setup.sh's, the encryption is seal's, and
// the loader is rebuilt here and compared with LOADERS. It runs gcloud as the person signed in to it.
package main

import (
	"bufio"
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
	"slices"
	"strconv"
	"strings"
	"sync"
	"syscall"
	"time"
)

const usage = `sealed/author check BOT                 play three short games here, as the loader would run it
sealed/author seal NAME BOT             seal it (or a new version) in your Google Cloud project
sealed/author move NAME VERSION         let the arena's new loader run it too: the same version, bot and rating
sealed/author move NAME VERSION --done  then, once the arena has switched, stop the old loader
sealed/author retire NAME VERSION       stop an old version, once the new one plays

BOT is a WebAssembly module (.wasm), a Python file or folder that uses Battle Lab's bot API,
or a Linux x86-64 program.

  --env FILE       KEY=VALUE lines: the bot's whole environment
  --api            a Linux program that sends bot API requests on its stdout (README.md)
  --main FILE      a Python folder's file to start (bot.py, main.py or the only one)
  --operator ACCT  the service account of the arena's bot VMs, to seal: ask rulesdoc on Discord
  --project ID     your Google Cloud project (the current one)
  --backup yes|no  keep the salt in your project's Secret Manager too (asks)
  --yes            don't ask to go on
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

// stop is a problem said plainly: what is wrong, and what to do.
func stop(f string, a ...any) {
	tidy()
	fmt.Fprintf(os.Stderr, "\nStopped: "+f+"\n", a...)
	os.Exit(1)
}
func say(f string, a ...any) { fmt.Printf(f+"\n", a...) }

var began = time.Now()

func step(f string, a ...any) {
	fmt.Printf("[%3.0fs] %s\n", time.Since(began).Seconds(), fmt.Sprintf(f, a...))
}

type options struct {
	env, main, project, backup, operator string
	api, yes, done                       bool
}

func main() {
	tidyOnSignal()
	defer tidy()
	var o options
	f := flag.NewFlagSet("author", flag.ExitOnError)
	f.Usage = func() { fmt.Fprint(os.Stderr, usage) }
	f.StringVar(&o.env, "env", "", "")
	f.StringVar(&o.main, "main", "", "")
	f.StringVar(&o.project, "project", "", "")
	f.StringVar(&o.operator, "operator", os.Getenv("ARENA_OPERATOR"), "")
	f.StringVar(&o.backup, "backup", "", "")
	f.BoolVar(&o.api, "api", false, "")
	f.BoolVar(&o.yes, "yes", false, "")
	f.BoolVar(&o.done, "done", false, "")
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
	here := func(p string) string {
		if p == "" || filepath.IsAbs(p) {
			return p
		}
		return filepath.Join(os.Getenv("AUTHOR_WD"), p)
	}
	again := "" // the options that sealing needs too
	if o.api {
		again += " --api"
	}
	if o.main != "" {
		again += " --main " + o.main
	}
	if o.env != "" {
		again += " --env " + o.env
	}
	o.env = here(o.env)
	switch {
	case len(words) == 2 && words[0] == "check":
		machine()
		check(prepare(here(words[1]), o), o)
		say("\nReady to seal: sealed/author seal NAME %s%s", words[1], again)
	case len(words) == 3 && words[0] == "seal":
		seal(words[1], here(words[2]), o)
	case len(words) == 3 && words[0] == "move":
		move(words[1], words[2], o)
	case len(words) == 3 && words[0] == "retire":
		retire(words[1], words[2], o)
	default:
		fmt.Fprint(os.Stderr, usage)
		os.Exit(2)
	}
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
	fmt.Printf("%s ", q)
	s, err := answers.ReadString('\n')
	if err != nil && s == "" {
		fmt.Println()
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
	st, err := os.Stat(path)
	if err != nil {
		stop("%v", err)
	}
	if o.env != "" {
		checkEnv(read(o.env))
	}
	packed := func(runner, kind, main string, files []file) []byte {
		r := theRunner(runner)
		packedIn = sum(r)
		b, err := pack(r, kind, main, files)
		if err != nil {
			stop("%v", err)
		}
		return b
	}
	if st.IsDir() || strings.HasSuffix(path, ".py") {
		files, main := python(path, st.IsDir(), o.main)
		step("a Python bot: %s and %d more files, packed with Python 3.13", main, len(files)-1)
		return packed("python-runner", "python", main, files)
	}
	b := read(path)
	if strings.HasPrefix(string(b), "\x00asm") {
		step("a WebAssembly module (%d KB), packed with the arena's sandbox", len(b)>>10)
		return packed("runner", "wasm", "bot.wasm", []file{{"bot.wasm", b}})
	}
	if why := program(b); why != "" {
		stop("%s can't be sealed as it is.\n%s", filepath.Base(path), why)
	}
	if o.api {
		step("a Linux program (%d MB) that uses the bot API, packed with the arena's API", len(b)>>20)
		return packed("runner", "api", "bot", []file{{"bot", b}})
	}
	step("a Linux program (%d MB) that speaks `bot stdio`", len(b)>>20)
	return b
}

func checkEnv(b []byte) {
	for i, l := range strings.Split(string(b), "\n") {
		l = strings.TrimSpace(l)
		if l != "" && !strings.HasPrefix(l, "#") && !strings.Contains(l, "=") {
			stop("the env file's line %d isn't KEY=VALUE, and the loader would skip it.", i+1)
		}
	}
}

func python(path string, dir bool, main string) ([]file, string) {
	if !dir {
		return []file{{filepath.Base(path), read(path)}}, filepath.Base(path)
	}
	files, left, err := folder(path)
	if err != nil {
		stop("%v", err)
	}
	if len(left) > 0 {
		say("       left out of the bot: %s", strings.Join(left, ", "))
	}
	has := func(n string) bool { return slices.ContainsFunc(files, func(f file) bool { return f.name == n }) }
	if main == "" {
		var top []string
		for _, f := range files {
			if strings.HasSuffix(f.name, ".py") && !strings.Contains(f.name, "/") {
				top = append(top, f.name)
			}
		}
		switch {
		case has("bot.py"):
			main = "bot.py"
		case has("main.py"):
			main = "main.py"
		case len(top) == 1:
			main = top[0]
		default:
			stop("which file starts the bot? Say it with --main FILE.")
		}
	}
	if !has(main) {
		stop("the folder has no %s.", main)
	}
	if has("requirements.txt") && !slices.ContainsFunc(files, func(f file) bool { return strings.HasPrefix(f.name, "site-packages/") }) {
		step("installing requirements.txt beside the bot")
		t := tempDir()
		out, err := exec.Command("python3", "-m", "pip", "install", "-q", "--disable-pip-version-check", "--no-compile", "--only-binary", ":all:",
			"--python-version", "3.13", "--platform", "any", "--target", t, "-r", filepath.Join(path, "requirements.txt")).CombinedOutput()
		if err != nil {
			stop("pip couldn't install requirements.txt for a sealed bot, which can use only packages written in Python alone (no numpy or torch):\n%s", out)
		}
		more, _, err := folder(t)
		if err != nil {
			stop("%v", err)
		}
		for _, f := range more {
			files = append(files, file{"site-packages/" + f.name, f.data})
		}
	}
	for _, f := range files {
		if strings.HasSuffix(f.name, ".so") || strings.HasSuffix(f.name, ".pyd") {
			stop("%s is compiled code. A sealed Python bot can use only packages written in Python alone (README.md, \"What a Python bot can't do\").", f.name)
		}
	}
	return files, main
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
	if isPython(bot) {
		imports(kit, image)
	}
	build := exec.Command("go", "test", "-c", "-o", filepath.Join(kit, "check.test"), "./loader")
	build.Env = append(os.Environ(), "GOOS=linux", "GOARCH=amd64", "CGO_ENABLED=0")
	if out, err := build.CombinedOutput(); err != nil {
		stop("the check didn't build:\n%s", out)
	}
	step("playing three short games in the loader's sandbox (2 CPUs, 8 GB, no network)")
	// The two options let the sandbox make its own namespaces, as it can in Confidential Space.
	args := append([]string{"run", "--rm", "--network", "none", "--cpus", "2", "--memory", "8g", "--cap-add", "SYS_ADMIN", "--security-opt", "seccomp=unconfined",
		"--security-opt", "apparmor=unconfined", "-v", kit + ":/kit:ro", "--entrypoint", "/kit/check.test"}, env...)
	cmd := exec.Command("docker", append(args, image, "-test.run", "^TestAuthorCheck$", "-test.timeout", "60m")...)
	pipe, _ := cmd.StdoutPipe()
	var errs strings.Builder
	cmd.Stderr = &errs
	if err := cmd.Start(); err != nil {
		stop("%v", err)
	}
	games := 0
	var slowest int64
	for sc := scanner(pipe); sc.Scan(); {
		l, ok := strings.CutPrefix(sc.Text(), "CHECK ")
		if !ok {
			continue
		}
		var r report
		if err := json.Unmarshal([]byte(l), &r); err != nil {
			stop("%v", err)
		}
		if !r.OK {
			cmd.Wait()
			stop("%s", explain(r))
		}
		games++
		slowest = max(slowest, r.Slowest)
		result := "lost or undecided"
		if r.Won {
			result = "won"
		}
		say("       %s: %d replies, slowest %.1f s (the first %.1f s), %s on day %d", r.Game, r.Decisions, float64(r.Slowest)/1000, float64(r.First)/1000, result, r.Day)
		if r.Sandbox != "namespaces+seccomp" {
			say("       note: Docker here refused the sandbox its own namespaces, so this check was a little looser than a real game")
		}
	}
	if err := cmd.Wait(); err != nil || games != 3 {
		stop("the check didn't finish: %v\n%s", err, errs.String())
	}
	if slowest > 100_000 {
		stop("a reply took %d s. In a rated game one over 120 s is a strike, and one over 150 s ends the game. Make it answer within a minute or so.", slowest/1000)
	}
	step("the check passed. Its games last 12 days on a small map; a season's can last 30 on a bigger one, where a slow bot is slower")
	return digest
}

// imports asks the packed Python bot, in the loader's image, which of its imports can't work.
func imports(kit, image string) {
	out, err := exec.Command("docker", "run", "--rm", "--network", "none", "-v", kit+":/kit:ro", "--entrypoint", "/kit/bot", image, "imports").Output()
	if err != nil {
		stop("Python couldn't read the bot's files: %v\n%s", err, out)
	}
	bad := 0
	for _, l := range strings.Split(strings.TrimSpace(string(out)), "\n") {
		var m struct {
			File, Name, Problem string
			Line                int
			Optional            bool
		}
		if json.Unmarshal([]byte(l), &m) != nil {
			continue
		}
		if m.Optional {
			say("       note: %s, line %d: %s", m.File, m.Line, m.Problem)
			continue
		}
		bad++
		fmt.Fprintf(os.Stderr, "\n%s, line %d: %s\n", m.File, m.Line, m.Problem)
	}
	if bad > 0 {
		stop("the bot can't run sealed with %d of its lines as they are (above).", bad)
	}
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
	case "extra":
		s = "it prints more than its answers: " + detail + ". The loader takes every line on stdout as the next answer, so print anything else to stderr."
	case "noreply":
		s = "it didn't answer (" + detail + "). If it needs a file, the network or another program: the sandbox has none."
	case "schema":
		s = "an answer isn't an action the loader accepts (" + detail + "). sealed/CONTRACT.md has the form."
	case "strikes":
		s = "it gives answers a referee would refuse, and each ends its turn:\n  " + strings.Join(r.Strikes, "\n  ")
	case "idle":
		s = "it only ended its turns."
	default:
		s = r.Problem
	}
	s = "the bot failed the check, " + r.Game + ", after " + strconv.Itoa(r.Decisions) + " replies: " + s
	if r.Reply != "" {
		s += "\nIt wrote: " + r.Reply
	}
	if t := strings.TrimSpace(r.Said); t != "" {
		s += "\nThe end of its stderr:\n" + t
	}
	return s
}
