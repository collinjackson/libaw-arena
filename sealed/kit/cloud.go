package main

import (
	"encoding/json"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"time"
)

const region, ring = "us-central1", "sealed"

// Google refuses a request for a while when a project sends too many, without having done any of it.
var quota = regexp.MustCompile(`\b429\b|RESOURCE_EXHAUSTED|RATE_LIMIT_EXCEEDED`)
var quotaWait = 20 * time.Second

// For some minutes after an API was turned on, Google can still answer that it is off.
var notYet = regexp.MustCompile(`SERVICE_DISABLED|accessNotConfigured|has not been used in project|it is disabled`)
var turnedOn bool // whether seal has just turned the APIs on

// advice is what to do about an error of Google's that an author can do something about.
func advice(project, text string) string {
	low := strings.ToLower(text)
	any := func(l ...string) bool {
		return slices.ContainsFunc(l, func(s string) bool { return strings.Contains(low, s) })
	}
	switch {
	case any("constraints/", "organization policy", "org policy", "orgpolicy"):
		return fmt.Sprintf("\n\nA policy of the organization that %s is in forbids this. Use a project outside the organization, such as one made with a personal Google account, or ask whoever runs it to allow it.", project)
	case any("billing"):
		return "\n\nCheck that billing is on and the account is open: https://console.cloud.google.com/billing/linkedaccount?project=" + project
	case any("permission_denied", "does not have permission", "permission denied", "forbidden"):
		return fmt.Sprintf("\n\nYour account needs the Owner role on %s: https://console.cloud.google.com/iam-admin/iam?project=%s", project, project)
	}
	return ""
}

// errorsOf is the lines of gcloud's output that say what went wrong, for a setup that went on after one.
func errorsOf(out string) string {
	var l []string
	for _, x := range strings.Split(out, "\n") {
		if strings.Contains(x, "ERROR:") && !slices.Contains(l, x) {
			l = append(l, x)
		}
	}
	if len(l) == 0 {
		return ""
	}
	return "\nGoogle said during the setup:\n" + strings.Join(l, "\n")
}

// gcloud runs one command in the author's project.
func gcloud(project string, args ...string) (string, error) {
	if project != "" {
		args = append(args, "--project", project)
	}
	var b []byte
	var errs strings.Builder
	var err error
	for try, early := 1, 0; ; try++ {
		errs.Reset()
		c := exec.Command("gcloud", append(args, "--quiet")...)
		c.Stderr = &errs
		if b, err = c.Output(); err == nil {
			break
		}
		if turnedOn && early < 15 && notYet.MatchString(errs.String()) {
			step("the API isn't ready yet; trying again in %.0f seconds", quotaWait.Seconds())
			time.Sleep(quotaWait)
			try, early = try-1, early+1
			continue
		}
		if try == 5 || !quota.MatchString(errs.String()) {
			break
		}
		step("Google says there were too many requests; trying again in %.0f seconds", quotaWait.Seconds())
		time.Sleep(quotaWait)
	}
	if err != nil {
		return "", fmt.Errorf("gcloud %s: %s", strings.Join(args[:min(3, len(args))], " "), strings.TrimSpace(errs.String()))
	}
	return strings.TrimSpace(string(b)), nil
}

const signup = "https://battlelab.tv/bots"

// operator gives the project and the service account of the arena's bot VMs: your key's policy names both.
func operator(account string) (project, sa string) {
	m := regexp.MustCompile(`^[a-z0-9-]+@([a-z0-9-]+)\.iam\.gserviceaccount\.com$`).FindStringSubmatch(account)
	if m == nil {
		stop("which account do the arena's bot VMs run as? Your key's policy names it. %s shows it once you're signed in: add --operator ACCOUNT.", signup)
	}
	return m[1], account
}

// checkOwn keeps --arena-own-bot to the one place it is for: a bot of the arena's, in the arena's project.
func checkOwn(o options, project, opProject string) {
	if o.own && project != opProject {
		stop("--arena-own-bot is only for a bot the arena itself wrote, in the arena's own project, and %s isn't that. Leave it out.", project)
	}
}

// preflight finds the author's project and checks that they can use it, before anything slow.
func preflight(o options, opProject string) (project, who string) {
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
		stop("which Google Cloud project? Add --project ID. It needs billing on, and it's best to use one that holds nothing else. Its ID becomes public.\nYours: %s\nA new one: https://console.cloud.google.com/projectcreate", strings.Join(strings.Fields(list), ", "))
	}
	if opProject != "" {
		checkOwn(o, project, opProject)
	}
	if project == opProject && !o.own {
		stop("%s is the arena's own project. Use yours: the point is that we can't reach your key.", project)
	}
	if _, err := gcloud(project, "projects", "describe", project, "--format=value(projectNumber)"); err != nil {
		stop("%s can't use the project %s (or it doesn't exist; check the ID, which isn't its name).\n%v", who, project, err)
	}
	if on, err := gcloud("", "billing", "projects", "describe", project, "--format=value(billingEnabled)"); err != nil {
		say("       note: couldn't see whether billing is on: %v", err)
	} else if !strings.EqualFold(on, "true") {
		stop("%s has no billing account, and Cloud KMS needs one (about 6 cents a month for each version of a bot). Turn it on: https://console.cloud.google.com/billing/linkedaccount?project=%s", project, project)
	}
	step("signed in as %s, project %s", who, project)
	return project, who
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
	// What the commitment is made of besides the salt, and how the program was packed.
	Program string `json:"program_sha256"`
	Env     string `json:"env_sha256"`
	Runner  string `json:"runner_sha256,omitempty"`
	Commit  string `json:"libaw_arena_commit,omitempty"`
}

func home(name string) string {
	h, err := os.UserHomeDir()
	if err != nil {
		stop("%v", err)
	}
	return filepath.Join(h, ".arena-bots", name)
}

func checkName(name string) {
	if !regexp.MustCompile(`^[a-z][a-z0-9-]{1,18}[a-z0-9]$`).MatchString(name) || strings.HasPrefix(name, "gcp-") {
		stop("the bot's name must be 3 to 20 of a-z, 0-9 and -, starting with a letter. It becomes public.")
	}
}

// The names of one version. Each has its own key, pool and bucket: whoever the policy of one version lets in
// can do nothing with another.
func id(name string, n int) string                { return fmt.Sprintf("%s-v%d", name, n) }
func bucketOf(project, name string, n int) string { return project + "-" + id(name, n) }

// taken is the last version number that has been used, here or in the project. A key's name stays in its
// project for good, even once the key is destroyed. Anything that can't be read stops it: a wrong guess
// would put a new bot in the place of one that is playing.
func taken(project, name string) (last int) {
	see := func(s, prefix string) {
		if m := regexp.MustCompile(`^` + regexp.QuoteMeta(prefix) + `v([0-9]+)$`).FindStringSubmatch(s); m != nil {
			n, _ := strconv.Atoi(m[1])
			last = max(last, n)
		}
	}
	dirs, err := os.ReadDir(home(name))
	if err != nil && !os.IsNotExist(err) {
		stop("%v", err)
	}
	for _, d := range dirs {
		see(d.Name(), "")
	}
	list := func(args ...string) []string {
		out, err := gcloud(project, args...)
		if err != nil {
			stop("couldn't see which versions of %s there are already, so nothing was sealed. Try again.\n%v%s", name, err, advice(project, err.Error()))
		}
		return strings.Fields(out)
	}
	if len(list("services", "list", "--enabled", "--filter=config.name=cloudkms.googleapis.com", "--format=value(config.name)")) == 0 {
		return last // no key can have been made
	}
	for _, r := range list("kms", "keyrings", "list", "--location", region, "--format=value(name)") {
		if filepath.Base(r) != ring {
			continue
		}
		for _, k := range list("kms", "keys", "list", "--location", region, "--keyring", ring, "--format=value(name)") {
			see(filepath.Base(k), name+"-")
		}
	}
	return last
}

func seal(name, path string, o options) {
	checkName(name)
	machine()
	namespaces(path)
	opProject, opAccount := operator(o.operator)
	project, who := preflight(o, opProject)
	// The old version keeps playing until the new one is entered. A number is never used twice, even if its
	// sealing failed.
	n := taken(project, name) + 1
	what := fmt.Sprintf("Sealing lets the arena run your bot, and so verify that it picks its own moves, without being able to read it.\nIn %s this turns on five Google APIs (Cloud KMS, IAM, IAM Credentials, STS and Storage) and the whole project's audit log of key use, and makes a key, a bucket and an identity pool for %s, for about 6 cents a month, until you retire it. The project's ID becomes public: the record of each ranked game names it, and where the sealed bot is, which doesn't let anyone read the bot.", project, id(name, n))
	if n > 1 {
		what += " If an earlier version is in ranked play, the new one plays placement games again, starting from its rating."
	}
	if o.yes {
		say("%s", what)
	} else if a := ask(what + "\nGo on? [Y/n]"); a != "" && a != "y" && a != "yes" {
		stop("nothing was made.")
	}
	step("turning on the APIs")
	if _, err := gcloud(project, "services", "enable", "cloudkms.googleapis.com", "iam.googleapis.com", "iamcredentials.googleapis.com", "sts.googleapis.com", "storage.googleapis.com"); err != nil {
		stop("couldn't turn on the APIs, so nothing was made.\n%v%s", err, advice(project, err.Error()))
	}
	turnedOn = true
	// The setup uses these two by itself: wait for them here, before anything is made.
	for _, l := range [][]string{{"iam", "workload-identity-pools", "list", "--location", "global"}, {"storage", "buckets", "list"}} {
		if _, err := gcloud(project, append(l, "--format=value(name)")...); err != nil {
			stop("nothing was made.\n%v%s", err, advice(project, err.Error()))
		}
	}
	if last := taken(project, name); last >= n {
		stop("the project has a version %d of %s already. Nothing was sealed. Try again.", last, name)
	}
	allowed := others(project, who)
	if len(allowed) > 0 {
		list := "Besides you, these can use the project's keys or change their rules, so they could read your bot:\n  " + strings.Join(allowed, "\n  ")
		if o.own {
			stop("%s\nWith --arena-own-bot nobody else may, so nothing was sealed.", list)
		}
		if o.yes {
			stop("%s\nTake those roles away, use a project that holds nothing else, or run this without --yes to accept them.", list)
		}
		if a := ask(list + "\nIs that all right? [y/N]"); a != "y" && a != "yes" {
			stop("nothing was sealed. Take those roles away, or use a project that holds nothing else.")
		}
	}
	bot := prepare(path, o)
	digest := check(bot, o)

	if err := os.MkdirAll(home(name), 0o700); err != nil {
		stop("%v", err)
	}
	dir := filepath.Join(home(name), fmt.Sprintf("v%d", n))
	if err := os.Mkdir(dir, 0o700); err != nil { // never one that is there: it may hold a salt
		stop("%v", err)
	}
	// From here on a number is used up.
	halfway = fmt.Sprintf("\nOnce that is solved, run the same command again. It makes version %d, which is fine for a new bot too: version %d won't be used.\nTo take away what version %d left in your project: %s retire %s %d", n+1, n, n, command(), name, n)
	step("setting up %s: the key, the bucket and the policy that releases the key only to the loader", project)
	projectPolicy := func() string {
		s, err := gcloud(project, "projects", "get-iam-policy", project, "--format=json")
		if err != nil {
			stop("%v", err)
		}
		return s
	}
	before := projectPolicy()
	bucket := bucketOf(project, name, n)
	v := version{Version: n, Project: project, Bundle: "gs://" + bucket + "/bundle", Loader: digest, Since: time.Now().UTC().Format("2006-01-02")}
	setup := exec.Command("./owner-setup.sh")
	setup.Env = append(os.Environ(), "PROJECT="+project, "REGION="+region, "RING="+ring, "KEY="+id(name, n), "POOL="+id(name, n), "PROVIDER="+id(name, n), "BUNDLE="+v.Bundle,
		"DIGEST="+digest, "OPERATOR_PROJECT="+opProject, "OPERATOR_SA="+opAccount, "MIN_SWVERSION="+minSW, "AUDIT=1")
	out, serr := setup.CombinedOutput()
	os.WriteFile(filepath.Join(dir, "setup.log"), out, 0o600)
	tail := func() string { s := string(out); return s[max(0, len(s)-2500):] }
	after := projectPolicy()
	if a, b := grants(before), grants(after); a != b {
		os.WriteFile(filepath.Join(dir, "policy-before.json"), []byte(before), 0o600)
		stop("the project's own IAM grants changed during the setup, which this doesn't do. Nothing was sealed. If you or someone else didn't change them, compare them with %s.",
			filepath.Join(dir, "policy-before.json"))
	}
	if !logged(after) && (serr == nil || strings.Contains(string(out), "audit log")) { // else it stopped before that
		stop("the audit log of your keys isn't on for every use of them, and it's how you'd notice one you didn't expect. Nothing was sealed. Turn on Data Read and Data Write for Cloud KMS, with nobody exempted, and try again: https://console.cloud.google.com/iam-admin/audit?project=%s\n%s%s", project, tail(), advice(project, tail()))
	}
	if serr != nil {
		stop("the setup failed, so nothing was sealed:\n%s%s%s", tail(), errorsOf(string(out)), advice(project, errorsOf(string(out))))
	}
	if logged(before) {
		step("the audit log of your keys was already on")
	} else {
		step("turned on the audit log of your keys, a setting of the whole project %s: each time a key is used, you get a line", project)
	}
	for _, l := range strings.Split(string(out), "\n") {
		if x, ok := strings.CutPrefix(l, "KMS_KEY="); ok {
			v.KMSKey = x
		} else if x, ok := strings.CutPrefix(l, "WIP="); ok {
			v.WIP = x
		}
	}
	if why := audit(project, name, n, v, []string{digest}, opProject, opAccount, o.own); why != "" {
		stop("the setup isn't right, so nothing was sealed: %s%s%s", why, errorsOf(string(out)), advice(project, errorsOf(string(out))))
	}
	if now := others(project, who); !slices.Equal(now, allowed) {
		stop("who can use the project's keys changed during the setup, so nothing was sealed. Now, besides you:\n  %s", strings.Join(now, "\n  "))
	}
	but := ""
	if len(allowed) > 0 {
		but = ", and those you accepted"
	}
	step("checked: the key and the bucket name only this version's pool; the pool has one provider, whose whole policy is as published; and no other role in the project lets anyone use the key or change its rules but you%s", but)

	// The program and its environment stay beside the salt. The commitment is made of all three, byte for byte, and
	// packing the bot again later may not give the same program.
	exe := filepath.Join(dir, "bot")
	var envb []byte
	if o.env != "" {
		envb = read(o.env)
		if err := os.WriteFile(filepath.Join(dir, "env"), envb, 0o600); err != nil {
			stop("%v", err)
		}
	}
	if err := os.WriteFile(exe, bot, 0o600); err != nil {
		stop("%v", err)
	}
	v.Program, v.Env, v.Runner = sum(bot), sum(envb), packedIn
	v.Commit, _ = quiet("git", "rev-parse", "HEAD")
	token, err := gcloud("", "auth", "print-access-token")
	if err != nil {
		stop("%v", err)
	}
	args := []string{"run", "./seal", "-key", v.KMSKey, "-bot", exe, "-out", filepath.Join(dir, "sealed")}
	if o.env != "" {
		args = append(args, "-env", filepath.Join(dir, "env"))
	}
	c := exec.Command("go", args...)
	c.Env = append(os.Environ(), "TOKEN="+token)
	out, err = c.CombinedOutput()
	if err != nil {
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
		// Generation 0: only if nothing is there.
		if _, err := gcloud(project, "storage", "cp", "--if-generation-match=0", filepath.Join(dir, "sealed."+x), v.Bundle+"."+x); err != nil {
			stop("%v", err)
		}
	}
	step("uploaded to %s", v.Bundle)
	halfway = ""
	b, _ := json.MarshalIndent(v, "", " ")
	if err := os.WriteFile(filepath.Join(dir, "version.json"), append(b, '\n'), 0o600); err != nil {
		stop("%v", err)
	}
	tidy()

	say(`
Keep the folder %s
It holds your salt (sealed.salt), the program that was sealed (bot) and its env file, if it has one. With all of them
you can prove one day which bot this was. The salt is yours alone: never send it to anyone, us included. If you lose
one of them the bot still plays, but nothing can prove that any more, and the only way back is a new version, with
new placement games.`, dir)
	secret := id(name, n) + "-salt"
	want := o.backup
	if want == "" && o.yes {
		say("There is no second copy of the salt: --yes was given without --backup. Copy the folder somewhere safe now. Cloud Shell deletes the files of a shell nobody opens for 120 days.")
	} else if want == "" {
		if a := ask("Keep a second copy of the salt in your own project's Secret Manager, which turns that API on? (Cloud Shell deletes files left for 120 days.) [Y/n]"); a == "" || a == "y" || a == "yes" {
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
			say("Saved as the secret %s in %s. Only people with access to that project can read it. Copy bot and env somewhere safe too.", secret, project)
		}
	}
	say("\nDone in %.0f seconds.", time.Since(began).Seconds())
	blocks(name, n, v)
	if n > 1 {
		say("The version before plays until we enter this one. After that: %s retire %s %d", command(), name, n-1)
	}
}

// blocks prints what the author enters: the public half and where the sealed bot is.
func blocks(name string, n int, v version) {
	show := func(m map[string]any) string { b, _ := json.MarshalIndent(m, "", " "); return string(b) }
	say(`Paste these two blocks, and nothing else, at %s, on your bot's card: press "Seal it", or "Enter a version" for a later one.
For a new bot, paste them at %[1]s/new, under "On Battle Lab: private code".
For help, message rulesdoc on Discord.

1. Public. It goes in the arena's list of bots:`, signup)
	fmt.Println(show(map[string]any{"name": name, "version": n, "verified": map[string]any{"sealed": true, "commitment": v.Commitment, "ciphertext": v.Ciphertext, "loader": v.Loader, "since": v.Since}}))
	say("\n2. Where your sealed bot is, so that we can run it. It doesn't let us or anyone read the bot. The records of its games show it too, your project's ID included:")
	fmt.Println(show(map[string]any{"name": name, "version": n, "launch": map[string]any{"bundle": v.Bundle, "kms_key": v.KMSKey, "wip": v.WIP}}))
	say("")
}

// moved prints the blocks of a version that the loader may open now. All but the loader is as it was sealed, and
// only the version's folder has the commitment.
func moved(name string, n int, now version) {
	var v version
	file := filepath.Join(home(name), fmt.Sprintf("v%d", n), "version.json")
	b, err := os.ReadFile(file)
	if err == nil {
		err = json.Unmarshal(b, &v)
	}
	if err != nil || v.Version != n || v.Bundle != now.Bundle || v.KMSKey != now.KMSKey || v.WIP != now.WIP || v.Commitment == "" || v.Ciphertext == "" {
		say("%s isn't here or is another bot's, so use the two blocks you entered before, with only the loader changed to\n%s\nPaste them at %s, on your bot's card, under \"Enter a version\". For help, message rulesdoc on Discord.", file, now.Loader, signup)
		return
	}
	v.Loader = now.Loader
	blocks(name, n, v)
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

// logged says whether a project's policy logs every use of its keys, with nobody exempted.
func logged(policy string) bool {
	var p struct {
		AuditConfigs []struct {
			Service         string
			AuditLogConfigs []struct {
				LogType         string
				ExemptedMembers []string
			}
		}
	}
	if err := json.Unmarshal([]byte(policy), &p); err != nil {
		stop("the project's IAM policy: %v", err)
	}
	on := map[string]bool{}
	for _, a := range p.AuditConfigs {
		if a.Service != "cloudkms.googleapis.com" && a.Service != "allServices" {
			continue
		}
		for _, l := range a.AuditLogConfigs {
			// An exemption for either service holds, whatever the other says.
			if len(l.ExemptedMembers) > 0 && l.LogType != "ADMIN_READ" {
				return false
			}
			on[l.LogType] = true
		}
	}
	return on["DATA_READ"] && on["DATA_WRITE"]
}

type policy struct {
	Bindings []struct {
		Role    string
		Members []string
	}
}

func fetch(project string, into any, args ...string) error {
	s, err := gcloud(project, append(args, "--format=json")...)
	if err == nil {
		err = json.Unmarshal([]byte(s), into)
	}
	return err
}

// Any of these, on the project or above it, is enough to use a key in it or to change who may.
var powers = []string{"cloudkms.cryptoKeyVersions.useToDecrypt", "cloudkms.cryptoKeyVersions.useToDecryptViaDelegation", "cloudkms.cryptoKeys.setIamPolicy", "cloudkms.keyRings.setIamPolicy",
	"iam.googleapis.com/workloadIdentityPoolProviders.create", "iam.googleapis.com/workloadIdentityPoolProviders.update", "iam.googleapis.com/workloadIdentityPoolProviders.undelete",
	"iam.googleapis.com/workloadIdentityPools.setAttestationRules", "iam.googleapis.com/workloadIdentityPoolManagedIdentities.setAttestationRules",
	"iam.googleapis.com/workloadIdentityPools.setIamPolicy", "iam.roles.update", "resourcemanager.projects.setIamPolicy", "resourcemanager.projects.move",
	"resourcemanager.folders.setIamPolicy", "resourcemanager.organizations.setIamPolicy"}

var roles = map[string][]string{}

// reaches says whether a role holds one of the powers.
func reaches(role string) bool { return holds(role, powers) }

// holds says whether a role has any of these permissions.
func holds(role string, any []string) bool {
	return slices.ContainsFunc(permissions(role), func(p string) bool { return slices.Contains(any, p) })
}

func permissions(role string) []string {
	if got, ok := roles[role]; ok {
		return got
	}
	args := []string{"iam", "roles", "describe", role}
	if w := strings.Split(role, "/"); len(w) == 4 && w[0] == "projects" {
		args = []string{"iam", "roles", "describe", w[3], "--project", w[1]}
	} else if len(w) == 4 && w[0] == "organizations" {
		args = []string{"iam", "roles", "describe", w[3], "--organization", w[1]}
	}
	var r struct{ IncludedPermissions []string }
	if err := fetch("", &r, args...); err != nil {
		stop("couldn't see what the role %s allows, so nothing was sealed: %v", role, err)
	}
	roles[role] = r.IncludedPermissions
	return roles[role]
}

// others lists who, besides the author, has a role on the project, on what holds it or on the key ring that
// lets them use a key or change its rules.
func others(project, who string) (list []string) {
	// Google's own agent for Cloud KMS in this project. Google keeps the key either way.
	n, err := gcloud(project, "projects", "describe", project, "--format=value(projectNumber)")
	if err != nil {
		stop("%v", err)
	}
	agent := "serviceAccount:service-" + n + "@gcp-sa-cloudkms.iam.gserviceaccount.com"
	add := func(where string, p policy) {
		for _, b := range p.Bindings {
			for _, m := range b.Members {
				if !strings.EqualFold(m, "user:"+who) && m != agent && reaches(b.Role) {
					too := ""
					if strings.HasPrefix(m, "serviceAccount:") {
						too = ", and anyone who can act as it"
					}
					list = append(list, fmt.Sprintf("%s: %s on %s%s", m, b.Role, where, too))
				}
			}
		}
	}
	var above []struct {
		ID, Type string
		Policy   policy
	}
	err = fetch("", &above, "projects", "get-ancestors-iam-policy", project)
	if err != nil && !strings.Contains(err.Error(), "PERMISSION_DENIED") && !strings.Contains(err.Error(), "does not have permission") {
		stop("couldn't see who has a role above the project, so nothing was sealed. Try again.\n%v", err)
	}
	if err == nil && len(above) > 0 {
		for _, a := range above {
			add("the "+a.Type+" "+a.ID, a.Policy)
		}
	} else {
		var p policy
		if err := fetch(project, &p, "projects", "get-iam-policy", project); err != nil {
			stop("%v", err)
		}
		add("the project "+project, p)
		list = append(list, "whoever has a role on the folder or organization that the project is in, which you have no right to see")
	}
	var rings []struct{ Name string }
	if err := fetch(project, &rings, "kms", "keyrings", "list", "--location", region); err != nil {
		stop("%v", err)
	}
	for _, r := range rings {
		if filepath.Base(r.Name) == ring {
			var p policy
			if err := fetch(project, &p, "kms", "keyrings", "get-iam-policy", ring, "--location", region); err != nil {
				stop("%v", err)
			}
			add("the key ring "+ring, p)
		}
	}
	slices.Sort(list)
	return list
}

const minSW = "261100" // the oldest Confidential Space image allowed, as in owner-setup.sh

// condition is the key-release policy that owner-setup.sh writes, in one line.
func condition(digests []string, v version, opProject, opAccount string) string {
	return "assertion.swname == 'CONFIDENTIAL_SPACE'" +
		" && 'STABLE' in assertion.submods.confidential_space.support_attributes" +
		" && int(assertion.swversion[0]) >= " + minSW +
		" && assertion.dbgstat == 'disabled-since-boot'" +
		" && assertion.secboot == true" +
		" && assertion.hwmodel == 'GCP_AMD_SEV'" +
		" && assertion.submods.container.image_digest in ['" + strings.Join(digests, "', '") + "']" +
		" && assertion.submods.container.restart_policy == 'Never'" +
		" && assertion.submods.container.env.BUNDLE == '" + v.Bundle + "'" +
		" && assertion.submods.container.env.KMS_KEY == '" + v.KMSKey + "'" +
		" && assertion.submods.container.env.WIP == '" + v.WIP + "'" +
		" && assertion.submods.gce.project_id == '" + opProject + "'" +
		" && '" + opAccount + "' in assertion.google_service_accounts"
}

// audit looks at one version's key, bucket and policy as they are now: "" or what is wrong. With own, the project
// is the arena's, so the arena's accounts have roles there: only ones that open neither the key, the bundle nor
// the salt's second copy.
func audit(project, name string, n int, v version, digests []string, opProject, opAccount string, own bool) string {
	key, pool, bucket := id(name, n), id(name, n), bucketOf(project, name, n)
	projectNumber, err := gcloud(project, "projects", "describe", project, "--format=value(projectNumber)")
	if err != nil {
		return err.Error()
	}
	poolPath := "projects/" + projectNumber + "/locations/global/workloadIdentityPools/" + pool
	if v.KMSKey != "projects/"+project+"/locations/"+region+"/keyRings/"+ring+"/cryptoKeys/"+key || v.WIP != "//iam.googleapis.com/"+poolPath+"/providers/"+pool {
		return "it made " + v.KMSKey + " and " + v.WIP
	}
	member := "principalSet://iam.googleapis.com/" + poolPath + "/*"
	var p policy
	if err := fetch(project, &p, "kms", "keys", "get-iam-policy", key, "--location", region, "--keyring", ring); err != nil {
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
	p = policy{}
	if err := fetch(project, &p, "storage", "buckets", "get-iam-policy", "gs://"+bucket); err != nil {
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
	p = policy{}
	if err := fetch(project, &p, "projects", "get-iam-policy", project); err != nil {
		return err.Error()
	}
	for _, b := range p.Bindings {
		for _, m := range b.Members {
			arena := strings.HasSuffix(m, "@"+opProject+".iam.gserviceaccount.com")
			if arena && own {
				if holds(b.Role, append([]string{"storage.objects.get", "storage.buckets.setIamPolicy", "secretmanager.versions.access", "secretmanager.secrets.setIamPolicy"}, powers...)) {
					return fmt.Sprintf("%s has %s on the whole project, which reaches the key, the bundle or the salt. Not even the arena's accounts may.", m, b.Role)
				}
				continue
			}
			if arena || m == "allUsers" || m == "allAuthenticatedUsers" {
				return fmt.Sprintf("%s has %s on your whole project. Remove it: nothing of the arena's, and not everyone, should have any.", m, b.Role)
			}
		}
	}
	// The grants are to the whole pool, so every provider in it counts.
	providers, err := providersOf(project, pool)
	if err != nil {
		return err.Error()
	}
	if len(providers) != 1 || !strings.HasSuffix(providers[0].Name, "/workloadIdentityPools/"+pool+"/providers/"+pool) {
		return fmt.Sprintf("the pool %s has %d providers, and should have one, named %s", pool, len(providers), pool)
	}
	q := providers[0]
	if want, got := condition(digests, v, opProject, opAccount), strings.Join(strings.Fields(q.AttributeCondition), " "); got != want {
		return "the policy isn't the published one.\nIt is:        " + got + "\nIt should be: " + want
	}
	if q.Oidc.IssuerURI != "https://confidentialcomputing.googleapis.com/" || q.Oidc.JwksJSON != "" || !slices.Equal(q.Oidc.AllowedAudiences, []string{"https://sts.googleapis.com"}) {
		return "the pool trusts someone other than Google's attestation service: " + q.Oidc.IssuerURI
	}
	return ""
}

type provider struct {
	Name, AttributeCondition string
	Oidc                     struct {
		IssuerURI, JwksJSON string
		AllowedAudiences    []string
	}
}

func providersOf(project, pool string) (list []provider, err error) {
	return list, fetch(project, &list, "iam", "workload-identity-pools", "providers", "list", "--location", "global", "--workload-identity-pool", pool)
}

func number(which string) int {
	n, err := strconv.Atoi(strings.TrimPrefix(which, "v"))
	if err != nil || n < 1 {
		stop("VERSION is a number, like 1.")
	}
	return n
}

// move lets the newest approved loader have a version's key, beside the one that has it, or with --done
// instead of it. The bundle isn't touched, so it stays the same bot, commitment and version.
func move(name, which string, o options) {
	checkName(name)
	n := number(which)
	machine()
	project, _ := preflight(o, "")
	pool, bucket := id(name, n), bucketOf(project, name, n)
	list, err := providersOf(project, pool)
	if err != nil {
		stop("%v", err)
	}
	if len(list) != 1 {
		stop("version %d of %s isn't in %s, or its pool has more than its one provider.", n, name, project)
	}
	// What the policy says now. audit then compares the whole of it, so nothing here is taken on trust.
	c := list[0].AttributeCondition
	find := func(pattern string) string {
		m := regexp.MustCompile(pattern).FindStringSubmatch(c)
		if m == nil {
			stop("the policy of version %d isn't one this made. Nothing was changed.\nIt is: %s", n, c)
		}
		return m[1]
	}
	now := regexp.MustCompile(`sha256:[0-9a-f]{64}`).FindAllString(find(`image_digest in \[([^\]]*)\]`), -1)
	opProject, opAccount := find(`project_id == '([^']*)'`), find(`'([^']*)' in assertion.google_service_accounts`)
	checkOwn(o, project, opProject)
	v := version{Bundle: "gs://" + bucket + "/bundle", KMSKey: "projects/" + project + "/locations/" + region + "/keyRings/" + ring + "/cryptoKeys/" + id(name, n), WIP: find(`env.WIP == '([^']*)'`)}
	if why := audit(project, name, n, v, now, opProject, opAccount, o.own); why != "" {
		stop("version %d isn't as it was made, so nothing was changed: %s", n, why)
	}
	digest, _ := theLoader()
	step("the loader is the approved one: %s", digest)
	next := []string{digest}
	if !o.done && !slices.Contains(now, digest) {
		next = append(slices.Clone(now), digest)
	} else if !o.done {
		next = now
	}
	if slices.Equal(next, now) {
		step("nothing to change: version %d can run in %s", n, strings.Join(now, " and "))
		if !o.done { // its blocks again, in case they weren't entered
			v.Loader = digest
			moved(name, n, v)
		}
		return
	}
	if !o.yes {
		what := "The new loader will be able to open version " + strconv.Itoa(n) + ", and the old one still can."
		if o.done {
			what = "Only the new loader will be able to open version " + strconv.Itoa(n) + ". Until the arena runs that one, the bot can't play."
		}
		if a := ask(what + "\nGo on? [Y/n]"); a != "" && a != "y" && a != "yes" {
			stop("nothing was changed.")
		}
	}
	if _, err := gcloud(project, "iam", "workload-identity-pools", "providers", "update-oidc", pool, "--location", "global", "--workload-identity-pool", pool,
		"--attribute-condition", condition(next, v, opProject, opAccount)); err != nil {
		stop("%v", err)
	}
	if why := audit(project, name, n, v, next, opProject, opAccount, o.own); why != "" {
		stop("the policy isn't right after the change: %s", why)
	}
	step("done, and checked: version %d can run in %s, and nothing else in its policy changed", n, strings.Join(next, " and "))
	if o.done {
		return
	}
	say(`
It is still version %d, with the same bot, commitment and salt, so its rating stays.
Once the arena uses the new loader: %s move %s %d --done
`, n, command(), name, n)
	v.Loader = digest
	moved(name, n, v)
}

// retire stops a version: its pool goes, so nothing can ask for its key again, and so do its bundle and key.
func retire(name, which string, o options) {
	checkName(name)
	n := number(which)
	project, _ := preflight(o, "")
	if !o.yes {
		if a := ask(fmt.Sprintf("Version %d of %s can't play again after this: its pool, its bucket and its key go. Go on? [y/N]", n, name)); a != "y" && a != "yes" {
			stop("nothing was changed.")
		}
	}
	// Look before each step, so that this can be run again after one failed.
	is := func(err error, what string) {
		if err != nil {
			stop("%s. Run this again.\n%v", what, err)
		}
	}
	there := func(what, want string, args ...string) bool {
		out, err := gcloud(project, args...)
		is(err, what)
		return slices.ContainsFunc(strings.Fields(out), func(s string) bool { return filepath.Base(s) == want })
	}
	state, err := gcloud(project, "kms", "keys", "versions", "describe", "1", "--location", region, "--keyring", ring, "--key", id(name, n), "--format=value(state)")
	is(err, "couldn't find the key of that version, so nothing was changed")
	const running, stopped = "the version isn't stopped", "the version is stopped, but not all of it is gone"
	if there(running, id(name, n), "iam", "workload-identity-pools", "list", "--location", "global", "--format=value(name)") {
		_, err = gcloud(project, "iam", "workload-identity-pools", "delete", id(name, n), "--location", "global")
		is(err, running)
	}
	bucket := bucketOf(project, name, n)
	if there(stopped, bucket, "storage", "buckets", "list", "--filter=name="+bucket, "--format=value(name)") {
		_, err = gcloud(project, "storage", "rm", "--recursive", "gs://"+bucket)
		is(err, stopped)
	}
	if !strings.HasPrefix(state, "DESTROY") {
		_, err = gcloud(project, "kms", "keys", "versions", "destroy", "1", "--location", region, "--keyring", ring, "--key", id(name, n))
		is(err, stopped)
	}
	step("version %d of %s is retired, and Google destroys its key in 30 days. Keep its folder, %s: it can prove which bot played those games.", n, name, filepath.Join(home(name), fmt.Sprintf("v%d", n)))
}
