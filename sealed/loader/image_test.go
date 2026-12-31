//go:build linux

package main

import (
	"archive/tar"
	"bytes"
	"io"
	"os"
	"strings"
	"testing"
)

type entry struct {
	name, body, link string
	kind             byte
	mode             int64
}

func tarOf(es ...entry) *bytes.Buffer {
	var b bytes.Buffer
	w := tar.NewWriter(&b)
	for _, e := range es {
		if e.kind == 0 {
			e.kind = tar.TypeReg
		}
		if e.mode == 0 {
			e.mode = 0o644
		}
		w.WriteHeader(&tar.Header{Name: e.name, Typeflag: e.kind, Linkname: e.link, Mode: e.mode, Size: int64(len(e.body)), Format: tar.FormatPAX})
		io.WriteString(w, e.body)
	}
	w.Close()
	return &b
}

var startFile = entry{name: "start.json", body: `{"cmd":["/bot"]}`}

func TestUnpackStaysInside(t *testing.T) {
	outside := t.TempDir()
	for what, es := range map[string][]entry{
		"up and out":              {{name: "root/../x", body: "x"}},
		"an absolute path":        {{name: "/etc/x", body: "x"}},
		"root/ then an absolute":  {{name: "root//etc/x", body: "x"}},
		"no root/":                {{name: "etc/x", body: "x"}},
		"a second start.json":     {startFile},
		"through a link":          {{name: "root/a", kind: tar.TypeSymlink, link: outside}, {name: "root/a/x", body: "x"}},
		"through a relative link": {{name: "root/a", kind: tar.TypeSymlink, link: "../../../../../../../../tmp"}, {name: "root/a/x-arena", body: "x"}},
		"onto a link":             {{name: "root/a", kind: tar.TypeSymlink, link: outside + "/x"}, {name: "root/a", body: "x"}},
		"a hard link out":         {{name: "root/a", kind: tar.TypeLink, link: "../../etc/passwd"}},
		"a hard link to /etc":     {{name: "root/a", kind: tar.TypeLink, link: "/etc/passwd"}},
		"a device":                {{name: "root/a", kind: tar.TypeBlock}},
		"a character device":      {{name: "root/a", kind: tar.TypeChar}},
		"a pipe":                  {{name: "root/a", kind: tar.TypeFifo}},
		"the same file twice":     {{name: "root/a", body: "x"}, {name: "root/a", body: "y"}},
	} {
		root, err := os.OpenRoot(t.TempDir())
		if err != nil {
			t.Fatal(err)
		}
		if _, err := unpack(tarOf(append([]entry{startFile}, es...)...), root); err == nil {
			t.Errorf("%s: unpacked", what)
		}
		root.Close()
	}
	if l, _ := os.ReadDir(outside); len(l) != 0 {
		t.Error("something was written outside:", l)
	}
	if _, err := os.Stat("/tmp/x-arena"); err == nil {
		t.Error("something was written to /tmp")
	}
}

func TestUnpack(t *testing.T) {
	dir := t.TempDir()
	root, _ := os.OpenRoot(dir)
	b, err := unpack(tarOf(entry{name: "start.json", body: `{"cmd":["python","bot.py"],"env":["A=1"],"dir":"/app"}`},
		entry{name: "root/app/bot.py", body: "print()", mode: 0o600}, entry{name: "root/bin/su", body: "su", mode: 0o4755}, entry{name: "root/bin/sh", kind: tar.TypeSymlink, link: "/bin/su"},
		entry{name: "root/bin/su2", kind: tar.TypeLink, link: "root/bin/su"}, entry{name: "root/dev/sda", kind: tar.TypeBlock}, entry{name: "root/.arena/loader", body: "x"}, entry{name: "root/tmp/x", body: "x"}), root)
	if err != nil || strings.Join(b.Cmd, " ") != "python bot.py" || b.Dir != "/app" || len(b.Env) != 1 {
		t.Fatal(b, err)
	}
	for name, mode := range map[string]os.FileMode{"app/bot.py": 0o644, "bin/su": 0o755, "bin/su2": 0o755, "app": 0o755 | os.ModeDir} {
		if s, err := os.Lstat(dir + "/" + name); err != nil || s.Mode() != mode {
			t.Error(name, s, err)
		}
	}
	if l, _ := os.Readlink(dir + "/bin/sh"); l != "/bin/su" {
		t.Error("the link is", l)
	}
	for _, name := range []string{"dev", ".arena", "tmp"} {
		if _, err := os.Lstat(dir + "/" + name); err == nil {
			t.Error(name, "came from the image")
		}
	}
	for _, bad := range []*bytes.Buffer{tarOf(entry{name: "root/a"}), tarOf(entry{name: "start.json", body: "{}"}), tarOf(entry{name: "start.json", body: "x"}), {}} {
		if _, err := unpack(bad, root); err == nil {
			t.Error("unpacked one without a command")
		}
	}
	if !isImage(tarOf(startFile).Bytes()) || isImage(tarOf(entry{name: "bot"}).Bytes()) || isImage([]byte("\x7fELF")) {
		t.Error("isImage")
	}
}

func TestEnvironment(t *testing.T) {
	got := strings.Join(environment([]string{"PATH=/x", "A=1", "bad"}, []string{"A=2", "B=https://battlelab.tv/playtest/api/bot/v1", "BATTLE_LAB_BOT_KEY=mine"}), " ")
	if got != "PATH=/x HOME=/tmp HOSTNAME=bot A=2 B=http://127.0.0.1:8080/playtest/api/bot/v1 BATTLE_LAB_BOT_KEY=sealed BATTLE_LAB_BOT_URL=http://127.0.0.1:8080/playtest/api/bot/v1" {
		t.Error(got)
	}
}
