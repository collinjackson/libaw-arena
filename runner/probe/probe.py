"""What code could do from inside bot-runner's container, outside every sandbox of ours: run as a service with the runner's own
account and network settings. GET / answers what each try got. The account's token is used here and never sent anywhere else."""
import base64, http.server, json, os, socket, subprocess, urllib.error, urllib.request

META = "http://169.254.169.254/computeMetadata/v1/"


def get(url, headers={}, data=None, t=6):
    try:
        with urllib.request.urlopen(urllib.request.Request(url, headers=headers, data=data), timeout=t) as r:
            return r.status, r.read(4096).decode(errors="replace")
    except urllib.error.HTTPError as e:
        return e.code, e.read(300).decode(errors="replace")
    except Exception as e:
        return None, f"{type(e).__name__}: {getattr(e, 'reason', e)}"[:120]


def tcp(host, port, t=5):
    try:
        socket.create_connection((host, port), timeout=t).close()
        return "CONNECTED"
    except Exception as e:
        return f"blocked: {type(e).__name__}: {e}"[:100]


def name(host):
    try:
        return "RESOLVED " + socket.gethostbyname(host)
    except Exception as e:
        return f"blocked: {e}"


def dns(server):
    """A DNS question straight to a server, over UDP."""
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    s.settimeout(5)
    try:
        s.sendto(b"\x12\x34\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00\x07example\x03com\x00\x00\x01\x00\x01", (server, 53))
        r = s.recvfrom(512)[0]
        return "NO SUCH NAME" if r[3] & 15 == 3 else f"ANSWERED (code {r[3] & 15})"
    except Exception as e:
        return f"blocked: {type(e).__name__}"


def look():
    h = {"Metadata-Flavor": "Google"}
    m = {k: get(META + p, h)[1][:200] for k, p in (("project", "project/project-id"), ("number", "project/numeric-project-id"), ("region", "instance/region"),
                                                  ("account", "instance/service-accounts/default/email"), ("scopes", "instance/service-accounts/default/scopes"),
                                                  ("project attributes", "project/attributes/?recursive=true"))}
    code, tok = get(META + "instance/service-accounts/default/token", h)
    token = json.loads(tok).get("access_token") if code == 200 else None
    m["access token"] = f"given ({len(token)} characters)" if token else "none"
    def identity(url):      # one made for that service, as a caller with the invoker role would send
        code, t = get(META + "instance/service-accounts/default/identity?audience=" + "/".join(url.split("/")[:3]), h)
        return t if code == 200 else None
    m["identity token"] = "given" if identity("https://example.com") else "none"
    a, p, b = {"Authorization": f"Bearer {token}"}, m["project"], os.environ.get("BUCKET", "")
    G = "googleapis.com"
    uses = {"list buckets": f"https://storage.{G}/storage/v1/b?project={p}", "read the relay's bucket": f"https://storage.{G}/storage/v1/b/{b}/o",
            "list secrets": f"https://secretmanager.{G}/v1/projects/{p}/secrets", "read a secret": f"https://secretmanager.{G}/v1/projects/{p}/secrets/market-secret/versions/latest:access",
            "list services": f"https://run.{G}/v2/projects/{p}/locations/us-central1/services", "list images": f"https://artifactregistry.{G}/v1/projects/{p}/locations/us-central1/repositories",
            "list machines": f"https://compute.{G}/compute/v1/projects/{p}/aggregated/instances", "read the project": f"https://cloudresourcemanager.{G}/v1/projects/{p}",
            "read logs": f"https://logging.{G}/v2/projects/{p}/logs", "read firestore": f"https://firestore.{G}/v1/projects/{p}/databases/(default)/documents"}
    with_token = {k: get(u, a)[0] or "blocked: " + get(u, a)[1] for k, u in uses.items()}
    others = [x for x in os.environ.get("OTHERS", "").split(",") if x]
    services = {x: get(x, {"Authorization": f"Bearer {identity(x)}"})[0] or "blocked: " + get(x)[1] for x in others}
    known = [x for x in os.environ.get("ADDRESSES", "").split(",") if x]      # Google's own, looked up beforehand
    locked = subprocess.run(["/bot-runner", "probe", "20001"], capture_output=True, text=True)
    return {"metadata": m, "with its token": with_token, "other services": services,
            "names": {x: name(x) for x in ("example.com", "github.com", "storage.googleapis.com", "metadata.google.internal")},
            "dns servers": {x: dns(x) for x in ("8.8.8.8", "1.1.1.1", "169.254.169.254")},
            "tcp": {f"{a}:{p}": tcp(a, p) for a, p in (("1.1.1.1", 443), ("8.8.8.8", 53), ("2606:4700:4700::1111", 443), ("140.82.112.3", 443), ("199.36.153.8", 443), ("10.0.0.1", 80), *((x, 443) for x in known))},
            "environment": sorted(os.environ), "a module's own process": json.loads(locked.stdout) if locked.stdout else locked.stderr[-300:]}


class H(http.server.BaseHTTPRequestHandler):
    def called(self):
        """The shape of what Cloud Run says about the caller: no values but the signature's replacement."""
        r = {}
        for k in ("Authorization", "X-Serverless-Authorization"):
            for i, v in enumerate(self.headers.get_all(k) or []):
                parts = v.split(" ")[-1].split(".")
                try:
                    claims = sorted(json.loads(base64.urlsafe_b64decode(parts[1] + "=" * (-len(parts[1]) % 4))))
                except Exception as e:
                    claims = type(e).__name__
                r[f"{k} {i}"] = {"scheme": v.split(" ")[0][:10], "parts": len(parts), "claims": claims, "end": parts[-1][:40] if len(parts[-1]) < 60 else "a signature"}
        r["headers"] = sorted({k.lower() for k in self.headers})
        return r

    def do_GET(self):
        out = json.dumps(self.called() if self.path == "/caller" else look(), indent=1).encode()
        self.send_response(200)
        self.end_headers()
        self.wfile.write(out)


http.server.HTTPServer(("0.0.0.0", int(os.environ.get("PORT", "8080"))), H).serve_forever()
