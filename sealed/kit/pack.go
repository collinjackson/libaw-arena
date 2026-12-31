package main

import (
	"bytes"
	"debug/elf"
	"encoding/binary"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"slices"
	"strings"
)

const magic = "arena-sealed-bot" // runner/src/payload.rs

type file struct {
	name string
	data []byte
}

// pack adds the bot to a copy of a runner: one more read-only segment after everything the program maps, under
// the header of its note, so the kernel maps the bot with the program and no file has to be opened.
func pack(runner []byte, kind, main string, files []file) ([]byte, error) {
	type entry struct {
		Name string `json:"name"`
		At   int    `json:"at"`
		Size int    `json:"size"`
	}
	var list []entry
	var body []byte
	for _, f := range files {
		list = append(list, entry{f.name, len(body), len(f.data)})
		body = append(body, f.data...)
	}
	head, err := json.Marshal(map[string]any{"kind": kind, "main": main, "files": list})
	if err != nil {
		return nil, err
	}
	seg := append([]byte(magic), binary.LittleEndian.AppendUint32(nil, uint32(len(head)))...)
	seg = append(append(seg, head...), body...)

	e, err := elf.NewFile(bytes.NewReader(runner))
	if err != nil {
		return nil, fmt.Errorf("the runner: %w", err)
	}
	const page = 0x1000
	up := func(n uint64) uint64 { return (n + page - 1) &^ (page - 1) }
	note, last, top := -1, -1, uint64(0)
	for i, p := range e.Progs {
		if p.Type == elf.PT_NOTE {
			note = i
		}
		if p.Type == elf.PT_LOAD {
			last, top = i, max(top, p.Vaddr+p.Memsz)
		}
	}
	if note < last || last < 0 {
		return nil, errors.New("the runner has no note after its segments to use")
	}
	out := slices.Clone(runner)
	out = append(out, make([]byte, up(uint64(len(out)))-uint64(len(out)))...)
	at := uint64(len(out))
	out = append(out, seg...)
	h := binary.LittleEndian.Uint64(runner[32:]) + uint64(note)*uint64(binary.LittleEndian.Uint16(runner[54:]))
	for i, v := range []uint64{uint64(elf.PT_LOAD) | uint64(elf.PF_R)<<32, at, up(top), up(top), uint64(len(seg)), uint64(len(seg)), page} {
		binary.LittleEndian.PutUint64(out[h+uint64(8*i):], v)
	}
	return out, nil
}

// What the sandbox's C runtime has (loader/Dockerfile: distroless cc-debian12, glibc 2.36).
var runtimeLibs = []string{"libc.so.6", "libm.so.6", "libgcc_s.so.1", "libstdc++.so.6", "libpthread.so.0", "libdl.so.2", "librt.so.1", "ld-linux-x86-64.so.2"}

// program says why a Linux program can't run in the sandbox, or "" if nothing is known against it.
func program(b []byte) string {
	switch {
	case bytes.HasPrefix(b, []byte("#!")):
		return "It's a script, and the sandbox has no interpreter to run it. A Python bot that uses Battle Lab's bot API can be sealed as it is: give its .py file or its folder."
	case bytes.HasPrefix(b, []byte("MZ")):
		return "It's a Windows program. Build it for Linux on x86-64."
	case len(b) > 4 && slices.Contains([]uint32{0xfeedfacf, 0xfeedface, 0xbebafeca}, binary.LittleEndian.Uint32(b)):
		return "It's a Mac program. Build it for Linux on x86-64:\n  Go:   CGO_ENABLED=0 GOOS=linux GOARCH=amd64 go build -o bot .\n  Rust: cargo build --release --target x86_64-unknown-linux-musl"
	}
	e, err := elf.NewFile(bytes.NewReader(b))
	if err != nil {
		return "It isn't a Linux program, a WebAssembly module or a Python file."
	}
	if e.Machine != elf.EM_X86_64 || e.Class != elf.ELFCLASS64 {
		return fmt.Sprintf("It's built for %s. The verified games' machines are x86-64: build it for that.", strings.TrimPrefix(e.Machine.String(), "EM_"))
	}
	if e.Type != elf.ET_EXEC && e.Type != elf.ET_DYN {
		return "It's an object file, not a program."
	}
	for _, p := range e.Progs {
		if p.Type != elf.PT_INTERP {
			continue
		}
		at := make([]byte, p.Filesz)
		p.ReadAt(at, 0)
		if at := strings.TrimRight(string(at), "\x00"); at != "/lib64/ld-linux-x86-64.so.2" {
			return "It isn't static: it needs the loader " + at + ", which the sandbox doesn't have. Link it statically (Rust: --target x86_64-unknown-linux-musl; C: -static)."
		}
		libs, _ := e.ImportedLibraries()
		var missing []string
		for _, l := range libs {
			if !slices.Contains(runtimeLibs, l) {
				missing = append(missing, l)
			}
		}
		if len(missing) > 0 {
			return "It isn't static, and the sandbox doesn't have " + strings.Join(missing, ", ") + ". Link it statically (Rust: --target x86_64-unknown-linux-musl; Go: CGO_ENABLED=0; C: -static)."
		}
	}
	return ""
}

// folder reads a Python bot's files, and names what it left out: hidden files (.env, .git), links, virtual
// environments and what Python or Node keep there.
func folder(dir string) (files []file, left []string, err error) {
	total := 0
	err = filepath.WalkDir(dir, func(p string, d fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		rel, _ := filepath.Rel(dir, p)
		rel = filepath.ToSlash(rel)
		name := d.Name()
		if d.IsDir() {
			if p == dir {
				return nil
			}
			_, venv := os.Stat(filepath.Join(p, "pyvenv.cfg"))
			if strings.HasPrefix(name, ".") || name == "node_modules" || venv == nil {
				left = append(left, rel+"/")
				return filepath.SkipDir
			}
			if name == "__pycache__" {
				return filepath.SkipDir
			}
			return nil
		}
		if strings.HasSuffix(name, ".pyc") {
			return nil
		}
		if strings.HasPrefix(name, ".") || !d.Type().IsRegular() {
			left = append(left, rel)
			return nil
		}
		b, err := os.ReadFile(p)
		if err != nil {
			return err
		}
		if total += len(b); total > 200<<20 {
			return errors.New("the bot's folder is over 200 MB")
		}
		files = append(files, file{rel, b})
		return nil
	})
	return files, left, err
}

// isPython says whether this is a Python bot, packed.
func isPython(bot []byte) bool {
	i := bytes.LastIndex(bot, []byte(magic))
	if i < 0 || len(bot) < i+20 {
		return false
	}
	n := int(binary.LittleEndian.Uint32(bot[i+16:]))
	var h struct{ Kind string }
	return n <= len(bot)-i-20 && json.Unmarshal(bot[i+20:i+20+n], &h) == nil && h.Kind == "python"
}
