package main

import (
	"archive/tar"
	"bytes"
	"encoding/json"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path"
	"path/filepath"
	"regexp"
	"strings"
)

// A container image as the one file that is sealed: a tar with `start.json` (the image's command, environment and
// folder) and then the image's files under `root/`. The loader unpacks and runs it (../loader/image.go).

const maxImage = 3 << 29 // the loader takes no more

type begin struct {
	Cmd []string `json:"cmd"`
	Env []string `json:"env"`
	Dir string   `json:"dir"`
}

// bases are the images a folder gets when it has no Dockerfile, by the first word of its start command.
var bases = map[string]string{"python": "python:3.13-slim", "python3": "python:3.13-slim", "node": "node:26-slim", "npm": "node:26-slim", "npx": "node:26-slim", "java": "eclipse-temurin:25-jre"}

// imageOf finds or builds the author's image, and gives its name and whether it built it. PATH is a folder with a Dockerfile, a folder and a
// start command, a .py file, or else the name of an image in this computer's Docker.
func imageOf(name string, o options) (image string, built bool) {
	path := name
	if !filepath.IsAbs(path) {
		path = filepath.Join(os.Getenv("AUTHOR_WD"), path)
	}
	st, err := os.Stat(path)
	if err != nil {
		if _, err := quiet("docker", "image", "inspect", name); err != nil {
			step("fetching the image %s", name)
			if out, err := quiet("docker", "pull", "-q", "--platform", "linux/amd64", name); err != nil {
				stop("there is no file, folder or image called %s here.\n%s", name, out)
			}
		}
		return name, false
	}
	dir, start := path, o.start
	if !st.IsDir() {
		if !strings.HasSuffix(path, ".py") {
			stop("%s isn't an image, a folder or a Python file.", name)
		}
		dir = tempDir()
		if err := os.WriteFile(filepath.Join(dir, filepath.Base(path)), read(path), 0o644); err != nil {
			stop("%v", err)
		}
		start = "python " + filepath.Base(path)
	}
	args := []string{"build", "-q", "--platform", "linux/amd64"}
	if _, err := os.Stat(filepath.Join(dir, "Dockerfile")); err == nil && start == "" {
		step("building the image from %s's Dockerfile", filepath.Base(dir))
	} else {
		if start == "" {
			stop("how does the bot start? Say it with --start \"COMMAND\", such as --start \"node bot.js\", or put a Dockerfile in the folder.")
		}
		file := filepath.Join(tempDir(), "Dockerfile")
		text := dockerfile(dir, start)
		if err := os.WriteFile(file, []byte(text), 0o644); err != nil {
			stop("%v", err)
		}
		// Docker reads the list of what stays out from beside this Dockerfile. A folder's own list is kept.
		own, _ := os.ReadFile(filepath.Join(dir, ".dockerignore"))
		if err := os.WriteFile(file+".dockerignore", []byte(string(own)+leftOut), 0o644); err != nil {
			stop("%v", err)
		}
		step("building an image that starts with `%s`:\n       %s", start, strings.ReplaceAll(strings.TrimSpace(text), "\n", "\n       "))
		args = append(args, "-f", file)
	}
	out, err := exec.Command("docker", append(args, dir)...).Output()
	if err != nil {
		if e, ok := err.(*exec.ExitError); ok {
			out = e.Stderr
		}
		stop("the image didn't build:\n%s", out)
	}
	return strings.TrimSpace(string(out)), true
}

// leftOut never goes into an image made from a folder: secrets, history, and what the build makes again.
const leftOut = "\n**/.env\n**/.git\n**/.venv\n**/venv\n**/node_modules\n**/__pycache__\n"

func dockerfile(dir, start string) string {
	base := bases[strings.Fields(start)[0]]
	if base == "" {
		base = "debian:13-slim"
	}
	has := func(f string) bool { _, err := os.Stat(filepath.Join(dir, f)); return err == nil }
	t := "FROM " + base + "\nWORKDIR /app\nCOPY . .\n"
	switch {
	case strings.HasPrefix(base, "python") && has("requirements.txt"):
		if regexp.MustCompile(`(?mi)^\s*torch\b`).Match(read(filepath.Join(dir, "requirements.txt"))) {
			t += "ENV PIP_EXTRA_INDEX_URL=https://download.pytorch.org/whl/cpu\n" // else torch brings CUDA, which is larger than an image may be
		}
		t += "RUN pip install --no-cache-dir -r requirements.txt\n"
	case strings.HasPrefix(base, "node") && has("package-lock.json"):
		t += "RUN npm ci\n"
	case strings.HasPrefix(base, "node") && has("package.json"):
		t += "RUN npm install\n"
	}
	cmd, _ := json.Marshal([]string{"/bin/sh", "-c", "exec " + start})
	return t + "CMD " + string(cmd) + "\n"
}

// imageTar is the image as the loader wants it.
func imageTar(image string, built bool) []byte {
	out, err := exec.Command("docker", "image", "inspect", image).Output()
	if err != nil {
		stop("Docker can't read the image %s: %v", image, err)
	}
	var info []struct {
		Architecture, Os string
		Size             int64
		RepoTags         []string
		Config           struct {
			Entrypoint, Cmd, Env []string
			WorkingDir           string
		}
	}
	if err := json.Unmarshal(out, &info); err != nil || len(info) != 1 {
		stop("Docker says something else than expected about %s: %v", image, err)
	}
	c := info[0]
	if built && len(c.RepoTags) == 0 { // ours, not one the author named: as large as the bot, and no use once packed
		defer quiet("docker", "image", "rm", image)
	}
	if c.Os != "linux" || c.Architecture != "amd64" {
		stop("the image is for %s on %s, and the arena's machines run Linux on amd64. Build it with: docker build --platform linux/amd64", c.Os, c.Architecture)
	}
	b := begin{Cmd: append(append([]string{}, c.Config.Entrypoint...), c.Config.Cmd...), Env: c.Config.Env, Dir: c.Config.WorkingDir}
	if len(b.Cmd) == 0 {
		stop("the image has no command. Add a CMD to its Dockerfile.")
	}
	id, err := quiet("docker", "create", "--network", "none", image)
	if err != nil {
		stop("%s", id)
	}
	defer quiet("docker", "rm", id)
	exp := exec.Command("docker", "export", id)
	pipe, _ := exp.StdoutPipe()
	if err := exp.Start(); err != nil {
		stop("%v", err)
	}
	t, left, err := repack(pipe, b)
	io.Copy(io.Discard, pipe)
	if werr := exp.Wait(); err == nil {
		err = werr
	}
	if err != nil {
		quiet("docker", "rm", id)
		stop("the image can't be packed: %v", err)
	}
	if len(left) > 0 {
		n := min(len(left), 4)
		say("       %d files of /tmp, /run, /dev, /proc and /sys stay out, since the sandbox has its own of those: %s", len(left), strings.Join(left[:n], ", "))
	}
	step("the image is %d MB, and starts with: %s", len(t)>>20, strings.Join(b.Cmd, " "))
	return t
}

// repack turns a container's exported files into the sealed tar. The same files give the same bytes.
func repack(r io.Reader, b begin) ([]byte, []string, error) {
	var out bytes.Buffer
	w := tar.NewWriter(&out)
	j, err := json.Marshal(b)
	if err != nil {
		return nil, nil, err
	}
	if err := w.WriteHeader(&tar.Header{Name: "start.json", Mode: 0o644, Size: int64(len(j)), Format: tar.FormatPAX}); err != nil {
		return nil, nil, err
	}
	w.Write(j)
	left := []string{}
	for tr := tar.NewReader(r); ; {
		h, err := tr.Next()
		if err == io.EOF {
			err = w.Close()
			return out.Bytes(), left, err
		}
		if err != nil {
			return nil, nil, err
		}
		name := path.Clean(strings.TrimPrefix(h.Name, "/"))
		if name == "." || name == ".dockerenv" {
			continue
		}
		if top, rest, _ := strings.Cut(name, "/"); top == "dev" || top == "proc" || top == "sys" || top == "run" || top == "tmp" || top == ".arena" || top == ".old" {
			if h.Typeflag == tar.TypeReg && rest != "" && h.Size > 0 {
				left = append(left, "/"+name)
			}
			continue
		}
		n := &tar.Header{Name: "root/" + name, Typeflag: h.Typeflag, Mode: h.Mode & 0o777, Format: tar.FormatPAX}
		switch h.Typeflag {
		case tar.TypeDir:
			n.Name += "/"
		case tar.TypeReg:
			n.Size = h.Size
		case tar.TypeSymlink:
			n.Linkname = h.Linkname
		case tar.TypeLink:
			n.Linkname = "root/" + path.Clean(strings.TrimPrefix(h.Linkname, "/"))
		default:
			left = append(left, "/"+name)
			continue
		}
		if int64(out.Len())+h.Size > maxImage {
			return nil, nil, fmt.Errorf("it's over %d MB unpacked. A smaller base helps (a -slim one), and so does leaving build tools out. PyTorch brings several GB for GPUs unless it comes from https://download.pytorch.org/whl/cpu (examples/pytorch-bot)", maxImage>>20)
		}
		if err := w.WriteHeader(n); err != nil {
			return nil, nil, fmt.Errorf("%s: %w", name, err)
		}
		if h.Typeflag == tar.TypeReg {
			if _, err := io.Copy(w, tr); err != nil {
				return nil, nil, err
			}
		}
	}
}
