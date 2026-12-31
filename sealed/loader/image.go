//go:build linux

// A bot that is a container image, run as it is (sandbox.go runs one that is a single program).
//
// The bundle's `bot` is then a tar (sealed/kit makes it): first `start.json`, the command to run, and then the
// image's files under `root/`. The bot runs from a read-only copy of them in memory, and finds the arena's bot
// API at http://127.0.0.1:8080, as it finds Battle Lab's API when it isn't sealed.
//
// Everything runs in fresh user, network, PID, IPC, UTS and mount namespaces; there is no looser way to run an
// image, so if the container refuses one of them the game doesn't start. In them are three users, none of them a
// user of the container:
//
//   - "root" (0) only sets up: it mounts a tmpfs, makes it the whole file system (the container's own files, with
//     the token and the launcher's socket, are detached), unpacks the image there, makes it read-only, brings the
//     loopback up and starts the other two. Then it becomes user 1, with no capabilities, and serves HTTP;
//   - 1: that HTTP server, and beside it `arena-api`, the bot API itself (sealed/runner). They hold the pipes to
//     the loader. arena-api can open no socket;
//   - 1000: the bot. It has no capabilities, can't gain any, and can neither signal nor trace the other two.
//
// The network namespace holds a loopback and nothing else, so there is nowhere to send to but the API. The bot's
// system-call filter (botFilter) allows TCP over IPv4 and unnamed socket pairs, and no other sockets.
package main

import (
	"archive/tar"
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"os"
	"os/exec"
	"path"
	"path/filepath"
	"runtime"
	"strings"
	"sync"
	"syscall"
	"time"
	"unicode/utf8"
	"unsafe"
)

const (
	imageArg = "__image" // the sandbox's first process
	botArg   = "__bot"   // the last step before a program inside it
	apiAddr  = "127.0.0.1:8080"
	own      = "/.arena" // the arena's own two programs, in the image's root

	hostID         = 100000 // the first of three users that nothing else in the container is
	apiID          = 1
	imageBotID     = 1000
	rootMB         = 2048 // the image, unpacked
	rootFiles      = 300_000
	scratchMB      = 128 // /tmp, and /dev/shm
	scratchFiles   = 16_384
	botThreads     = 1024 // processes and threads together
	botFiles       = 4096 // open files of one process
	maxRequest     = 1 << 20
	maxConnections = 128
	setupTTL       = 3 * time.Minute
)

// begin is start.json: how to start the bot.
type begin struct {
	Cmd []string `json:"cmd"`
	Env []string `json:"env"` // the image's; the bundle's env file wins
	Dir string   `json:"dir"`
}

// isImage says whether a bundle's bot is an image: a tar whose first file is start.json.
func isImage(bin []byte) bool {
	return len(bin) > 512 && string(bin[257:262]) == "ustar" && string(bytes.TrimRight(bin[:100], "\x00")) == "start.json"
}

func startImage(bin []byte, env []string) (*sandboxed, error) {
	f, err := memfd(bin)
	if err != nil {
		return nil, fmt.Errorf("memfd: %w", err)
	}
	defer f.Close()
	if _, err := f.Seek(0, io.SeekStart); err != nil {
		return nil, err
	}
	saidR, saidW, err := os.Pipe()
	if err != nil {
		return nil, err
	}
	defer saidR.Close()
	cmd := exec.Command("/loader", append([]string{imageArg}, env...)...)
	cmd.Env = []string{}
	cmd.Dir = "/"
	cmd.ExtraFiles = []*os.File{f, saidW} // 3 and 4
	cmd.Stderr = sandboxStderr
	in, err := cmd.StdinPipe()
	if err != nil {
		return nil, err
	}
	out, err := cmd.StdoutPipe()
	if err != nil {
		return nil, err
	}
	ids := []syscall.SysProcIDMap{{ContainerID: 0, HostID: hostID, Size: 1}, {ContainerID: apiID, HostID: hostID + 1, Size: 1}, {ContainerID: imageBotID, HostID: hostID + 2, Size: 1}}
	cmd.SysProcAttr = &syscall.SysProcAttr{Setsid: true, Pdeathsig: syscall.SIGKILL, UidMappings: ids, GidMappings: ids, GidMappingsEnableSetgroups: true,
		Credential: &syscall.Credential{Uid: 0, Gid: 0},
		Cloneflags: syscall.CLONE_NEWUSER | syscall.CLONE_NEWNET | syscall.CLONE_NEWPID | syscall.CLONE_NEWIPC | syscall.CLONE_NEWUTS | syscall.CLONE_NEWNS}
	err = cmd.Start()
	saidW.Close()
	if err != nil {
		return nil, fmt.Errorf("the container refused the sandbox: %w", err)
	}
	// If the machine runs out of memory, the bot goes first, and the loader can still sign the game.
	if err := os.WriteFile(fmt.Sprintf("/proc/%d/oom_score_adj", cmd.Process.Pid), []byte("1000"), 0); err != nil {
		step("sandbox: oom_score_adj: %v", err)
	}
	saidR.SetReadDeadline(time.Now().Add(setupTTL))
	said, err := io.ReadAll(io.LimitReader(saidR, 4096))
	if err != nil || string(said) != "ok" {
		cmd.Process.Kill()
		cmd.Wait()
		return nil, fmt.Errorf("the sandbox didn't start: %s %v", said, err)
	}
	sb := &sandboxed{cmd: cmd, in: in, out: botLines(out), mode: "image"}
	go func() {
		err := cmd.Wait()
		step("sandbox: ended: %v", err)
	}()
	return sb, nil
}

// ---------- inside: setting up ----------

// imageChild is the sandbox's process 1.
func imageChild() {
	report := os.NewFile(4, "report")
	syscall.CloseOnExec(3)
	syscall.CloseOnExec(4)
	bot, helper, toAPI, fromAPI, l, err := setUp(os.Args[2:])
	if err != nil {
		fmt.Fprint(report, err)
		os.Exit(111)
	}
	go serveAPI(l, toAPI, fromAPI)
	report.WriteString("ok")
	report.Close()
	// As process 1 it also inherits what the bot's own programs leave behind.
	for {
		var ws syscall.WaitStatus
		pid, err := syscall.Wait4(-1, &ws, 0, nil)
		if err == syscall.EINTR {
			continue
		}
		if err != nil || pid == bot || pid == helper {
			who := "the bot's command"
			if pid == helper {
				who = "the bot API"
			}
			fmt.Fprintf(os.Stderr, "\nsandbox: %s ended (exit code %d, signal %d)\n", who, ws.ExitStatus(), ws.Signal())
			os.Exit(112) // and everything in this PID namespace with it
		}
	}
}

func setUp(env []string) (bot, helper int, toAPI, fromAPI *os.File, l net.Listener, err error) {
	fail := func(what string, e error) (int, int, *os.File, *os.File, net.Listener, error) {
		return 0, 0, nil, nil, nil, fmt.Errorf("%s: %w", what, e)
	}
	if os.Getpid() != 1 || os.Getuid() != 0 {
		return fail("start", errors.New("not in the namespaces"))
	}
	if err := files(); err != nil {
		return fail("files", err)
	}
	image := os.NewFile(3, "image")
	root, err := os.OpenRoot("/")
	if err != nil {
		return fail("root", err)
	}
	start, err := unpack(image, root)
	root.Close()
	image.Close()
	if err != nil {
		return fail("the image", err)
	}
	if err := system(); err != nil {
		return fail("the image", err)
	}
	const ro = syscall.MS_REMOUNT | syscall.MS_BIND | syscall.MS_RDONLY | syscall.MS_NOSUID | syscall.MS_NODEV
	if err := syscall.Mount("", "/", "", ro, ""); err != nil {
		return fail("make the root read-only", err)
	}
	for _, d := range []string{"/tmp", "/dev/shm"} {
		if err := syscall.Mount("tmpfs", d, "tmpfs", syscall.MS_NOSUID|syscall.MS_NODEV, fmt.Sprintf("size=%dm,nr_inodes=%d,mode=1777", scratchMB, scratchFiles)); err != nil {
			return fail(d, err)
		}
	}
	if err := loopback(); err != nil {
		return fail("loopback", err)
	}
	if l, err = net.Listen("tcp4", apiAddr); err != nil {
		return fail("listen", err)
	}

	toR, toW, err := os.Pipe()
	if err != nil {
		return fail("pipe", err)
	}
	fromR, fromW, err := os.Pipe()
	if err != nil {
		return fail("pipe", err)
	}
	null, err := os.OpenFile("/dev/null", os.O_RDWR, 0)
	if err != nil {
		return fail("/dev/null", err)
	}
	start1 := func(id int, args, env []string, files ...*os.File) (int, error) {
		p, err := os.StartProcess(own+"/loader", append([]string{"loader", botArg}, args...), &os.ProcAttr{Dir: "/", Env: env, Files: files,
			Sys: &syscall.SysProcAttr{Setsid: true, Credential: &syscall.Credential{Uid: uint32(id), Gid: uint32(id)}}})
		if err != nil {
			return 0, err
		}
		return p.Pid, nil
	}
	if helper, err = start1(apiID, []string{"api", "/", own + "/arena-api"}, nil, os.Stdin, os.Stdout, os.Stderr, toR, fromW); err != nil {
		return fail("the bot API", err)
	}
	for i := range start.Cmd {
		start.Cmd[i] = here(start.Cmd[i])
	}
	if bot, err = start1(imageBotID, append([]string{"bot", start.Dir}, start.Cmd...), environment(start.Env, env), null, os.Stderr, os.Stderr); err != nil {
		return fail("the bot", err)
	}
	for _, f := range []*os.File{toR, fromW, null, os.Stdin, os.Stdout} {
		f.Close()
	}
	// The rest of this process's life is serving HTTP, as user 1. Go changes every thread of the process.
	if err := syscall.Setgroups(nil); err != nil {
		return fail("setgroups", err)
	}
	if err := syscall.Setresgid(apiID, apiID, apiID); err != nil {
		return fail("setgid", err)
	}
	if err := syscall.Setresuid(apiID, apiID, apiID); err != nil {
		return fail("setuid", err)
	}
	if err := confine(botFilter(), true); err != nil {
		return fail("filter", err)
	}
	return bot, helper, toW, fromR, l, nil
}

// files makes a tmpfs the whole file system, with the few devices a program expects.
func files() error {
	const at = sandboxRoot
	if err := syscall.Mount("", "/", "", syscall.MS_REC|syscall.MS_PRIVATE, ""); err != nil {
		return fmt.Errorf("private mounts: %w", err)
	}
	if err := syscall.Mount("tmpfs", at, "tmpfs", syscall.MS_NOSUID|syscall.MS_NODEV, fmt.Sprintf("size=%dm,nr_inodes=%d,mode=755", rootMB, rootFiles)); err != nil {
		return fmt.Errorf("tmpfs: %w", err)
	}
	for _, d := range []string{own, "/dev/shm", "/tmp", "/proc", "/sys", "/run", "/.old"} {
		if err := os.MkdirAll(at+d, 0o755); err != nil {
			return err
		}
	}
	for from, to := range map[string]string{"/loader": own + "/loader", "/arena-api": own + "/arena-api"} {
		b, err := os.ReadFile(from)
		if err != nil {
			return err
		}
		if err := os.WriteFile(at+to, b, 0o555); err != nil {
			return err
		}
	}
	for _, d := range []string{"null", "zero", "full", "random", "urandom"} {
		if err := os.WriteFile(at+"/dev/"+d, nil, 0o666); err != nil {
			return err
		}
		if err := syscall.Mount("/dev/"+d, at+"/dev/"+d, "", syscall.MS_BIND, ""); err != nil {
			return fmt.Errorf("/dev/%s: %w", d, err)
		}
	}
	// A real /proc would be the container's. These copies are what programs read to size themselves.
	for _, f := range []string{"cpuinfo", "meminfo", "stat", "loadavg", "uptime", "version", "filesystems"} {
		b, err := os.ReadFile("/proc/" + f)
		if err != nil {
			continue
		}
		if err := os.WriteFile(at+"/proc/"+f, b, 0o444); err != nil {
			return err
		}
	}
	if err := syscall.PivotRoot(at, at+"/.old"); err != nil {
		return fmt.Errorf("pivot_root: %w", err)
	}
	if err := os.Chdir("/"); err != nil {
		return err
	}
	if err := syscall.Unmount("/.old", syscall.MNT_DETACH); err != nil {
		return fmt.Errorf("detach the container's files: %w", err)
	}
	if err := os.Remove("/.old"); err != nil {
		return err
	}
	for _, p := range []string{"/run/container_launcher", "/proc/self", "/sandbox", "/loader"} {
		if _, err := os.Lstat(p); err == nil {
			return fmt.Errorf("%s is visible", p)
		}
	}
	return nil
}

// ours are the folders the sandbox makes itself; the image's own are left out.
var ours = []string{".arena", ".old", "dev", "proc", "sys", "run", "tmp"}

// unpack writes the image's files under root, which refuses any path that leads out of it, also through a link.
// Only folders, plain files and links are taken. Nobody but the sandbox's root owns them, and no file is setuid.
func unpack(r io.Reader, root *os.Root) (b begin, err error) {
	tr := tar.NewReader(r)
	h, err := tr.Next()
	if err != nil || h.Name != "start.json" || h.Size > 1<<20 {
		return b, fmt.Errorf("no start.json (%v)", err)
	}
	raw, err := io.ReadAll(tr)
	if err != nil {
		return b, err
	}
	if err := json.Unmarshal(raw, &b); err != nil {
		return b, fmt.Errorf("start.json: %w", err)
	}
	if len(b.Cmd) == 0 {
		return b, errors.New("start.json has no command")
	}
	if b.Dir == "" {
		b.Dir = "/"
	}
	for n := 0; ; n++ {
		h, err := tr.Next()
		if err == io.EOF {
			return b, nil
		}
		if err != nil {
			return b, err
		}
		if n > rootFiles {
			return b, errors.New("too many files")
		}
		name, ok := inside(h.Name)
		if !ok {
			return b, fmt.Errorf("a path that isn't under root/: %q", h.Name)
		}
		if name == "." || skip(name) {
			continue
		}
		if err := put(root, name, h, tr); err != nil {
			return b, fmt.Errorf("%s: %w", h.Name, err)
		}
	}
}

// inside turns a tar name into a path in the image's root. It takes no other spelling than the plain one.
func inside(name string) (string, bool) {
	p, ok := strings.CutPrefix(name, "root/")
	p = strings.TrimSuffix(p, "/")
	if p == "" {
		return ".", ok
	}
	return p, ok && filepath.IsLocal(p) && path.Clean(p) == p && !strings.ContainsRune(p, 0)
}

func skip(name string) bool {
	top, _, _ := strings.Cut(name, "/")
	for _, o := range ours {
		if top == o {
			return true
		}
	}
	return false
}

func put(root *os.Root, name string, h *tar.Header, r io.Reader) error {
	if d := path.Dir(name); d != "." {
		if err := root.MkdirAll(d, 0o755); err != nil {
			return err
		}
	}
	switch h.Typeflag {
	case tar.TypeDir:
		return root.MkdirAll(name, 0o755)
	case tar.TypeReg:
		f, err := root.OpenFile(name, os.O_WRONLY|os.O_CREATE|os.O_EXCL, 0o644|os.FileMode(h.Mode)&0o111)
		if err != nil {
			return err
		}
		if _, err = io.Copy(f, r); err != nil {
			f.Close()
			return err
		}
		if h.Mode&0o111 != 0 {
			if err := f.Chmod(0o755); err != nil {
				f.Close()
				return err
			}
		}
		return f.Close()
	case tar.TypeSymlink: // it may point anywhere: there is nothing outside this root
		return root.Symlink(h.Linkname, name)
	case tar.TypeLink:
		to, ok := inside(h.Linkname)
		if !ok || skip(to) {
			return fmt.Errorf("a link to %q", h.Linkname)
		}
		return root.Link(to, name)
	}
	return fmt.Errorf("neither a file, a folder nor a link (type %q)", h.Typeflag)
}

// system writes the few files that a container's engine writes, and not its image.
func system() error {
	root, err := os.OpenRoot("/")
	if err != nil {
		return err
	}
	defer root.Close()
	write := func(name, text string, flag int) error {
		if err := root.MkdirAll("etc", 0o755); err != nil {
			return err
		}
		f, err := root.OpenFile(name, os.O_WRONLY|os.O_CREATE|flag, 0o644)
		if err != nil {
			return err
		}
		defer f.Close()
		_, err = f.WriteString(text)
		return err
	}
	for name, text := range map[string]string{"etc/hosts": "127.0.0.1 localhost\n", "etc/resolv.conf": "", "etc/hostname": "bot\n"} {
		root.Remove(name)
		if err := write(name, text, os.O_EXCL); err != nil {
			return err
		}
	}
	if _, err := root.Stat("etc/nsswitch.conf"); err != nil {
		if err := write("etc/nsswitch.conf", "hosts: files\n", 0); err != nil {
			return err
		}
	}
	users := ""
	if f, err := root.Open("etc/passwd"); err == nil {
		b, _ := io.ReadAll(io.LimitReader(f, 1<<20))
		f.Close()
		users = string(b)
	}
	if !strings.Contains(users, fmt.Sprintf(":%d:", imageBotID)) {
		if users != "" && !strings.HasSuffix(users, "\n") {
			users += "\n"
		}
		if err := write("etc/passwd", fmt.Sprintf("%sbot:x:%d:%d::/tmp:/bin/sh\n", users, imageBotID, imageBotID), os.O_TRUNC); err != nil {
			return err
		}
	}
	return syscall.Sethostname([]byte("bot"))
}

func loopback() error {
	fd, err := syscall.Socket(syscall.AF_INET, syscall.SOCK_DGRAM|syscall.SOCK_CLOEXEC, 0)
	if err != nil {
		return err
	}
	defer syscall.Close(fd)
	var r [40]byte // struct ifreq
	copy(r[:], "lo")
	*(*uint16)(unsafe.Pointer(&r[16])) = syscall.IFF_UP | syscall.IFF_RUNNING
	if _, _, e := syscall.Syscall(syscall.SYS_IOCTL, uintptr(fd), syscall.SIOCSIFFLAGS, uintptr(unsafe.Pointer(&r[0]))); e != 0 {
		return e
	}
	return nil
}

// here is the bot API's address in the sandbox. A bot reads the address from BATTLE_LAB_BOT_URL, as the API's own
// example does. Battle Lab's own address in another variable, or in the command, is changed to this one too.
func here(s string) string { return strings.ReplaceAll(s, "https://battlelab.tv", "http://"+apiAddr) }

// environment is what the bot sees: the image's variables, then the bundle's, and nothing from the machine.
func environment(image, bundle []string) []string {
	at, out := map[string]int{}, []string{}
	for _, l := range append(append([]string{"PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin", "HOME=/tmp", "HOSTNAME=bot"}, image...), append(bundle, "BATTLE_LAB_BOT_URL=http://"+apiAddr+"/playtest/api/bot/v1", "BATTLE_LAB_BOT_KEY=sealed")...) {
		l = here(l)
		k, _, ok := strings.Cut(l, "=")
		if !ok || k == "" || strings.ContainsRune(l, 0) {
			continue
		}
		if i, had := at[k]; had {
			out[i] = l
			continue
		}
		at[k] = len(out)
		out = append(out, l)
	}
	return out
}

// ---------- inside: the last step before a program ----------

// botChild (`loader __bot bot|api DIR COMMAND...`) is already its own user in the sandbox's files. It sets the
// limits and the filter, and becomes the command.
func botChild() {
	fail := func(f string, a ...any) {
		fmt.Fprintf(os.Stderr, "sandbox: "+f+"\n", a...)
		os.Exit(111)
	}
	if len(os.Args) < 5 || os.Getuid() == 0 || os.Geteuid() == 0 || os.Getppid() != 1 {
		fail("not in the sandbox")
	}
	kind, dir, cmd := os.Args[2], os.Args[3], os.Args[4:]
	runtime.LockOSThread() // the filter is for this thread, which becomes the program
	if err := os.Chdir(dir); err != nil {
		fail("%v", err)
	}
	const nproc = 6
	limits := map[int]uint64{syscall.RLIMIT_CORE: 0, syscall.RLIMIT_NOFILE: botFiles, nproc: botThreads, syscall.RLIMIT_FSIZE: scratchMB << 20}
	for what, n := range limits {
		if err := syscall.Setrlimit(what, &syscall.Rlimit{Cur: n, Max: n}); err != nil {
			fail("limit %d: %v", what, err)
		}
	}
	at, err := exec.LookPath(cmd[0])
	if err != nil {
		fail("%v", err)
	}
	f := botFilter()
	if kind != "bot" {
		f = filter() // the API's own program opens no socket at all
	}
	if err := confine(f, false); err != nil {
		fail("filter: %v", err)
	}
	fail("%s: %v", at, syscall.Exec(at, cmd, os.Environ()))
}

// confine sets no_new_privs and a system-call filter, for this thread or for every thread of the process.
func confine(f []syscall.SockFilter, all bool) error {
	const setNoNewPrivs, seccomp, setFilter, tsync = 38, 317, 1, 1
	runtime.LockOSThread() // both calls are for one thread
	defer runtime.UnlockOSThread()
	if _, _, e := syscall.RawSyscall6(syscall.SYS_PRCTL, setNoNewPrivs, 1, 0, 0, 0, 0); e != 0 {
		return fmt.Errorf("no_new_privs: %w", e)
	}
	flags := uintptr(0)
	if all {
		flags = tsync // which sets no_new_privs on the others too
	}
	prog := syscall.SockFprog{Len: uint16(len(f)), Filter: &f[0]}
	r, _, e := syscall.RawSyscall(seccomp, setFilter, flags, uintptr(unsafe.Pointer(&prog)))
	if e != 0 {
		return e
	}
	if r != 0 {
		return fmt.Errorf("thread %d refused the filter", r)
	}
	return nil
}

// ---------- inside: the bot API over HTTP ----------

// serveAPI answers every HTTP request with arena-api's answer: one JSON line to it and one back, by id.
func serveAPI(l net.Listener, to io.Writer, from io.Reader) {
	type answer struct {
		ID     int64           `json:"id"`
		Status int             `json:"status"`
		Body   json.RawMessage `json:"body"`
	}
	var mu sync.Mutex
	var last int64
	waiting := map[int64]chan answer{}
	go func() {
		d := json.NewDecoder(from)
		for {
			var a answer
			if d.Decode(&a) != nil {
				return // arena-api is gone, and process 1 ends everything
			}
			mu.Lock()
			c := waiting[a.ID]
			delete(waiting, a.ID)
			mu.Unlock()
			if c != nil {
				c <- a
			}
		}
	}()
	slots := make(chan struct{}, maxConnections)
	h := http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		slots <- struct{}{}
		defer func() { <-slots }()
		b, err := io.ReadAll(http.MaxBytesReader(w, r.Body, maxRequest))
		if err != nil {
			http.Error(w, `{"error":{"code":"BOT_BAD_REQUEST"}}`, http.StatusRequestEntityTooLarge)
			return
		}
		body := string(b)
		if !utf8.Valid(b) {
			body = "\x00" // JSON is UTF-8, so this gets the same refusal
		}
		c := make(chan answer, 1)
		mu.Lock()
		last++
		id := last
		waiting[id] = c
		line, _ := json.Marshal(map[string]any{"id": id, "method": r.Method, "path": r.URL.EscapedPath(), "body": body})
		_, err = to.Write(append(line, '\n'))
		mu.Unlock()
		if err != nil {
			http.Error(w, "the bot API ended", http.StatusBadGateway)
			return
		}
		a := <-c
		w.Header().Set("Content-Type", "application/json")
		w.Header().Set("Cache-Control", "no-store")
		w.WriteHeader(a.Status)
		w.Write(a.Body)
	})
	s := &http.Server{Handler: h, ReadHeaderTimeout: 30 * time.Second, MaxHeaderBytes: 64 << 10}
	s.Serve(l)
}
