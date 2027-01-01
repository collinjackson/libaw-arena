package main

import (
	"encoding/json"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"slices"
	"strings"
	"syscall"
	"testing"
	"time"
)

// These tests run the whole program, with stand-ins on PATH for gcloud (a small Google Cloud that remembers what
// was made), docker and go. Nothing reaches Google. AUTHOR_BINARY runs another build of the program.

var src, _ = filepath.Abs("..") // before any test moves

func TestMain(m *testing.M) {
	switch os.Getenv("STAND_IN") {
	case "":
		os.Exit(m.Run())
	case "author":
		usernsLimit = os.Getenv("USERNS_LIMIT")
		quotaWait = time.Millisecond
		main()
	case "gcloud":
		fakeGcloud(os.Args[1:])
	case "docker":
		fakeDocker(os.Args[1:])
	case "go":
		fakeGo(os.Args[1:])
	}
}

type binding struct {
	Role    string   `json:"role"`
	Members []string `json:"members"`
}
type iam struct {
	Bindings     []binding        `json:"bindings,omitempty"`
	AuditConfigs []map[string]any `json:"auditConfigs,omitempty"`
}
type fakeProvider struct {
	Name      string         `json:"name"`
	Condition string         `json:"attributeCondition"`
	Oidc      map[string]any `json:"oidc"`
}
type cloud struct {
	KMS       bool // the API is on
	Policy    iam
	Rings     map[string]iam
	Keys      map[string]iam
	Buckets   map[string]iam
	Objects   map[string]string
	Pools     map[string][]fakeProvider
	Fail      map[string]string // part of a command: its error
	Condition string            // added to every policy
	Lax       bool              // every new pool gets a second provider
	Slow      int               // how many more grants fail, since a new pool isn't known everywhere yet
	Busy      int               // how many more commands are refused for now
	Early     int               // how many more commands say that an API is off, after it was turned on
	Log       []string
}

const project, me = "author-proj", "me@example.com"

func (c *cloud) save() {
	b, _ := json.Marshal(c)
	os.WriteFile(os.Getenv("CLOUD"), b, 0o600)
}

func fakeGcloud(args []string) {
	var c cloud
	json.Unmarshal(read(os.Getenv("CLOUD")), &c)
	line := strings.Join(args, " ")
	c.Log = append(c.Log, line)
	c.save()
	for part, why := range c.Fail {
		if strings.Contains(line, part) {
			fmt.Fprintln(os.Stderr, "ERROR: "+why)
			os.Exit(1)
		}
	}
	if c.Busy > 0 {
		c.Busy--
		c.save()
		fmt.Fprintln(os.Stderr, "ERROR: (gcloud.services.list) HTTPError 429: Quota exceeded for quota metric 'List enabled services'")
		os.Exit(1)
	}
	if c.Early > 0 && c.KMS && !strings.HasPrefix(line, "services") {
		c.Early--
		c.save()
		fmt.Fprintln(os.Stderr, "ERROR: PERMISSION_DENIED: Cloud Key Management Service (KMS) API has not been used in project 123 before or it is disabled. reason: SERVICE_DISABLED")
		os.Exit(1)
	}
	if c.Slow > 0 && strings.Contains(line, "add-iam-policy-binding") {
		c.Slow--
		c.save()
		fmt.Fprintln(os.Stderr, "ERROR: NOT_FOUND: Requested entity was not found.")
		os.Exit(1)
	}
	var words []string
	opt := map[string]string{}
	for i := 0; i < len(args); i++ {
		if k, v, ok := strings.Cut(args[i], "="); ok && strings.HasPrefix(k, "--") {
			opt[k] = v
		} else if slices.Contains([]string{"--quiet", "-q", "--enabled", "--recursive", "--uniform-bucket-level-access", "--public-access-prevention", "--show-deleted"}, args[i]) {
			opt[args[i]] = "yes"
		} else if strings.HasPrefix(args[i], "--") {
			opt[args[i]] = args[i+1]
			i++
		} else {
			words = append(words, args[i])
		}
	}
	show := func(v any) { b, _ := json.Marshal(v); fmt.Println(string(b)) }
	last := words[len(words)-1]
	is := func(s string) bool { return strings.HasPrefix(strings.Join(words, " ")+" ", s+" ") }
	add := func(p iam) iam {
		p.Bindings = append(p.Bindings, binding{opt["--role"], []string{opt["--member"]}})
		return p
	}
	pool := opt["--workload-identity-pool"]
	path := "projects/123/locations/global/workloadIdentityPools/" + pool + "/providers/"
	switch {
	case is("auth list"):
		fmt.Println(me)
	case is("auth print-access-token"):
		fmt.Println("token")
	case is("billing projects describe"):
		fmt.Println("True")
	case is("projects describe"):
		fmt.Println("123")
	case is("projects get-iam-policy"):
		show(c.Policy)
	case is("projects set-iam-policy"):
		c.Policy = iam{}
		json.Unmarshal(read(last), &c.Policy)
	case is("projects get-ancestors-iam-policy"):
		show([]any{map[string]any{"id": project, "type": "project", "policy": c.Policy}})
	case is("services list"):
		if c.KMS {
			fmt.Println("cloudkms.googleapis.com")
		}
	case is("services enable"):
		c.KMS = true
	case is("iam roles describe"):
		show(map[string]any{"includedPermissions": map[string][]string{
			"roles/owner":                         {"resourcemanager.projects.setIamPolicy", "storage.buckets.get"},
			"roles/cloudkms.cryptoKeyDecrypter":   {"cloudkms.cryptoKeyVersions.useToDecrypt"},
			"roles/editor":                        {"resourcemanager.projects.move"},
			"roles/cloudkms.admin":                {"cloudkms.cryptoKeys.setIamPolicy"},
			"roles/logging.logWriter":             {"logging.logEntries.create"},
			"roles/storage.objectViewer":          {"storage.objects.get"},
			"roles/secretmanager.secretAccessor":  {"secretmanager.versions.access"},
			"roles/iam.workloadIdentityPoolAdmin": {"iam.googleapis.com/workloadIdentityPoolProviders.update"},
		}[last]})
	case is("kms keyrings list"):
		list := []map[string]string{}
		for n := range c.Rings {
			list = append(list, map[string]string{"name": "projects/p/locations/us-central1/keyRings/" + n})
			if opt["--format"] != "json" {
				fmt.Println(list[len(list)-1]["name"])
			}
		}
		if opt["--format"] == "json" {
			show(list)
		}
	case is("kms keyrings create"):
		if _, ok := c.Rings[last]; !ok {
			c.Rings[last] = iam{}
		}
	case is("kms keyrings get-iam-policy"):
		show(c.Rings[last])
	case is("kms keys list"):
		for n := range c.Keys {
			fmt.Println("projects/p/locations/us-central1/keyRings/sealed/cryptoKeys/" + n)
		}
	case is("kms keys create"):
		if _, ok := c.Keys[last]; !ok {
			c.Keys[last] = iam{}
		}
	case is("kms keys get-iam-policy"):
		show(c.Keys[last])
	case is("kms keys add-iam-policy-binding"):
		c.Keys[last] = add(c.Keys[last])
	case is("kms keys versions describe"):
		if _, ok := c.Keys[opt["--key"]]; ok {
			fmt.Println("ENABLED")
		} else {
			fmt.Println("DESTROY_SCHEDULED")
		}
	case is("kms keys versions destroy"):
		delete(c.Keys, opt["--key"])
	case is("storage buckets create"):
		n := strings.TrimPrefix(last, "gs://")
		if _, ok := c.Buckets[n]; !ok {
			c.Buckets[n] = iam{}
		}
	case is("storage buckets list"):
		if n := strings.TrimPrefix(opt["--filter"], "name="); c.Buckets[n].Bindings != nil {
			fmt.Println(n)
		}
	case is("storage buckets get-iam-policy"):
		show(c.Buckets[strings.TrimPrefix(last, "gs://")])
	case is("storage buckets add-iam-policy-binding"):
		c.Buckets[strings.TrimPrefix(last, "gs://")] = add(c.Buckets[strings.TrimPrefix(last, "gs://")])
	case is("storage cp"):
		if c.Objects[last] != "" && opt["--if-generation-match"] == "0" {
			fmt.Fprintln(os.Stderr, "ERROR: HTTP 412: precondition failed")
			os.Exit(1)
		}
		c.Objects[last] = string(read(words[2]))
	case is("storage rm"):
		for o := range c.Objects {
			if strings.HasPrefix(o, last) {
				delete(c.Objects, o)
			}
		}
		delete(c.Buckets, strings.TrimPrefix(last, "gs://"))
	case is("iam workload-identity-pools list"):
		for n := range c.Pools {
			fmt.Println("projects/123/locations/global/workloadIdentityPools/" + n)
		}
	case is("iam workload-identity-pools create"):
		if _, ok := c.Pools[last]; !ok {
			c.Pools[last] = []fakeProvider{}
			if c.Lax {
				c.Pools[last] = append(c.Pools[last], fakeProvider{"projects/123/locations/global/workloadIdentityPools/" + last + "/providers/old", "true", nil})
			}
		}
	case is("iam workload-identity-pools delete"):
		if _, ok := c.Pools[last]; !ok {
			fmt.Fprintln(os.Stderr, "ERROR: NOT_FOUND")
			os.Exit(1)
		}
		delete(c.Pools, last)
	case is("iam workload-identity-pools providers list"):
		if opt["--format"] == "json" {
			show(c.Pools[pool])
			return
		}
		for _, p := range c.Pools[pool] {
			fmt.Println(filepath.Base(p.Name))
		}
	case is("iam workload-identity-pools providers describe"):
		for _, p := range c.Pools[pool] {
			if p.Name == path+last {
				fmt.Println(p.Condition)
				return
			}
		}
		fmt.Fprintln(os.Stderr, "ERROR: NOT_FOUND")
		os.Exit(1)
	case is("iam workload-identity-pools providers update-oidc") && opt["--attribute-condition"] != "" && opt["--attribute-mapping"] == "":
		for i, p := range c.Pools[pool] {
			if p.Name == path+last {
				c.Pools[pool][i].Condition = opt["--attribute-condition"]
			}
		}
	case is("iam workload-identity-pools providers create-oidc"), is("iam workload-identity-pools providers update-oidc"):
		c.Pools[pool] = slices.DeleteFunc(c.Pools[pool], func(p fakeProvider) bool { return p.Name == path+last })
		c.Pools[pool] = append(c.Pools[pool], fakeProvider{path + last, opt["--attribute-condition"] + c.Condition,
			map[string]any{"issuerUri": "https://confidentialcomputing.googleapis.com/", "allowedAudiences": []string{"https://sts.googleapis.com"}}})
	case is("secrets create"):
	default:
		fmt.Fprintln(os.Stderr, "ERROR: the stand-in doesn't know: "+line)
		os.Exit(1)
	}
	c.save()
}

func fakeDocker(args []string) {
	switch args[0] {
	case "version":
		fmt.Println("29.0 amd64")
	case "run":
		if slot := os.Getenv("CHECK_WAITS"); slot != "" {
			os.WriteFile(slot, nil, 0o600)
			time.Sleep(time.Minute)
		}
		if os.Getenv("CHECK_FAILS") != "" {
			fmt.Println(`CHECK {"game":"moving first","ok":false,"problem":"idle: x"}`)
			os.Exit(1)
		}
		if os.Getenv("FOG_FAILS") != "" {
			for range 2 {
				fmt.Println(`CHECK {"game":"moving first","ok":true,"sandbox":"image","decisions":5}`)
			}
			fmt.Println(`CHECK {"game":"in fog","ok":false,"problem":"idle: x"}`)
			return
		}
		for range 3 {
			fmt.Println(`CHECK {"game":"a game","ok":true,"sandbox":"namespaces+seccomp","decisions":5}`)
		}
	}
}

func fakeGo(args []string) {
	for i, a := range args {
		if a == "-out" {
			for _, x := range []string{"enc", "dek", "salt"} {
				os.WriteFile(args[i+1]+"."+x, []byte("new "+x), 0o600)
			}
			fmt.Println("commitment abc\nciphertext_sha256 def")
		}
	}
}

type run struct {
	t   *testing.T
	dir string
	env []string
}

func start(t *testing.T, c cloud) *run {
	dir := t.TempDir()
	for _, d := range []string{"tmp", "home", "bin", "sealed/out", "runners", "bot"} {
		os.MkdirAll(filepath.Join(dir, d), 0o755)
	}
	for _, f := range []string{"LOADERS", "RUNNERS", "go.mod", "loader", "transcript", "seal", "build-loader.sh", "owner-setup.sh"} {
		os.Symlink(filepath.Join(src, f), filepath.Join(dir, "sealed", f))
	}
	for _, f := range []string{"runner", "opponent"} {
		os.WriteFile(filepath.Join(dir, "runners", f), []byte("x"), 0o755)
	}
	exe, _ := os.Executable()
	for _, f := range []string{"gcloud", "docker", "go"} {
		os.WriteFile(filepath.Join(dir, "bin", f), []byte("#!/bin/sh\nSTAND_IN="+f+" exec '"+exe+"' \"$@\"\n"), 0o755)
	}
	os.WriteFile(filepath.Join(dir, "bot", "bot"), hello(t, "amd64"), 0o755)
	os.WriteFile(filepath.Join(dir, "bot", "bot.env"), []byte("API_TOKEN=supersecret\n"), 0o600)
	// As the program writes it after it has rebuilt the loader.
	t.Chdir(filepath.Join(dir, "sealed"))
	want := regexp.MustCompile(`(?m)^sha256:\w+`).FindAllString(string(read("LOADERS")), -1)
	os.WriteFile("out/loader.digest", []byte(want[len(want)-1]+" "+source()), 0o600)
	for _, m := range []*map[string]iam{&c.Rings, &c.Keys, &c.Buckets} {
		if *m == nil {
			*m = map[string]iam{}
		}
	}
	if c.Objects == nil {
		c.Objects = map[string]string{}
	}
	if c.Pools == nil {
		c.Pools = map[string][]fakeProvider{}
	}
	c.Policy.Bindings = append(c.Policy.Bindings, binding{"roles/owner", []string{"user:" + me}})
	r := &run{t: t, dir: dir}
	r.env = append(os.Environ(), "HOME="+dir+"/home", "TMPDIR="+dir+"/tmp", "PATH="+dir+"/bin:"+os.Getenv("PATH"), "AUTHOR_WD="+dir+"/bot", "ARENA_RUNNERS="+dir+"/runners",
		"CLOUD="+dir+"/cloud.json", "STAND_IN=author")
	r.set(func(x *cloud) { *x = c })
	return r
}

func (r *run) cloud() (c cloud) {
	b, _ := os.ReadFile(r.dir + "/cloud.json")
	json.Unmarshal(b, &c)
	return c
}
func (r *run) set(f func(*cloud)) {
	c := r.cloud()
	f(&c)
	b, _ := json.Marshal(c)
	os.WriteFile(r.dir+"/cloud.json", b, 0o600)
}

func (r *run) command(args ...string) *exec.Cmd {
	exe, _ := os.Executable()
	if b := os.Getenv("AUTHOR_BINARY"); b != "" {
		exe = b
	}
	c := exec.Command(exe, args...)
	c.Env = r.env
	return c
}

func (r *run) author(ok bool, args ...string) string {
	r.t.Helper()
	b, err := r.command(args...).CombinedOutput()
	if (err == nil) != ok {
		r.t.Errorf("%v: %v\n%s", args, err, b)
	}
	r.nothingLeft()
	return string(b)
}

// nothingLeft looks for the bot and its environment, as they are, outside the author's own folder.
func (r *run) nothingLeft() {
	r.t.Helper()
	if l, _ := filepath.Glob(r.dir + "/tmp/arena*"); len(l) > 0 {
		r.t.Error("left behind:", l)
	}
	l, _ := filepath.Glob(r.dir + "/home/.arena-bots/*/*/*")
	for _, f := range l {
		if st, _ := os.Stat(f); st.Mode().Perm() != 0o600 {
			r.t.Error("others can read", f, st.Mode())
		}
	}
}

func (r *run) seal(ok bool, more ...string) string {
	r.t.Helper()
	return r.author(ok, append([]string{"seal", "my-bot", "bot", "--project", project, "--operator", "bots@arena-op.iam.gserviceaccount.com", "--yes"}, more...)...)
}

func has(t *testing.T, out string, want ...string) {
	t.Helper()
	for _, w := range want {
		if !strings.Contains(out, w) {
			t.Errorf("it doesn't say %q:\n%s", w, out)
		}
	}
}

// Review finding 1.
func TestNothingIsLeftBehind(t *testing.T) {
	r := start(t, cloud{})
	r.env = append(r.env, "CHECK_FAILS=1")
	has(t, r.author(false, "check", "bot", "--env", "bot.env"), "it made no move")

	r = start(t, cloud{Fail: map[string]string{"print-access-token": "sign in again"}})
	has(t, r.seal(false), "sign in again")

	r = start(t, cloud{})
	r.env = append(r.env, "CHECK_WAITS="+r.dir+"/waiting")
	c := r.command("check", "bot", "--env", "bot.env")
	c.Start()
	for i := 0; ; i++ {
		if _, err := os.Stat(r.dir + "/waiting"); err == nil {
			break
		} else if i > 200 {
			t.Fatal("the check never started")
		}
		time.Sleep(50 * time.Millisecond)
	}
	l, _ := filepath.Glob(r.dir + "/tmp/arena*")
	if len(l) != 1 {
		t.Fatal(l)
	}
	for f, want := range map[string]os.FileMode{l[0]: 0o700, l[0] + "/bot": 0o700, l[0] + "/env": 0o600} {
		if st, err := os.Stat(f); err != nil || st.Mode().Perm() != want {
			t.Errorf("%s: %v %v, want %v", f, st.Mode(), err, want)
		}
	}
	c.Process.Signal(syscall.SIGTERM)
	c.Wait()
	r.nothingLeft()
}

// Review finding 2.
func TestAVersionIsNeverReplaced(t *testing.T) {
	r := start(t, cloud{})
	r.seal(true)
	playing := r.cloud()
	if len(playing.Objects) != 2 {
		t.Fatal(playing.Objects)
	}
	// Another computer, or a new Cloud Shell: nothing here says that there is a version.
	os.RemoveAll(r.dir + "/home/.arena-bots")
	same := func() {
		t.Helper()
		now := r.cloud()
		for o, b := range playing.Objects {
			if now.Objects[o] != b {
				t.Error("replaced", o)
			}
		}
		for p, l := range playing.Pools {
			if fmt.Sprint(now.Pools[p]) != fmt.Sprint(l) {
				t.Error("changed the pool", p)
			}
		}
	}
	r.set(func(c *cloud) {
		for o := range c.Objects {
			c.Objects[o] = "playing"
			playing.Objects[o] = "playing"
		}
	})
	for _, part := range []string{"services list", "keyrings list", "keys list", "providers list"} {
		r.set(func(c *cloud) { c.Fail = map[string]string{part: "503 backend error"} })
		has(t, r.seal(false), "503 backend error")
		same()
	}
	r.set(func(c *cloud) { c.Fail = nil })
	os.RemoveAll(r.dir + "/home/.arena-bots")
	r.seal(true)
	same()
	if c := r.cloud(); len(c.Objects) != 4 {
		t.Error(c.Objects)
	}

	// A salt whose version was never finished stays, and so does a bundle that is there already.
	r = start(t, cloud{})
	os.MkdirAll(r.dir+"/home/.arena-bots/my-bot/v1", 0o700)
	os.WriteFile(r.dir+"/home/.arena-bots/my-bot/v1/sealed.salt", []byte("old"), 0o600)
	r.seal(true)
	if b := read(r.dir + "/home/.arena-bots/my-bot/v1/sealed.salt"); string(b) != "old" {
		t.Error("the old salt is gone")
	}
	r = start(t, cloud{Objects: map[string]string{"gs://author-proj-my-bot-v1/bundle.enc": "playing", "gs://author-proj-my-bot/v1.enc": "playing"}})
	has(t, r.seal(false), "precondition")
}

// A project that was never used: its APIs take a while, and what Google or an organization refuses is said with what to do.
func TestANewProject(t *testing.T) {
	r := start(t, cloud{Early: 6})
	has(t, r.seal(true), "the API isn't ready yet", "uploaded to")
	r = start(t, cloud{Early: 1000})
	has(t, r.seal(false), "has not been used in project")
	if c := r.cloud(); len(c.Keys)+len(c.Buckets)+len(c.Pools) != 0 {
		t.Error("it made something")
	}

	r = start(t, cloud{Fail: map[string]string{"services enable": "FAILED_PRECONDITION: Billing account for project '123' is not found"}})
	has(t, r.seal(false), "nothing was made", "console.cloud.google.com/billing")
	r = start(t, cloud{Fail: map[string]string{"services enable": "PERMISSION_DENIED: Permission denied to enable service"}})
	has(t, r.seal(false), "Owner role on author-proj")
	r = start(t, cloud{Fail: map[string]string{"workload-identity-pools list": "PERMISSION_DENIED: iam.workloadIdentityPools.list"}})
	has(t, r.seal(false), "nothing was made", "Owner role")

	r = start(t, cloud{Fail: map[string]string{"create-oidc": "FAILED_PRECONDITION: Operation denied by org policy: constraints/iam.workloadIdentityPoolProviders"}})
	out := r.seal(false)
	has(t, out, "has 0 providers", "denied by org policy", "outside the organization", "It makes version 2, which is fine for a new bot too", "retire my-bot 1")
	r.set(func(c *cloud) { c.Fail = nil })
	out = r.seal(true)
	has(t, out, "my-bot-v2")
	if strings.Contains(out, "Once that is solved") {
		t.Error(out)
	}
	// A problem before anything was made uses up no number.
	r = start(t, cloud{})
	r.env = append(r.env, "CHECK_FAILS=1")
	if out := r.seal(false); strings.Contains(out, "version 2") {
		t.Error(out)
	}
}

// Review finding 3.
func TestTheAuditLogIsOn(t *testing.T) {
	r := start(t, cloud{Fail: map[string]string{"set-iam-policy": "PERMISSION_DENIED"}})
	has(t, r.seal(false), "the audit log of your keys isn't on")

	kms := func(l ...map[string]any) []map[string]any {
		return []map[string]any{{"service": "cloudkms.googleapis.com", "auditLogConfigs": l}}
	}
	read, write := map[string]any{"logType": "DATA_READ"}, map[string]any{"logType": "DATA_WRITE"}
	// Only half of it is on: the other half is added.
	r = start(t, cloud{Policy: iam{AuditConfigs: kms(write)}})
	has(t, r.seal(true), "turned on the audit log")
	if b, _ := json.Marshal(r.cloud().Policy); !logged(string(b)) {
		t.Errorf("it isn't on: %s", b)
	}
	r = start(t, cloud{Policy: iam{AuditConfigs: kms(read, write)}})
	has(t, r.seal(true), "already on")
	r = start(t, cloud{Policy: iam{AuditConfigs: kms(write, map[string]any{"logType": "DATA_READ", "exemptedMembers": []string{"user:x@example.com"}})}})
	has(t, r.seal(false), "the audit log of your keys isn't on")
}

// Review finding 4.
func TestWhoCanUseTheKey(t *testing.T) {
	other := []string{"user:someone-else@example.com"}
	for _, role := range []string{"roles/cloudkms.cryptoKeyDecrypter", "roles/cloudkms.admin", "roles/iam.workloadIdentityPoolAdmin", "roles/editor", "roles/owner"} {
		r := start(t, cloud{Policy: iam{Bindings: []binding{{role, other}}}})
		has(t, r.seal(false), other[0]+": "+role+" on the project")
		r = start(t, cloud{KMS: true, Rings: map[string]iam{"sealed": {Bindings: []binding{{role, other}}}}})
		has(t, r.seal(false), other[0]+": "+role+" on the key ring")
	}
	r := start(t, cloud{Policy: iam{Bindings: []binding{{"roles/viewer", other}}}})
	has(t, r.seal(true), "checked: ")

	r = start(t, cloud{Policy: iam{Bindings: []binding{{"roles/editor", []string{"serviceAccount:x@y.iam.gserviceaccount.com"}}}}})
	has(t, r.seal(false), "anyone who can act as it")
	kms := "serviceAccount:service-%s@gcp-sa-cloudkms.iam.gserviceaccount.com"
	r = start(t, cloud{Policy: iam{Bindings: []binding{{"roles/cloudkms.admin", []string{fmt.Sprintf(kms, "123")}}}}})
	r.seal(true)
	r = start(t, cloud{Policy: iam{Bindings: []binding{{"roles/cloudkms.admin", []string{fmt.Sprintf(kms, "999")}}}}})
	r.seal(false)
	r = start(t, cloud{Fail: map[string]string{"get-ancestors": "503 try again"}})
	has(t, r.seal(false), "503 try again")
	r = start(t, cloud{Fail: map[string]string{"get-ancestors": "PERMISSION_DENIED"}})
	has(t, r.seal(false), "which you have no right to see")

	r = start(t, cloud{Condition: " || true"})
	has(t, r.seal(false), "the policy isn't the published one")
	r = start(t, cloud{Lax: true})
	has(t, r.seal(false), "has 2 providers")

	// The author's shell has no say in the policy.
	r = start(t, cloud{})
	r.env = append(r.env, "MIN_SWVERSION=1", "AUDIT=0")
	r.seal(true)
	for _, l := range r.cloud().Pools {
		has(t, l[0].Condition, ">= "+minSW)
	}
}

// Review finding 5.
func TestVersionsShareNothing(t *testing.T) {
	r := start(t, cloud{})
	r.seal(true)
	has(t, r.seal(true), "sealed/author retire my-bot 1")
	c := r.cloud()
	if len(c.Pools) != 2 || len(c.Keys) != 2 || len(c.Buckets) != 2 {
		t.Fatalf("%d pools, %d keys, %d buckets", len(c.Pools), len(c.Keys), len(c.Buckets))
	}
	for _, all := range []map[string]iam{c.Keys, c.Buckets} {
		seen := map[string]bool{}
		for n, p := range all {
			if len(p.Bindings) != 1 || seen[p.Bindings[0].Members[0]] {
				t.Error(n, p)
			}
			seen[p.Bindings[0].Members[0]] = true
		}
	}
	r.author(true, "retire", "my-bot", "1", "--project", project, "--yes")
	c = r.cloud()
	if len(c.Pools["my-bot-v2"]) != 1 || len(c.Pools) != 1 || len(c.Buckets) != 1 || len(c.Objects) != 2 || len(c.Keys) != 1 {
		t.Error(c)
	}
}

// A new loader: the same version, bundle and commitment, and first both loaders, then only the new one.
func TestMoveToANewLoader(t *testing.T) {
	r := start(t, cloud{})
	sealed := r.seal(true)
	made := r.cloud()
	policy := func() string { return strings.Join(strings.Fields(r.cloud().Pools["my-bot-v1"][0].Condition), " ") }
	first := policy()
	old := regexp.MustCompile(`sha256:[0-9a-f]{64}`).FindString(first)
	renew := "sha256:" + strings.Repeat("5", 64)
	args := []string{"move", "my-bot", "1", "--project", project, "--yes"}
	has(t, r.author(true, args...), "nothing to change")

	loaders := string(read("LOADERS")) + renew + " " + strings.Repeat("a", 40) + " 2027-01-01 a new one\n"
	os.Remove(r.dir + "/sealed/LOADERS")
	os.WriteFile(r.dir+"/sealed/LOADERS", []byte(loaders), 0o644)
	os.WriteFile("out/loader.digest", []byte(renew+" "+source()), 0o600)
	os.Rename(r.dir+"/home/.arena-bots", r.dir+"/kept") // another computer
	has(t, r.author(true, args...), "It is still version 1", renew, "sealed/author move my-bot 1 --done", "the two blocks you entered before")
	if got := policy(); got != strings.Replace(first, "'"+old+"'", "'"+old+"', '"+renew+"'", 1) {
		t.Error(got)
	}
	has(t, r.author(true, append(args, "--done")...), "can run in "+renew)
	if got := policy(); got != strings.Replace(first, old, renew, 1) {
		t.Error(got)
	}
	now := r.cloud()
	if fmt.Sprint(now.Objects, now.Keys, now.Buckets) != fmt.Sprint(made.Objects, made.Keys, made.Buckets) {
		t.Error("more than the policy changed")
	}

	// With the version's folder it prints seal's two blocks again, and only the loader differs.
	os.Rename(r.dir+"/kept", r.dir+"/home/.arena-bots")
	cut := func(s string) string {
		_, s, _ = strings.Cut(s, "Paste these two blocks")
		return s[:strings.LastIndex(s, "}")+1]
	}
	if got, want := cut(r.author(true, args...)), strings.Replace(cut(sealed), old, renew, 1); got != want || !strings.Contains(got, "abc") {
		t.Errorf("%s\nnot\n%s", got, want)
	}

	r.set(func(c *cloud) { c.Pools["my-bot-v1"][0].Condition += " || true" })
	has(t, r.author(false, args...), "isn't as it was made")
}

// Whoever has the folder of a version can show that its commitment is this bot's.
func TestTheProofIsKept(t *testing.T) {
	r := start(t, cloud{})
	has(t, r.seal(true, "--env", "bot.env"), "the program that was sealed")
	dir := r.dir + "/home/.arena-bots/my-bot/v1/"
	if sum(read(dir+"bot")) != sum(read(r.dir+"/bot/bot")) || string(read(dir+"env")) != "API_TOKEN=supersecret\n" {
		t.Error("not what was sealed")
	}
	var v version
	json.Unmarshal(read(dir+"version.json"), &v)
	if v.Program != sum(read(dir+"bot")) || v.Env != sum(read(dir+"env")) {
		t.Error(v)
	}
}

func TestANewPoolTakesAMoment(t *testing.T) {
	r := start(t, cloud{Slow: 3})
	r.env = append(r.env, "GRANT_WAIT=0")
	r.seal(true)
	r = start(t, cloud{Slow: 1000})
	r.env = append(r.env, "GRANT_WAIT=0")
	has(t, r.seal(false), "the setup failed", "Requested entity was not found")
}

func TestRetireGoesOnAfterAFailure(t *testing.T) {
	retire := []string{"retire", "my-bot", "1", "--project", project, "--yes"}
	for _, part := range []string{"pools delete", "storage rm", "versions destroy", "pools list", "buckets list"} {
		r := start(t, cloud{})
		r.seal(true)
		r.set(func(c *cloud) { c.Fail = map[string]string{part: "503 try again"} })
		has(t, r.author(false, retire...), "Run this again")
		r.set(func(c *cloud) { c.Fail = nil })
		r.author(true, retire...)
		if c := r.cloud(); len(c.Pools)+len(c.Buckets)+len(c.Keys)+len(c.Objects) != 0 {
			t.Error(part, c)
		}
		r.author(true, retire...)
	}
}

func TestTheHintKeepsTheOptions(t *testing.T) {
	r := start(t, cloud{})
	has(t, r.author(true, "check", "bot", "--env", "bot.env"), "seal NAME bot --env bot.env")
	has(t, r.seal(true), "no second copy", "1. Public.", "2. Where your sealed bot is", "ID becomes public")
}

// The arena may seal a bot it wrote in its own project, only when it says so, and with nobody else near the key.
func TestTheArenasOwnBot(t *testing.T) {
	const bots, runner = "serviceAccount:bots@author-proj.iam.gserviceaccount.com", "serviceAccount:runner@author-proj.iam.gserviceaccount.com"
	here := func(r *run, ok bool, more ...string) string {
		t.Helper()
		return r.seal(ok, append([]string{"--operator", strings.TrimPrefix(bots, "serviceAccount:")}, more...)...)
	}
	usual := func(more ...binding) cloud {
		return cloud{KMS: true, Policy: iam{Bindings: append([]binding{{"roles/logging.logWriter", []string{bots, runner}}}, more...)}}
	}
	none := func(r *run) {
		t.Helper()
		if c := r.cloud(); len(c.Objects) != 0 {
			t.Error("sealed anyway:", c.Objects)
		}
	}
	r := start(t, usual())
	has(t, here(r, false), "is the arena's own project")
	if c := r.cloud(); len(c.Keys)+len(c.Pools)+len(c.Buckets) != 0 {
		t.Error("it made something", c)
	}
	// Nowhere else does it do anything.
	r = start(t, cloud{})
	has(t, r.seal(false, "--arena-own-bot"), "isn't that. Leave it out")

	r = start(t, usual())
	r.set(func(c *cloud) { c.Keys["other-kek"] = iam{Bindings: []binding{{"roles/owner", []string{"x"}}}} })
	here(r, true, "--arena-own-bot")
	c := r.cloud()
	if len(c.Objects) != 2 || fmt.Sprint(c.Keys["other-kek"]) != "{[{roles/owner [x]}] []}" {
		t.Error(c)
	}
	if k := c.Keys["my-bot-v1"].Bindings; len(k) != 1 || len(k[0].Members) != 1 || !strings.HasPrefix(k[0].Members[0], "principalSet:") {
		t.Error("more than the pool has the key:", k)
	}
	has(t, c.Pools["my-bot-v1"][0].Condition, "project_id == 'author-proj'", "env.BUNDLE == 'gs://author-proj-my-bot-v1/bundle'")
	move := []string{"move", "my-bot", "1", "--project", project, "--yes"}
	has(t, r.author(false, move...), "on your whole project")
	has(t, r.author(true, append(move, "--arena-own-bot")...), "nothing to change")

	// Whoever reaches the key is named, and it stops, without --yes too: there is no question to say yes to.
	for _, who := range []string{bots, runner, "user:someone-else@example.com"} {
		for _, role := range []string{"roles/cloudkms.cryptoKeyDecrypter", "roles/cloudkms.admin", "roles/iam.workloadIdentityPoolAdmin", "roles/editor", "roles/owner"} {
			r = start(t, usual(binding{role, []string{who}}))
			has(t, here(r, false, "--arena-own-bot"), who+": "+role+" on the project", "nobody else may")
			none(r)
		}
		r = start(t, usual())
		r.set(func(c *cloud) {
			c.Rings["sealed"] = iam{Bindings: []binding{{"roles/cloudkms.cryptoKeyDecrypter", []string{who}}}}
		})
		has(t, here(r, false, "--arena-own-bot"), who+": roles/cloudkms.cryptoKeyDecrypter on the key ring")
		none(r)
	}
	for _, role := range []string{"roles/storage.objectViewer", "roles/secretmanager.secretAccessor"} {
		r = start(t, usual(binding{role, []string{runner}}))
		has(t, here(r, false, "--arena-own-bot"), runner+" has "+role)
		none(r)
	}
	r = start(t, usual(binding{"roles/logging.logWriter", []string{"allUsers"}}))
	has(t, here(r, false, "--arena-own-bot"), "allUsers has")
	none(r)
	// The published policy is still compared word for word.
	x := usual()
	x.Condition = " || true"
	r = start(t, x)
	has(t, here(r, false, "--arena-own-bot"), "the policy isn't the published one")
	none(r)
}

// Ubuntu blocks an image's sandbox: say so before anything is built. A single program is still checked.
func TestASystemThatBlocksTheSandbox(t *testing.T) {
	r := start(t, cloud{})
	r.env = append(r.env, "USERNS_LIMIT="+r.dir+"/limit")
	os.WriteFile(r.dir+"/limit", []byte("1\n"), 0o600)
	has(t, r.author(false, "check", "."), "Nothing is wrong with your bot", "shell.cloud.google.com")
	has(t, r.author(false, "seal", "my-bot", "."), "Nothing is wrong with your bot")
	r.author(true, "check", "bot")
	os.WriteFile(r.dir+"/limit", []byte("0\n"), 0o600)
	if out := r.author(false, "check", "."); strings.Contains(out, "blocks the sandbox") {
		t.Error(out)
	}
}

// The season has no fog, so a bot that can't play in it is told so and can still be sealed.
func TestFogIsOnlyAWarning(t *testing.T) {
	r := start(t, cloud{})
	r.env = append(r.env, "FOG_FAILS=1")
	has(t, r.author(true, "check", "bot"), "warning: the bot failed the check, in fog", "The season has no fog", "To get it verified, seal it")
}

func TestTooManyRequests(t *testing.T) {
	r := start(t, cloud{Busy: 3})
	has(t, r.seal(true), "too many requests")
	r = start(t, cloud{Fail: map[string]string{"services list": "HTTPError 429: Quota exceeded"}})
	has(t, r.seal(false), "429")
}

// A file of the output holds the two blocks and nothing else.
func TestOnlyTheBlocksGoToStdout(t *testing.T) {
	r := start(t, cloud{})
	seal := []string{"seal", "my-bot", "bot", "--project", project, "--operator", "bots@arena-op.iam.gserviceaccount.com", "--yes"}
	for _, args := range [][]string{seal, {"move", "my-bot", "1", "--project", project, "--yes"}} {
		b, err := r.command(args...).Output()
		if err != nil {
			t.Fatal(err)
		}
		d := json.NewDecoder(strings.NewReader(string(b)))
		for _, want := range []string{"verified", "launch"} {
			var m map[string]any
			if err := d.Decode(&m); err != nil || m[want] == nil {
				t.Fatalf("%v: %v in\n%s", want, err, b)
			}
		}
		if d.More() {
			t.Errorf("more than the blocks:\n%s", b)
		}
	}
}
