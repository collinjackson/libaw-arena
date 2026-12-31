package main

import (
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
)

// hello builds a small static Linux program.
func hello(t *testing.T, arch string) []byte {
	dir := t.TempDir()
	os.WriteFile(filepath.Join(dir, "main.go"), []byte("package main\nfunc main() { println(\"ok\") }\n"), 0o644)
	c := exec.Command("go", "build", "-o", "bot", "main.go")
	c.Dir, c.Env = dir, append(os.Environ(), "GOOS=linux", "GOARCH="+arch, "CGO_ENABLED=0")
	if out, err := c.CombinedOutput(); err != nil {
		t.Fatalf("%v\n%s", err, out)
	}
	return read(filepath.Join(dir, "bot"))
}

func TestProgram(t *testing.T) {
	if why := program(hello(t, "amd64")); why != "" {
		t.Error("a static x86-64 program was refused:", why)
	}
	for want, b := range map[string][]byte{"AARCH64": hello(t, "arm64"), "script": []byte("#!/usr/bin/env python3\n"), "Windows": []byte("MZ\x90\x00aa"),
		"Mac": {0xcf, 0xfa, 0xed, 0xfe, 0, 0}, "isn't a Linux program": []byte("hello")} {
		if why := program(b); !strings.Contains(why, want) {
			t.Errorf("want %q, got %q", want, why)
		}
	}
}

func TestFolderLeavesSecretsOut(t *testing.T) {
	dir := t.TempDir()
	for _, n := range []string{"bot.py", ".env", "venv/pyvenv.cfg", "venv/x.py", "data/book.json"} {
		os.MkdirAll(filepath.Dir(filepath.Join(dir, n)), 0o755)
		os.WriteFile(filepath.Join(dir, n), []byte("x"), 0o644)
	}
	files, main := python(dir, true, "")
	if len(files) != 2 || main != "bot.py" {
		t.Errorf("%d files, starting %s", len(files), main)
	}
}
