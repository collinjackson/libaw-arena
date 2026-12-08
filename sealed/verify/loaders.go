package main

import (
	"bufio"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"regexp"
	"strings"
	"time"
)

// A Loader is one approved loader image, a line of sealed/LOADERS.
type Loader struct {
	Digest, Commit, Date, Changelog string
}

var (
	digestRe = regexp.MustCompile(`^sha256:[0-9a-f]{64}$`)
	commitRe = regexp.MustCompile(`^[0-9a-f]{40}$`)
)

// ParseLoaders reads the LOADERS format: blank lines and # comments ignored, otherwise
// "DIGEST COMMIT DATE CHANGELOG..." separated by whitespace. Any malformed line or repeated
// digest is an error, so a typo can't quietly drop or add an entry.
func ParseLoaders(r io.Reader) (map[string]Loader, error) {
	out := map[string]Loader{}
	sc := bufio.NewScanner(r)
	for n := 1; sc.Scan(); n++ {
		line := strings.TrimSpace(sc.Text())
		if line == "" || strings.HasPrefix(line, "#") {
			continue
		}
		f := strings.Fields(line)
		if len(f) < 4 {
			return nil, fmt.Errorf("LOADERS line %d: want DIGEST COMMIT DATE CHANGELOG", n)
		}
		l := Loader{f[0], f[1], f[2], strings.Join(f[3:], " ")}
		if !digestRe.MatchString(l.Digest) {
			return nil, fmt.Errorf("LOADERS line %d: digest must be sha256: and 64 lowercase hex digits", n)
		}
		if !commitRe.MatchString(l.Commit) {
			return nil, fmt.Errorf("LOADERS line %d: commit must be a full 40-hex commit", n)
		}
		if _, err := time.Parse("2006-01-02", l.Date); err != nil {
			return nil, fmt.Errorf("LOADERS line %d: date must be YYYY-MM-DD", n)
		}
		if _, dup := out[l.Digest]; dup {
			return nil, fmt.Errorf("LOADERS line %d: %s listed twice", n, l.Digest)
		}
		out[l.Digest] = l
	}
	return out, sc.Err()
}

// findLoaders looks for the list in a libaw-arena checkout: from dir upward, sealed/LOADERS, or
// LOADERS itself in a directory named sealed (so `go run ./verify` in sealed/ finds it).
func findLoaders(dir string) string {
	for {
		if filepath.Base(dir) == "sealed" {
			if p := filepath.Join(dir, "LOADERS"); isFile(p) {
				return p
			}
		}
		if p := filepath.Join(dir, "sealed", "LOADERS"); isFile(p) {
			return p
		}
		up := filepath.Dir(dir)
		if up == dir {
			return ""
		}
		dir = up
	}
}

func isFile(p string) bool {
	st, err := os.Stat(p)
	return err == nil && st.Mode().IsRegular()
}
