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
	"time"
)

const region, ring = "us-central1", "sealed"

// gcloud runs one command in the author's project.
func gcloud(project string, args ...string) (string, error) {
	if project != "" {
		args = append(args, "--project", project)
	}
	c := exec.Command("gcloud", append(args, "--quiet")...)
	var errs strings.Builder
	c.Stderr = &errs
	b, err := c.Output()
	if err != nil {
		return "", fmt.Errorf("gcloud %s: %s", strings.Join(args[:min(3, len(args))], " "), strings.TrimSpace(errs.String()))
	}
	return strings.TrimSpace(string(b)), nil
}

// operator gives the project and the service account of the arena's bot VMs: your key's policy names both.
func operator(account string) (project, sa string) {
	m := regexp.MustCompile(`^[a-z0-9-]+@([a-z0-9-]+)\.iam\.gserviceaccount\.com$`).FindStringSubmatch(account)
	if m == nil {
		stop("which account do the arena's bot VMs run as? Your key's policy names it. Add --operator ACCOUNT, as the arena's operator gave it to you.")
	}
	return m[1], account
}

// preflight finds the author's project and checks that they can use it, before anything slow.
func preflight(o options, opProject string) (project string) {
	if _, err := exec.LookPath("gcloud"); err != nil {
		stop("this needs gcloud (https://cloud.google.com/sdk/docs/install). Google Cloud Shell has it: https://shell.cloud.google.com")
	}
	who, err := gcloud("", "auth", "list", "--filter=status:ACTIVE", "--format=value(account)")
	if err != nil || who == "" {
		stop("nobody is signed in to Google Cloud here. Run: gcloud auth login")
	}
	project = o.project
	if project == "" {
		project = os.Getenv("DEVSHELL_PROJECT_ID")
	}
	if project == "" {
		project, _ = gcloud("", "config", "get-value", "project")
	}
	if project == "" || project == "(unset)" {
		list, _ := gcloud("", "projects", "list", "--format=value(projectId)")
		stop("which Google Cloud project? Add --project ID. It's best to use one that holds nothing else.\nYours: %s\nA new one: https://console.cloud.google.com/projectcreate", strings.Join(strings.Fields(list), ", "))
	}
	if project == opProject {
		stop("%s is the arena's own project. Use yours: the point is that we can't reach your key.", project)
	}
	if _, err := gcloud(project, "projects", "describe", project, "--format=value(projectNumber)"); err != nil {
		stop("%s can't use the project %s (or it doesn't exist; check the ID, which isn't its name).\n%v", who, project, err)
	}
	if on, err := gcloud("", "billing", "projects", "describe", project, "--format=value(billingEnabled)"); err != nil {
		say("       note: couldn't see whether billing is on: %v", err)
	} else if !strings.EqualFold(on, "true") {
		stop("%s has no billing account, and Cloud KMS needs one (about 6 cents a month a bot). Turn it on: https://console.cloud.google.com/billing/linkedaccount?project=%s", project, project)
	}
	step("signed in as %s, project %s", who, project)
	return project
}

type version struct {
	Version    int    `json:"version"`
	Project    string `json:"project"`
	Bundle     string `json:"bundle"`
	KMSKey     string `json:"kms_key"`
	WIP        string `json:"wip"`
	Commitment string `json:"commitment"`
	Ciphertext string `json:"ciphertext"`
	Loader     string `json:"loader"`
	Since      string `json:"since"`
	Salt       string `json:"salt_file"`
}

func home(name string) string {
	h, err := os.UserHomeDir()
	if err != nil {
		stop("%v", err)
	}
	return filepath.Join(h, ".arena-bots", name)
}

func versions(name string) (list []version) {
	files, _ := filepath.Glob(filepath.Join(home(name), "v*", "version.json"))
	for _, f := range files {
		var v version
		if json.Unmarshal(read(f), &v) == nil {
			list = append(list, v)
		}
	}
	slices.SortFunc(list, func(a, b version) int { return a.Version - b.Version })
	return list
}

func checkName(name string) {
	if !regexp.MustCompile(`^[a-z][a-z0-9-]{1,18}[a-z0-9]$`).MatchString(name) || strings.HasPrefix(name, "gcp-") {
		stop("the bot's name must be 3 to 20 of a-z, 0-9 and -, starting with a letter. It becomes public.")
	}
}

func seal(name, path string, o options) {
	checkName(name)
	machine()
	opProject, opAccount := operator(o.operator)
	project := preflight(o, opProject)
	pool, key, bucket := name+"-pool", name+"-kek", project+"-"+name
	if len(bucket) > 63 {
		stop("the bucket's name, %s, would be over 63 characters. Use a shorter name for the bot.", bucket)
	}
	// Each version has its own bundle and provider, so the old one keeps playing until the new one is entered. The
	// project knows them even if this computer doesn't.
	n := 1
	for _, v := range versions(name) {
		n = max(n, v.Version+1)
	}
	if list, err := gcloud(project, "iam", "workload-identity-pools", "providers", "list", "--location", "global", "--workload-identity-pool", pool, "--show-deleted", "--format=value(name.basename())"); err == nil {
		for _, p := range strings.Fields(list) {
			var k int
			if _, err := fmt.Sscanf(p, name+"-v%d", &k); err == nil {
				n = max(n, k+1)
			}
		}
	}
	provider := fmt.Sprintf("%s-v%d", name, n)
	bundle := fmt.Sprintf("gs://%s/v%d", bucket, n)
	if !o.yes {
		what := "In " + project + " this makes a key, a bucket and an identity pool for " + name + ", and turns on the whole project's audit log of key use, for about 6 cents a month."
		if n > 1 {
			what = fmt.Sprintf("This makes version %d of %s in %s. A new version is a new entry with a new rating.", n, name, project)
		}
		if a := ask(what + "\nGo on? [Y/n]"); a != "" && a != "y" && a != "yes" {
			stop("nothing was made.")
		}
	}
	bot := prepare(path, o)
	digest := check(bot, o)

	dir := filepath.Join(home(name), fmt.Sprintf("v%d", n))
	if err := os.MkdirAll(dir, 0o700); err != nil {
		stop("%v", err)
	}
	step("setting up %s: the key, the bucket and the policy that releases the key only to the loader", project)
	apis := []string{"cloudkms.googleapis.com", "iam.googleapis.com", "iamcredentials.googleapis.com", "sts.googleapis.com", "storage.googleapis.com"}
	if _, err := gcloud(project, append([]string{"services", "enable"}, apis...)...); err != nil {
		stop("%v", err)
	}
	before, err := gcloud(project, "projects", "get-iam-policy", project, "--format=json")
	if err != nil {
		stop("%v", err)
	}
	setup := exec.Command("./owner-setup.sh")
	setup.Env = append(os.Environ(), "PROJECT="+project, "REGION="+region, "RING="+ring, "KEY="+key, "POOL="+pool, "PROVIDER="+provider, "BUNDLE="+bundle, "DIGEST="+digest,
		"OPERATOR_PROJECT="+opProject, "OPERATOR_SA="+opAccount)
	out, err := setup.CombinedOutput()
	os.WriteFile(filepath.Join(dir, "setup.log"), out, 0o600)
	after, perr := gcloud(project, "projects", "get-iam-policy", project, "--format=json")
	if perr != nil {
		stop("%v", perr)
	}
	if strings.Contains(before, "cloudkms.googleapis.com") {
		step("the audit log of your keys was already on")
	} else {
		step("turned on the audit log of your keys, a setting of the whole project %s: each time a key is used, you get a line", project)
	}
	if a, b := grants(before), grants(after); a != b {
		os.WriteFile(filepath.Join(dir, "policy-before.json"), []byte(before), 0o600)
		stop("the project's own IAM grants changed during the setup, which this doesn't do. Nothing was sealed. If you or someone else didn't change them, compare them with %s.",
			filepath.Join(dir, "policy-before.json"))
	}
	tail := func() string { s := string(out); return s[max(0, len(s)-2500):] }
	if err != nil {
		stop("the setup failed:\n%s", tail())
	}
	v := version{Version: n, Project: project, Bundle: bundle, Loader: digest, Since: time.Now().UTC().Format("2006-01-02")}
	for _, l := range strings.Split(string(out), "\n") {
		if x, ok := strings.CutPrefix(l, "KMS_KEY="); ok {
			v.KMSKey = x
		} else if x, ok := strings.CutPrefix(l, "WIP="); ok {
			v.WIP = x
		}
	}
	// owner-setup.sh goes on past an error, so look at what is there.
	if why := audit(project, key, bucket, pool, provider, bundle, digest, opProject); why != "" {
		stop("the setup isn't right, so nothing was sealed: %s\n%s", why, tail())
	}
	step("checked: only the pool can use the key, and nobody but you and the pool can read the bucket")

	exe := filepath.Join(dir, "bot")
	if err := os.WriteFile(exe, bot, 0o700); err != nil {
		stop("%v", err)
	}
	defer os.Remove(exe)
	token, err := gcloud("", "auth", "print-access-token")
	if err != nil {
		stop("%v", err)
	}
	args := []string{"run", "./seal", "-key", v.KMSKey, "-bot", exe, "-out", filepath.Join(dir, "sealed")}
	if o.env != "" {
		args = append(args, "-env", o.env)
	}
	c := exec.Command("go", args...)
	c.Env = append(os.Environ(), "TOKEN="+token)
	out, err = c.CombinedOutput()
	if err != nil {
		os.Remove(exe)
		stop("sealing failed:\n%s", out)
	}
	for _, l := range strings.Split(string(out), "\n") {
		if w := strings.Fields(l); len(w) == 2 && w[0] == "commitment" {
			v.Commitment = "sha256:" + w[1]
		} else if len(w) == 2 && w[0] == "ciphertext_sha256" {
			v.Ciphertext = "sha256:" + w[1]
		}
	}
	v.Salt = filepath.Join(dir, "sealed.salt")
	step("sealed (%d MB)", len(bot)>>20)
	for _, x := range []string{"enc", "dek"} {
		if _, err := gcloud(project, "storage", "cp", filepath.Join(dir, "sealed."+x), bundle+"."+x); err != nil {
			os.Remove(exe)
			stop("%v", err)
		}
	}
	step("uploaded to %s", bundle)
	b, _ := json.MarshalIndent(v, "", " ")
	if err := os.WriteFile(filepath.Join(dir, "version.json"), append(b, '\n'), 0o600); err != nil {
		stop("%v", err)
	}
	os.Remove(exe)

	say(`
Your salt is in %s
It is yours alone: never send it to anyone, us included. With it you can prove one day which bot this was. If
you lose it the bot still plays, but nothing can prove that any more, and the only way back is a new
version: a new entry with a new rating.`, v.Salt)
	secret := fmt.Sprintf("%s-v%d-salt", name, n)
	want := o.backup
	if want == "" && !o.yes {
		if a := ask("Keep a second copy in your own project's Secret Manager? (Cloud Shell deletes files left for 120 days.) [Y/n]"); a == "" || a == "y" || a == "yes" {
			want = "yes"
		}
	}
	if want == "yes" {
		_, err := gcloud(project, "services", "enable", "secretmanager.googleapis.com")
		if err == nil {
			_, err = gcloud(project, "secrets", "create", secret, "--replication-policy", "automatic", "--data-file", v.Salt)
		}
		if err != nil {
			say("That didn't work, so keep the file safe yourself: %v", err)
		} else {
			say("Saved as the secret %s in %s. Only people with access to that project can read it.", secret, project)
		}
	}
	entry, _ := json.MarshalIndent(map[string]any{
		"name":     name,
		"version":  n,
		"verified": map[string]any{"sealed": true, "commitment": v.Commitment, "ciphertext": v.Ciphertext, "loader": v.Loader, "since": v.Since},
		"launch":   map[string]any{"bundle": v.Bundle, "kms_key": v.KMSKey, "wip": v.WIP},
	}, "", " ")
	say("\nDone in %.0f seconds. Send us this, and nothing else (how: docs/submitting.md, \"Getting verified\"):\n\n%s\n", time.Since(began).Seconds(), entry)
	if n > 1 {
		say("Version %d plays until we enter this one. After that: sealed/author retire %s %d", n-1, name, n-1)
	}
}

// grants is a project's IAM policy without its audit settings and etag, in one fixed order.
func grants(policy string) string {
	var p struct{ Bindings []map[string]any }
	if err := json.Unmarshal([]byte(policy), &p); err != nil {
		stop("the project's IAM policy: %v", err)
	}
	var list []string
	for _, b := range p.Bindings {
		if m, ok := b["members"].([]any); ok {
			slices.SortFunc(m, func(x, y any) int { return strings.Compare(fmt.Sprint(x), fmt.Sprint(y)) })
		}
		j, _ := json.Marshal(b)
		list = append(list, string(j))
	}
	slices.Sort(list)
	return strings.Join(list, "\n")
}

// audit looks at the key, the bucket and the policy as they are now: "" or what is wrong.
func audit(project, key, bucket, pool, provider, bundle, digest, opProject string) string {
	number, err := gcloud(project, "projects", "describe", project, "--format=value(projectNumber)")
	if err != nil {
		return err.Error()
	}
	member := "principalSet://iam.googleapis.com/projects/" + number + "/locations/global/workloadIdentityPools/" + pool + "/*"
	type policy struct {
		Bindings []struct {
			Role    string
			Members []string
		}
	}
	get := func(args ...string) (p policy, err error) {
		s, err := gcloud(project, append(args, "--format=json")...)
		if err == nil {
			err = json.Unmarshal([]byte(s), &p)
		}
		return p, err
	}
	p, err := get("kms", "keys", "get-iam-policy", key, "--location", region, "--keyring", ring)
	if err != nil {
		return err.Error()
	}
	found := false
	for _, b := range p.Bindings {
		for _, m := range b.Members {
			if m != member || b.Role != "roles/cloudkms.cryptoKeyDecrypter" {
				return fmt.Sprintf("%s has %s on the key %s. Only the pool should: remove it.", m, b.Role, key)
			}
			found = true
		}
	}
	if !found {
		return "the pool can't use the key"
	}
	// The name of a bucket is shared with everyone: make sure this one is the author's.
	mine, err := gcloud(project, "storage", "buckets", "list", "--filter=name="+bucket, "--format=value(name)")
	if err != nil {
		return err.Error()
	}
	if mine != bucket {
		return "the bucket " + bucket + " isn't in your project. Someone else may have that name: use another name for the bot."
	}
	if p, err = get("storage", "buckets", "get-iam-policy", "gs://"+bucket); err != nil {
		return err.Error()
	}
	found = false
	for _, b := range p.Bindings {
		for _, m := range b.Members {
			own := strings.HasPrefix(b.Role, "roles/storage.legacy") && slices.Contains([]string{"projectOwner:" + project, "projectEditor:" + project, "projectViewer:" + project}, m)
			if m == member && b.Role == "roles/storage.objectViewer" {
				found = true
			} else if !own {
				return fmt.Sprintf("%s has %s on the bucket %s. Only the pool should: remove it.", m, b.Role, bucket)
			}
		}
	}
	if !found {
		return "the pool can't read the bucket"
	}
	if p, err = get("projects", "get-iam-policy", project); err != nil {
		return err.Error()
	}
	for _, b := range p.Bindings {
		for _, m := range b.Members {
			if strings.HasSuffix(m, "@"+opProject+".iam.gserviceaccount.com") || m == "allUsers" || m == "allAuthenticatedUsers" {
				return fmt.Sprintf("%s has %s on your whole project. Remove it: nothing of the arena's, and not everyone, should have any.", m, b.Role)
			}
		}
	}
	c, err := gcloud(project, "iam", "workload-identity-pools", "providers", "describe", provider, "--location", "global", "--workload-identity-pool", pool, "--format=value(attributeCondition)")
	if err != nil {
		return err.Error()
	}
	for _, want := range []string{"image_digest in ['" + digest + "']", "env.BUNDLE == '" + bundle + "'", "'CONFIDENTIAL_SPACE'", "'disabled-since-boot'", "project_id == '" + opProject + "'"} {
		if !strings.Contains(c, want) {
			return "the policy doesn't have the clause " + want
		}
	}
	return ""
}

// retire stops a version: its policy goes, so its key is never released again, and so does its bundle.
func retire(name, which string, o options) {
	checkName(name)
	n := strings.TrimPrefix(which, "v")
	if !regexp.MustCompile(`^[1-9][0-9]{0,3}$`).MatchString(n) {
		stop("VERSION is a number, like 1.")
	}
	project := preflight(o, "")
	if !o.yes {
		if a := ask(fmt.Sprintf("Version %s of %s can't play again after this. Go on? [y/N]", n, name)); a != "y" && a != "yes" {
			stop("nothing was changed.")
		}
	}
	if _, err := gcloud(project, "iam", "workload-identity-pools", "providers", "delete", name+"-v"+n, "--location", "global", "--workload-identity-pool", name+"-pool"); err != nil {
		stop("%v", err)
	}
	bundle := "gs://" + project + "-" + name + "/v" + n
	if _, err := gcloud(project, "storage", "rm", bundle+".enc", bundle+".dek"); err != nil {
		stop("the version is stopped, but its files are still there: %v", err)
	}
	step("version %s of %s is retired. Its salt stays where it is: keep it, for the games it played.", n, name)
}
