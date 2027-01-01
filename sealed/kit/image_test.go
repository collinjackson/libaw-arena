package main

import (
	"archive/tar"
	"bytes"
	"io"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestRepack(t *testing.T) {
	var b bytes.Buffer
	w := tar.NewWriter(&b)
	for _, h := range []tar.Header{{Name: "app/", Typeflag: tar.TypeDir, Mode: 0o755}, {Name: "app/bot.py", Typeflag: tar.TypeReg, Mode: 0o4755, Size: 2, Uid: 7}, {Name: "bin/sh", Typeflag: tar.TypeSymlink, Linkname: "/bin/dash"},
		{Name: "bin/py", Typeflag: tar.TypeLink, Linkname: "app/bot.py"}, {Name: "dev/console", Typeflag: tar.TypeChar}, {Name: "proc/", Typeflag: tar.TypeDir}, {Name: ".dockerenv", Typeflag: tar.TypeReg},
		{Name: "tmp/model.bin", Typeflag: tar.TypeReg, Size: 2}} {
		w.WriteHeader(&h)
		if h.Size > 0 {
			io.WriteString(w, "hi")
		}
	}
	w.Close()
	start := begin{Cmd: []string{"python", "bot.py"}, Dir: "/app"}
	out, left, err := repack(bytes.NewReader(b.Bytes()), start)
	if err != nil || strings.Join(left, " ") != "/tmp/model.bin" {
		t.Fatal(left, err)
	}
	again, _, _ := repack(bytes.NewReader(b.Bytes()), start)
	if !bytes.Equal(out, again) {
		t.Error("the same image gave two different files")
	}
	got := []string{}
	for r := tar.NewReader(bytes.NewReader(out)); ; {
		h, err := r.Next()
		if err == io.EOF {
			break
		}
		if err != nil {
			t.Fatal(err)
		}
		got = append(got, strings.TrimSpace(h.Name+" "+h.Linkname))
		if h.Uid != 0 || h.Mode&0o7000 != 0 {
			t.Error(h.Name, "keeps its owner or setuid")
		}
	}
	if s := strings.Join(got, ", "); s != "start.json, root/app/, root/app/bot.py, root/bin/sh /bin/dash, root/bin/py root/app/bot.py" {
		t.Error(s)
	}
}

func TestDockerfile(t *testing.T) {
	dir := t.TempDir()
	os.WriteFile(filepath.Join(dir, "requirements.txt"), nil, 0o644)
	os.WriteFile(filepath.Join(dir, "package.json"), nil, 0o644)
	for start, want := range map[string][]string{"python bot.py": {"FROM python:", "pip install", `"exec python bot.py"`}, "node bot.js": {"FROM node:", "npm install"}, "./bot --x": {"FROM debian:", `"exec ./bot --x"`}} {
		for _, w := range want {
			if d := dockerfile(dir, start); !strings.Contains(d, w) {
				t.Errorf("%s: no %q in\n%s", start, w, d)
			}
		}
	}
	// PyTorch comes without its GPU libraries, which are larger than an image may be.
	for names, want := range map[string]bool{"numpy\ntorch>=2\n": true, "Torch": true, "torchtyping\nnumpy": false} {
		os.WriteFile(filepath.Join(dir, "requirements.txt"), []byte(names), 0o644)
		if got := strings.Contains(dockerfile(dir, "python bot.py"), "download.pytorch.org/whl/cpu"); got != want {
			t.Errorf("%q: the CPU index is there: %v", names, got)
		}
	}
}
