//go:build linux

// The bot's sandbox. The loader holds the attestation token, the launcher socket and the network;
// the bot gets none of them. It runs:
//
//   - as its own unprivileged user (65534), with no capabilities and no_new_privs;
//   - chrooted to /sandbox, a read-only copy of the image's runtime base (the C runtime the bot
//     links against) with no /proc, no /run/container_launcher (so no token file and no launcher
//     socket), no /dev and nothing writable;
//   - in fresh user, network (loopback only, down), PID, IPC, UTS and mount namespaces when the
//     container allows them ("namespaces+seccomp"), else without ("seccomp");
//   - always under a seccomp filter that refuses socket(), socketpair(), connect(), bind() and the
//     rest of the network calls, io_uring, ptrace and process_vm_*, mount, chroot, unshare/setns
//     and namespace flags to clone, bpf, perf_event_open, keyctl, module loading and the like. So
//     even with the container's network namespace it cannot open a connection, to the metadata
//     server or anywhere else;
//   - with stdin and stdout pipes to the loader as its only channel (stderr goes to /dev/null),
//     and the bundle's env file as its whole environment.
//
// Start-up is two stages: the loader re-executes itself (/sandbox/loader, the same public binary)
// as the sandbox's first process, which locks down and then execveat()s the bot from the inherited
// memfd. The bot binary never touches a disk.
package main

import (
	"bufio"
	"encoding/json"
	"fmt"
	"io"
	"log"
	"os"
	"os/exec"
	"runtime"
	"runtime/debug"
	"strings"
	"syscall"
	"time"
	"unsafe"
)

const (
	sandboxArg  = "__sandbox"
	sandboxRoot = "/sandbox"
	botID       = 65534
)

// sandboxStderr is the sandbox's stderr: nil (/dev/null), except in selftest.
var sandboxStderr io.Writer

type sandboxed struct {
	cmd  *exec.Cmd
	in   io.WriteCloser
	out  <-chan []byte
	mode string
}

// took is how long one decision took: the bot itself, and the bot API on its behalf (CONTRACT.md, "The clock").
type took struct{ bot, api time.Duration }

// timed asks for one decision and measures it, on the VM's monotonic clock: from just before the position is
// written to when the reply is read. An image's reply comes from arena-api, which adds how long it worked itself.
func (s *sandboxed) timed(line []byte, ttl time.Duration) (reply []byte, t took, err error) {
	start := time.Now()
	raw, err := s.line(line, ttl)
	t.bot = time.Since(start)
	if err != nil || s.mode != "image" {
		return raw, t, err
	}
	var a struct {
		Action json.RawMessage `json:"action"`
		API    int64           `json:"api_us"`
	}
	if err := json.Unmarshal(raw, &a); err != nil || a.API < 0 {
		s.kill()
		return nil, t, fmt.Errorf("the bot API said something else than an action: %v", err)
	}
	t.api = min(time.Duration(a.API)*time.Microsecond, t.bot)
	t.bot -= t.api
	return a.Action, t, nil
}

func (s *sandboxed) ask(line []byte, ttl time.Duration) ([]byte, error) {
	r, _, err := s.timed(line, ttl)
	return r, err
}

// noAnswer is why a bot gave no answer, in a word for the transcript (transcript.Unanswered) and in more for the log.
type noAnswer struct{ why, detail string }

func (e noAnswer) Error() string { return e.detail }

// line sends one request line and waits for one reply line, both within ttl: a bot may stop reading as well as
// answering, and it can make its pipe small. After an error the bot is dead, so its game is over.
func (s *sandboxed) line(line []byte, ttl time.Duration) (reply []byte, err error) {
	defer func() {
		if err != nil {
			s.kill()
		}
	}()
	late := time.NewTimer(ttl)
	defer late.Stop()
	wrote := make(chan error, 1)
	go func() { // it ends at the latest when the bot does
		_, err := s.in.Write(append(line, '\n'))
		wrote <- err
	}()
	select {
	case err := <-wrote:
		if err != nil {
			return nil, noAnswer{"unread", err.Error()}
		}
	case <-late.C:
		return nil, noAnswer{"unread", fmt.Sprintf("it didn't read its input in %v", ttl)}
	}
	select {
	case r, ok := <-s.out:
		if !ok {
			return nil, noAnswer{"exited", "bot exited"} // or closed its output, or wrote a line that is too long
		}
		return r, nil
	case <-late.C:
		return nil, noAnswer{"silent", fmt.Sprintf("no reply in %v", ttl)}
	}
}

func (s *sandboxed) kill() {
	if s.cmd.Process != nil {
		s.cmd.Process.Kill()
	}
}

// startSandboxed runs an image as it is (image.go), and a program as `bot stdio` in the sandbox: with namespaces if the container allows
// them, else with the filter alone.
// It takes the bot out of *bin, so that no more than two copies of a large one are in memory at a time.
func startSandboxed(bin *[]byte, env []string) (*sandboxed, error) {
	image := isImage(*bin)
	f, err := memfd(*bin)
	if err != nil {
		return nil, fmt.Errorf("memfd: %w", err)
	}
	defer f.Close()
	*bin = nil
	if image {
		debug.FreeOSMemory()
		return startImage(f, env)
	}
	sb, err := spawn(f, env, true)
	if err == nil {
		return sb, nil
	}
	step("sandbox: namespaces refused (%v); falling back to user+chroot+seccomp", err)
	return spawn(f, env, false)
}

func spawn(f *os.File, env []string, ns bool) (*sandboxed, error) {
	cmd := exec.Command("/loader", sandboxArg) // resolved inside the chroot: /sandbox/loader
	cmd.Env = env
	cmd.Dir = "/"
	cmd.ExtraFiles = []*os.File{f} // fd 3 in the sandbox
	cmd.Stderr = sandboxStderr     // /dev/null, except in selftest
	in, err := cmd.StdinPipe()
	if err != nil {
		return nil, err
	}
	out, err := cmd.StdoutPipe()
	if err != nil {
		return nil, err
	}
	attr := &syscall.SysProcAttr{Chroot: sandboxRoot, Setsid: true, Pdeathsig: syscall.SIGKILL}
	mode := "seccomp"
	if ns {
		mode = "namespaces+seccomp"
		attr.Cloneflags = syscall.CLONE_NEWUSER | syscall.CLONE_NEWNET | syscall.CLONE_NEWPID |
			syscall.CLONE_NEWIPC | syscall.CLONE_NEWUTS | syscall.CLONE_NEWNS
		attr.UidMappings = []syscall.SysProcIDMap{{ContainerID: botID, HostID: botID, Size: 1}}
		attr.GidMappings = []syscall.SysProcIDMap{{ContainerID: botID, HostID: botID, Size: 1}}
		attr.Credential = &syscall.Credential{Uid: botID, Gid: botID, NoSetGroups: true}
	} else {
		attr.Credential = &syscall.Credential{Uid: botID, Gid: botID, Groups: []uint32{}}
	}
	cmd.SysProcAttr = attr
	if err := cmd.Start(); err != nil {
		return nil, err
	}
	firstToGo(cmd.Process.Pid)
	sb := &sandboxed{cmd: cmd, in: in, out: botLines(out), mode: mode}
	go func() {
		err := cmd.Wait()
		step("sandbox: bot exited: %v", err)
	}()
	return sb, nil
}

// firstToGo: if the machine runs out of memory, the bot goes first, and the loader can still sign the game.
func firstToGo(pid int) {
	if err := os.WriteFile(fmt.Sprintf("/proc/%d/oom_score_adj", pid), []byte("1000"), 0); err != nil {
		step("sandbox: oom_score_adj: %v", err)
	}
}

func memfd(bin []byte) (*os.File, error) {
	name := []byte("bot\x00")
	fd, _, e := syscall.Syscall(319 /* SYS_memfd_create, x86_64 */, uintptr(unsafe.Pointer(&name[0])), 1 /* MFD_CLOEXEC */, 0)
	if e != 0 {
		return nil, e
	}
	f := os.NewFile(fd, "bot")
	if _, err := f.Write(bin); err != nil {
		f.Close()
		return nil, err
	}
	return f, nil
}

// sandboxChild is the sandbox's first stage: already chrooted and unprivileged (the kernel did that
// between fork and exec), it checks where it is, sets no_new_privs, installs the filter and
// replaces itself with the bot from fd 3. Any failure exits; the bot never runs unconfined.
func sandboxChild() {
	fail := func(f string, a ...any) {
		fmt.Fprintf(os.Stderr, "sandbox: "+f+"\n", a...)
		os.Exit(111)
	}
	if os.Getuid() == 0 || os.Geteuid() == 0 {
		fail("still root")
	}
	for _, p := range []string{"/run/container_launcher", "/proc/self", "/sandbox"} {
		if _, err := os.Stat(p); err == nil {
			fail("%s is visible: not in the sandbox root", p)
		}
	}
	runtime.LockOSThread() // no_new_privs and the filter are per thread; exec from this one
	if _, _, e := syscall.RawSyscall(syscall.SYS_FCNTL, 3, syscall.F_SETFD, syscall.FD_CLOEXEC); e != 0 {
		fail("fd 3: %v", e)
	}
	var rl = syscall.Rlimit{Cur: 0, Max: 0}
	syscall.Setrlimit(syscall.RLIMIT_CORE, &rl)
	if _, _, e := syscall.RawSyscall6(syscall.SYS_PRCTL, 38 /* PR_SET_NO_NEW_PRIVS */, 1, 0, 0, 0, 0); e != 0 {
		fail("no_new_privs: %v", e)
	}
	prog := filter()
	fprog := struct {
		n uint16
		f *syscall.SockFilter
	}{uint16(len(prog)), &prog[0]}
	if _, _, e := syscall.RawSyscall6(syscall.SYS_PRCTL, 22 /* PR_SET_SECCOMP */, 2 /* SECCOMP_MODE_FILTER */, uintptr(unsafe.Pointer(&fprog)), 0, 0, 0); e != 0 {
		fail("seccomp: %v", e)
	}
	argv := []string{"bot", "stdio"}
	argvp, _ := syscall.SlicePtrFromStrings(argv)
	envp, _ := syscall.SlicePtrFromStrings(os.Environ())
	empty := []byte{0}
	_, _, e := syscall.RawSyscall6(322 /* SYS_execveat */, 3, uintptr(unsafe.Pointer(&empty[0])),
		uintptr(unsafe.Pointer(&argvp[0])), uintptr(unsafe.Pointer(&envp[0])), 0x1000 /* AT_EMPTY_PATH */, 0)
	fail("execveat: %v", e)
}

// Seccomp (x86_64). Default allow, with the calls below refused (EPERM): no new sockets of any
// family, so no network at all, and none of the usual ways out of a sandbox.
var noSockets = []uint32{41, 42, 43, 49, 50, 53, 288} // socket connect accept bind listen socketpair accept4

var denied = []uint32{
	101, 310, 311, // ptrace process_vm_readv process_vm_writev
	165, 166, 155, 161, 272, 308, // mount umount2 pivot_root chroot unshare setns
	425, 426, 427, // io_uring_*
	321, 298, 250, 248, 249, 323, // bpf perf_event_open keyctl add_key request_key userfaultfd
	246, 320, 175, 313, 176, // kexec_load kexec_file_load init_module finit_module delete_module
	303, 304, 133, 259, 300, // name_to_handle_at open_by_handle_at mknod mknodat fanotify_init
	172, 173, 167, 168, 169, 163, // iopl ioperm swapon swapoff reboot acct
	428, 429, 430, 431, 432, 433, 442, 438, 467, // open_tree move_mount fs* mount_setattr pidfd_getfd open_tree_attr
	179, 443, 312, 103, 135, 154, // quotactl quotactl_fd kcmp syslog personality modify_ldt
}

func filter() []syscall.SockFilter {
	return calls(append(append([]uint32{}, noSockets...), denied...), nil)
}

// botFilter is for a program in an image (image.go): the same, but it may use TCP over IPv4 and unnamed socket
// pairs. Any other family gets "not supported", as on a machine without it: IPv6, UDP, raw, packet, netlink, named
// or abstract unix sockets, and vsock, which no network namespace holds back.
func botFilter() []syscall.SockFilter {
	const (
		ld, jeq, and, ret = 0x20, 0x15, 0x54, 0x06
		allow, none       = 0x7fff0000, 0x00050000 | 97 // EAFNOSUPPORT
	)
	return calls(denied, []syscall.SockFilter{
		{Code: jeq, Jt: 0, Jf: 10, K: 41}, // socket
		{Code: ld, K: 16},                 // the family
		{Code: jeq, Jt: 0, Jf: 7, K: syscall.AF_INET},
		{Code: ld, K: 24}, // the type, without its flags
		{Code: and, K: 0xf},
		{Code: jeq, Jt: 0, Jf: 4, K: syscall.SOCK_STREAM},
		{Code: ld, K: 32}, // the protocol
		{Code: jeq, Jt: 1, Jf: 0, K: 0},
		{Code: jeq, Jt: 0, Jf: 1, K: syscall.IPPROTO_TCP},
		{Code: ret, K: allow},
		{Code: ret, K: none},
		{Code: jeq, Jt: 0, Jf: 4, K: 53}, // socketpair
		{Code: ld, K: 16},
		{Code: jeq, Jt: 0, Jf: 1, K: syscall.AF_UNIX},
		{Code: ret, K: allow},
		{Code: ret, K: none},
	})
}

// calls is a filter that refuses the given calls and namespace flags, asks more about some, and allows the rest.
func calls(refused []uint32, more []syscall.SockFilter) []syscall.SockFilter {
	const (
		ld     = 0x20 // BPF_LD|BPF_W|BPF_ABS
		jeq    = 0x15 // BPF_JMP|BPF_JEQ|BPF_K
		jge    = 0x35 // BPF_JMP|BPF_JGE|BPF_K
		jset   = 0x45 // BPF_JMP|BPF_JSET|BPF_K
		ret    = 0x06 // BPF_RET|BPF_K
		allow  = 0x7fff0000
		kill   = 0x80000000      // SECCOMP_RET_KILL_PROCESS
		eperm  = 0x00050000 | 1  // SECCOMP_RET_ERRNO|EPERM
		enosy  = 0x00050000 | 38 // SECCOMP_RET_ERRNO|ENOSYS
		nsMask = 0x7E020000      // CLONE_NEWNS|NEWCGROUP|NEWUTS|NEWIPC|NEWUSER|NEWPID|NEWNET
	)
	p := []syscall.SockFilter{
		{Code: ld, K: 4},                         // arch
		{Code: jeq, Jt: 1, Jf: 0, K: 0xc000003e}, // AUDIT_ARCH_X86_64
		{Code: ret, K: kill},
		{Code: ld, K: 0},                         // nr
		{Code: jge, Jt: 0, Jf: 1, K: 0x40000000}, // x32 ABI
		{Code: ret, K: eperm},
		{Code: jeq, Jt: 0, Jf: 1, K: 435}, // clone3: ENOSYS, so libc falls back to clone (checked below)
		{Code: ret, K: enosy},
	}
	for _, nr := range refused {
		p = append(p, syscall.SockFilter{Code: jeq, Jt: 0, Jf: 1, K: nr}, syscall.SockFilter{Code: ret, K: eperm})
	}
	p = append(p, more...)
	return append(p,
		syscall.SockFilter{Code: jeq, Jt: 0, Jf: 3, K: 56}, // clone with any namespace flag
		syscall.SockFilter{Code: ld, K: 16},                // args[0], low 32 bits
		syscall.SockFilter{Code: jset, Jt: 0, Jf: 1, K: nsMask},
		syscall.SockFilter{Code: ret, K: eperm},
		syscall.SockFilter{Code: ret, K: allow},
	)
}

// selftest (`loader selftest BOT`, no Confidential Space): run BOT in the sandbox and relay
// stdin lines to it and its replies to stdout, for a local check of the sandbox in Docker.
func selftest() {
	probeContainer()
	if len(os.Args) < 3 {
		log.Fatal("usage: loader selftest BOT")
	}
	bin, err := os.ReadFile(os.Args[2])
	if err != nil {
		log.Fatal(err)
	}
	sandboxStderr = os.Stderr
	sb, err := startSandboxed(&bin, []string{"SELFTEST=1"})
	if err != nil {
		log.Fatal(err)
	}
	step("selftest: bot in the sandbox (%s)", sb.mode)
	in := bufio.NewReader(os.Stdin)
	for {
		l, err := in.ReadString('\n')
		if strings.TrimSpace(l) != "" {
			r, err := sb.ask([]byte(strings.TrimSpace(l)), decisionTTL)
			if err != nil {
				log.Fatalf("selftest: %v", err)
			}
			fmt.Println(string(r))
		}
		if err != nil {
			break
		}
	}
	sb.kill()
}
