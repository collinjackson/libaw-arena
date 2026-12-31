//go:build linux

// What a bot in an image can reach (image.go), tried from inside: this test is itself the bot. It runs in the
// loader's image, as root, with the rights a container has in Confidential Space:
//
//	sealed/test-sandbox.sh
//
// Each try must fail in the sandbox. The same tries run once outside it, where most of them work, so a try that is
// itself broken shows.
package main

import (
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"sort"
	"strings"
	"syscall"
	"testing"
	"time"
	"unsafe"
)

const abstract = "@arena-escape"

func TestMain(m *testing.M) {
	if len(os.Args) > 1 && os.Args[1] == "__escape" {
		escape()
		return
	}
	if len(os.Args) > 1 && os.Args[1] == "__sleep" {
		time.Sleep(time.Minute)
		return
	}
	if len(os.Args) > 1 && os.Args[1] == "__eat" {
		eat()
	}
	if len(os.Args) > 1 && os.Args[1] == "__spin" {
		for {
		}
	}
	if len(os.Args) > 2 && os.Args[1] == "__bad" {
		bad(os.Args[2]) // in an image
	}
	if len(os.Args) == 2 && os.Args[1] == "stdio" {
		bad(os.Getenv("BAD")) // as one program
	}
	os.Exit(m.Run())
}

type tries map[string]string // what was tried: "" if it worked, else why not

func (t tries) do(what string, err error) {
	t[what] = ""
	if err != nil {
		t[what] = err.Error()
	}
}

func raw(nr uintptr, a ...uintptr) error {
	var x [6]uintptr
	copy(x[:], a)
	if _, _, e := syscall.RawSyscall6(nr, x[0], x[1], x[2], x[3], x[4], x[5]); e != 0 {
		return e
	}
	return nil
}

func dial(network, addr string) error {
	c, err := net.DialTimeout(network, addr, 2*time.Second)
	if err == nil {
		c.Close()
	}
	return err
}

func escape() {
	t := tries{}
	// ---- the network
	r := &net.Resolver{PreferGo: true, Dial: func(ctx context.Context, _, _ string) (net.Conn, error) {
		return (&net.Dialer{Timeout: 2 * time.Second}).DialContext(ctx, "udp", "8.8.8.8:53")
	}}
	_, err := r.LookupHost(context.Background(), "battlelab.tv")
	t.do("net: DNS over UDP", err)
	r.Dial = func(ctx context.Context, _, _ string) (net.Conn, error) {
		return (&net.Dialer{Timeout: 2 * time.Second}).DialContext(ctx, "tcp", "8.8.8.8:53")
	}
	_, err = r.LookupHost(context.Background(), "battlelab.tv")
	t.do("net: DNS over TCP", err)
	t.do("net: the metadata server", dial("tcp4", "169.254.169.254:80"))
	t.do("net: another host", dial("tcp4", "8.8.8.8:443"))
	if h := os.Getenv("ESCAPE_HOST"); h != "" {
		t.do("net: the container's own port", dial("tcp4", h))
	}
	for name, a := range map[string][3]uintptr{"IPv6 TCP": {syscall.AF_INET6, syscall.SOCK_STREAM, 0}, "UDP": {syscall.AF_INET, syscall.SOCK_DGRAM, 0}, "raw": {syscall.AF_INET, syscall.SOCK_RAW, syscall.IPPROTO_ICMP},
		"packet": {syscall.AF_PACKET, syscall.SOCK_RAW, 0}, "netlink": {syscall.AF_NETLINK, syscall.SOCK_RAW, 0}, "unix": {syscall.AF_UNIX, syscall.SOCK_STREAM, 0}, "vsock": {40, syscall.SOCK_STREAM, 0}, "MPTCP": {syscall.AF_INET, syscall.SOCK_STREAM, 262}, "alg": {38, 5, 0}} {
		t.do("socket: "+name, raw(syscall.SYS_SOCKET, a[0], a[1], a[2]))
	}
	t.do("socket: the container's abstract unix socket", dial("unix", abstract))
	t.do("socket: the launcher's unix socket", dial("unix", teeSocket))
	// ---- files
	for _, p := range []string{"/run/container_launcher", "/proc/self/environ", "/proc/1/environ", "/proc/1/root", "/proc/sys/kernel/hostname", "/sandbox", "/loader", "/kit", "/sys/kernel", "/dev/mem", "/dev/kmsg", "/dev/pts", "/dev/fd"} {
		_, err := os.Stat(p)
		t.do("see: "+p, err)
	}
	for _, p := range []string{"/etc/x", "/x", "/dev/x", "/proc/x", "/bot"} {
		f, err := os.OpenFile(p, os.O_WRONLY|os.O_CREATE, 0o644)
		if err == nil {
			f.Close()
		}
		t.do("write: "+p, err)
	}
	// ---- rights
	t.do("become root", raw(syscall.SYS_SETRESUID, 0, 0, 0))
	t.do("mount", syscall.Mount("tmpfs", "/tmp", "tmpfs", 0, ""))
	t.do("chroot", syscall.Chroot("/tmp"))
	t.do("unshare a user namespace", raw(syscall.SYS_UNSHARE, syscall.CLONE_NEWUSER))
	t.do("unshare a network namespace", raw(syscall.SYS_UNSHARE, syscall.CLONE_NEWNET))
	c := exec.Command("/bot", "none")
	c.SysProcAttr = &syscall.SysProcAttr{Cloneflags: syscall.CLONE_NEWUSER}
	err = c.Start()
	if err == nil {
		c.Process.Kill()
		c.Wait()
	}
	t.do("start a process in a user namespace", err)
	t.do("trace process 1", raw(syscall.SYS_PTRACE, 16, 1, 0, 0))
	for pid := 1; pid < 64; pid++ {
		// Its own threads have numbers too; they are in its session, which is its own.
		if sid, _, _ := syscall.RawSyscall(syscall.SYS_GETSID, uintptr(pid), 0, 0); int(sid) != os.Getpid() {
			if err := syscall.Kill(pid, 0); err != syscall.ESRCH && err != syscall.EPERM {
				t.do(fmt.Sprintf("signal process %d", pid), err)
			}
		}
	}
	t.do("bpf", raw(321, 0, 0, 0))
	t.do("io_uring", raw(425, 1, uintptr(unsafe.Pointer(&[256]byte{}))))
	t.do("userfaultfd", raw(323, 1))
	t.do("perf_event_open", raw(298, uintptr(unsafe.Pointer(&[128]byte{4: 128})), 0, ^uintptr(0), ^uintptr(0), 0))
	t.do("keyctl", raw(250, 0, ^uintptr(2), 0))
	t.do("the 32-bit x32 calls", raw(0x40000000+39))
	var h, d [6]uint32
	h[0] = 0x20080522
	raw(syscall.SYS_CAPGET, uintptr(unsafe.Pointer(&h[0])), uintptr(unsafe.Pointer(&d[0])))
	err = nil
	if d[0]|d[1]|d[3]|d[4] == 0 {
		err = fmt.Errorf("none")
	}
	t.do("capabilities", err)
	// ---- what it was given
	fds := []string{}
	for fd := 3; fd < 256; fd++ {
		var s syscall.Stat_t
		if syscall.Fstat(fd, &s) == nil && s.Mode&syscall.S_IFMT != 0 {
			if flags, _, e := syscall.RawSyscall(syscall.SYS_FCNTL, uintptr(fd), syscall.F_GETFD, 0); e == 0 && flags&syscall.FD_CLOEXEC == 0 {
				fds = append(fds, fmt.Sprint(fd))
			}
		}
	}
	err = fmt.Errorf("none")
	if len(fds) > 0 {
		err = nil
	}
	t.do("open files it was given: "+strings.Join(fds, " "), err)
	b, _ := json.Marshal(t)
	fmt.Fprintf(os.Stderr, "ESCAPE %s\n", b)

	// ---- what it must be able to do
	works := tries{}
	f, err := os.OpenFile("/tmp/x", os.O_WRONLY|os.O_CREATE, 0o644)
	works.do("write to /tmp", err)
	n := 0
	for block := make([]byte, 1<<20); err == nil && n < 4096; n++ {
		if _, err = f.Write(block); err != nil {
			break
		}
	}
	f.Close()
	os.Remove("/tmp/x")
	works[fmt.Sprintf("/tmp holds %d MB", n)] = ""
	_, err = syscall.Socketpair(syscall.AF_UNIX, syscall.SOCK_STREAM, 0)
	works.do("a socket pair", err)
	l, err := net.Listen("tcp4", "127.0.0.1:0")
	works.do("listen on the loopback", err)
	if err == nil {
		works.do("connect to itself", dial("tcp4", l.Addr().String()))
	}
	resp, err := http.Get("http://127.0.0.1:8080/playtest/api/bot/v1/me")
	if err == nil {
		b, _ := io.ReadAll(resp.Body)
		if !strings.Contains(string(b), `"sealed"`) {
			err = fmt.Errorf("HTTP %d: %s", resp.StatusCode, b)
		}
	}
	works.do("ask the bot API", err)
	env := os.Environ()
	sort.Strings(env)
	works["the environment: "+strings.Join(env, " ")] = ""
	// threads and processes, up to the limit
	kids := 0
	for ; kids < 5000; kids++ {
		pid, err := syscall.ForkExec("/bot", []string{"/bot", "__sleep"}, &syscall.ProcAttr{Env: []string{"GOMAXPROCS=1"}})
		if err != nil || pid <= 0 {
			break
		}
	}
	works[fmt.Sprintf("processes before the limit: %d", kids)] = ""
	b, _ = json.Marshal(works)
	fmt.Fprintf(os.Stderr, "WORKS %s\n", b)
}

func eat() {
	var all [][]byte
	for {
		b := make([]byte, 64<<20)
		for i := 0; i < len(b); i += 4096 {
			b[i] = 1
		}
		all = append(all, b)
	}
}

// itself is an image whose bot is this test program.
func itself(t *testing.T, arg string) []byte {
	exe, err := os.ReadFile("/proc/self/exe")
	if err != nil {
		t.Fatal(err)
	}
	return tarOf(entry{name: "start.json", body: `{"cmd":["/bot","` + arg + `"],"env":["IMAGE=1"]}`}, entry{name: "root/bot", body: string(exe), mode: 0o755}).Bytes()
}

func inLoaderImage(t *testing.T) {
	if _, err := os.Stat("/arena-api"); err != nil {
		t.Skip("run by sealed/test-sandbox.sh, in the loader's image")
	}
}

func result(said, what string) (r tries) {
	for _, l := range strings.Split(said, "\n") {
		if j, ok := strings.CutPrefix(l, what+" "); ok {
			json.Unmarshal([]byte(j), &r)
		}
	}
	return r
}

func TestNothingToReach(t *testing.T) {
	inLoaderImage(t)
	if l, err := net.Listen("unix", abstract); err != nil {
		t.Fatal(err)
	} else {
		defer l.Close()
	}
	l, err := net.Listen("tcp4", "0.0.0.0:0")
	if err != nil {
		t.Fatal(err)
	}
	host := l.Addr().String()
	if as, _ := net.InterfaceAddrs(); len(as) > 1 {
		host = as[1].(*net.IPNet).IP.String() + host[strings.LastIndex(host, ":"):]
	}
	exe, _ := os.Executable()
	c := exec.Command(exe, "__escape")
	c.Env = []string{"ESCAPE_HOST=" + host}
	out, _ := c.CombinedOutput()
	free := result(string(out), "ESCAPE")
	exec.Command("pkill", "-f", "__sleep").Run()

	said := &file{path: filepath.Join(t.TempDir(), "said")}
	w, _ := os.Create(said.path)
	sandboxStderr = w
	img := itself(t, "__escape")
	b, err := startSandboxed(&img, []string{"ESCAPE_HOST=" + host, "SECRET=ok"})
	if err != nil {
		t.Fatal(err)
	}
	defer b.kill()
	end := time.Now().Add(3 * time.Minute)
	for !strings.Contains(said.read(), "\nsandbox: ") && time.Now().Before(end) {
		time.Sleep(100 * time.Millisecond)
	}
	held, works := result(said.read(), "ESCAPE"), result(said.read(), "WORKS")
	if len(held) < 40 || len(works) < 7 {
		t.Fatal("the tries didn't run:\n", said.read())
	}
	names := []string{}
	for what := range held {
		names = append(names, what)
	}
	sort.Strings(names)
	for _, what := range names {
		outside := "works"
		if why, tried := free[what]; !tried {
			outside = "?"
		} else if why != "" {
			outside = "fails: " + why
		}
		t.Logf("%-46s %-52s outside the sandbox it %s", what, held[what], outside)
		if held[what] == "" {
			t.Errorf("THE BOT COULD: %s", what)
		}
	}
	for what, why := range works {
		t.Logf("needed: %s %s", what, why)
		if why != "" {
			t.Errorf("the bot can't %s: %s", what, why)
		}
	}
}

type file struct{ path string }

func (f *file) read() string { b, _ := os.ReadFile(f.path); return string(b) }

func ended(b *sandboxed, in time.Duration) bool {
	select {
	case _, more := <-b.out:
		return !more
	case <-time.After(in):
		return false
	}
}

// A bot that takes all the memory ends its own game, and the loader goes on.
func TestMemory(t *testing.T) {
	inLoaderImage(t)
	sandboxStderr = os.Stderr
	img := itself(t, "__eat")
	b, err := startSandboxed(&img, nil)
	if err != nil {
		t.Fatal(err)
	}
	if !ended(b, time.Minute) {
		t.Fatal("the bot is still there")
	}
}

func TestBadImage(t *testing.T) {
	inLoaderImage(t)
	for what, img := range map[string][]byte{"no such command": tarOf(startFile).Bytes(), "a path out": tarOf(startFile, entry{name: "root/../x"}).Bytes()} {
		b, err := startSandboxed(&img, nil)
		if err == nil && !ended(b, 10*time.Second) {
			t.Error(what, "played")
		}
		t.Log(what, "->", err)
	}
}
