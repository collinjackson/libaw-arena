# Runs a packed Python bot as if it were on its author's computer: `import` and `open` find its files, and a
# connection to anywhere is answered by the arena's bot API inside this program. Nothing leaves the sandbox:
# there are no sockets in it. sealed/README.md says what a bot can't do here.
import sys, _arena
import _io, builtins, errno, importlib.abc, importlib.machinery, importlib.util, io, os, posixpath, stat, types

ROOT = "/bot"
FILES = set(_arena.names().split("\n")) - {""}
MAIN = os.environ.pop("ARENA_MAIN", None) or "bot.py"
FOLDERS = {""}
for _f in FILES:
    while "/" in _f:
        _f = _f.rpartition("/")[0]
        FOLDERS.add(_f)


def _inside(path):
    """A path as a packed name, or None if it isn't one of ours."""
    if isinstance(path, int):
        return None
    try:
        p = os.fspath(path)
    except TypeError:
        return None
    p = posixpath.normpath(posixpath.join(ROOT, os.fsdecode(p)))
    return "" if p == ROOT else p[len(ROOT) + 1:] if p.startswith(ROOT + "/") else None


# ---------- files ----------
def _open(file, mode="r", buffering=-1, encoding=None, errors=None, newline=None, closefd=True, opener=None):
    name = _inside(file)
    if name is None:
        return _io.open(file, mode, buffering, encoding, errors, newline, closefd, opener)
    if any(c in mode for c in "wax+"):
        raise OSError(errno.EROFS, "a sealed bot can't write files", str(file))
    if name not in FILES:
        raise FileNotFoundError(errno.ENOENT, "not packed with the bot", str(file))
    raw = io.BytesIO(_arena.file(name))
    raw.name = str(file)
    return raw if "b" in mode else io.TextIOWrapper(raw, encoding or "utf-8", errors, newline)


def _stat(path, *a, **k):
    name = _inside(path)
    if name is None:
        return _real_stat(path, *a, **k)
    if name in FILES:
        return os.stat_result((stat.S_IFREG | 0o444, 1, 1, 1, 0, 0, len(_arena.file(name)), 0, 0, 0))
    if name in FOLDERS:
        return os.stat_result((stat.S_IFDIR | 0o555, 1, 1, 1, 0, 0, 0, 0, 0, 0))
    raise FileNotFoundError(errno.ENOENT, "not packed with the bot", str(path))


def _listdir(path="."):
    name = _inside(path)
    if name not in FOLDERS:
        raise FileNotFoundError(errno.ENOENT, "not packed with the bot", str(path))
    start = name + "/" if name else ""
    return sorted({f[len(start):].split("/")[0] for f in FILES if f.startswith(start)})


_real_stat = os.stat
builtins.open = io.open = _open
os.stat, os.lstat, os.listdir = _stat, _stat, _listdir
os.getcwd = lambda: ROOT
os.path.exists = lambda p: _found(p) is not None
os.path.isfile = lambda p: (s := _found(p)) is not None and stat.S_ISREG(s.st_mode)
os.path.isdir = lambda p: (s := _found(p)) is not None and stat.S_ISDIR(s.st_mode)
os.path.realpath = lambda p, **k: posixpath.normpath(posixpath.join(ROOT, os.fspath(p)))


def _found(p):
    try:
        return os.stat(p)
    except (OSError, ValueError, TypeError):
        return None


# ---------- modules ----------
class Packed(importlib.abc.MetaPathFinder, importlib.abc.InspectLoader):
    """Imports the bot's own .py files, and packages packed beside them or in site-packages/."""

    PLACES = ("", "site-packages/")

    def _where(self, fullname, path):
        rel = fullname.replace(".", "/")
        places = [_inside(p) + "/" for p in path if _inside(p)] if path else self.PLACES
        rel = rel if not path else rel.rpartition("/")[2]
        for at in places:
            for tail, package in (("/__init__.py", True), (".py", False)):
                if at + rel + tail in FILES:
                    return at + rel + tail, package
            if at + rel in FOLDERS:
                return at + rel, None
        return None

    def find_spec(self, fullname, path=None, target=None):
        got = self._where(fullname, path)
        if not got:
            return None
        name, package = got
        if package is None:     # a folder without __init__.py
            spec = importlib.machinery.ModuleSpec(fullname, None, is_package=True)
            spec.submodule_search_locations = [f"{ROOT}/{name}"]
            return spec
        spec = importlib.machinery.ModuleSpec(fullname, self, origin=f"{ROOT}/{name}", is_package=package)
        spec.has_location, spec.loader_state = True, name
        if package:
            spec.submodule_search_locations = [f"{ROOT}/{name.rpartition('/')[0]}"]
        return spec

    def create_module(self, spec):
        return None

    def exec_module(self, module):
        name = module.__spec__.loader_state
        exec(compile(_arena.file(name), f"{ROOT}/{name}", "exec", dont_inherit=True), module.__dict__)

    def get_source(self, fullname):
        got = self._where(fullname, None)
        return _arena.file(got[0]).decode() if got and got[1] is not None else None

    def get_data(self, path):
        return _open(path, "rb").read()


sys.meta_path.append(Packed())
sys.path[:] = [ROOT]
sys.path_importer_cache.clear()


# ---------- the network: the bot API, answered in this program ----------
import socket


class Pipe:
    """One end of a socketpair (asyncio wakes its loop with one), made of a pipe."""

    def __init__(self, fd, reads):
        self.fd, self.reads = fd, reads

    def fileno(self):
        return self.fd

    def setblocking(self, on):
        os.set_blocking(self.fd, on)

    def recv(self, n):
        return os.read(self.fd, n)

    def send(self, b):
        return os.write(self.fd, b)

    def close(self):
        if self.fd >= 0:
            os.close(self.fd)
            self.fd = -1


def _socketpair(*a):
    r, w = os.pipe()
    return Pipe(r, True), Pipe(w, False)


class Answered(io.RawIOBase):
    def __init__(self, sock):
        self.sock = sock

    def readable(self):
        return True

    def writable(self):
        return True

    def readinto(self, b):
        got = self.sock.recv(len(b))
        b[:len(got)] = got
        return len(got)

    def write(self, b):
        self.sock.sendall(bytes(b))
        return len(b)


class Socket:
    """A connection that speaks HTTP/1.1 to the arena's bot API in this program."""

    family, type, proto, timeout = socket.AF_INET, socket.SOCK_STREAM, 0, None

    def __init__(self, family=-1, type=-1, proto=-1, fileno=None):
        self.sent, self.ready, self.closed = bytearray(), bytearray(), False

    def __enter__(self):
        return self

    def __exit__(self, *a):
        self.close()

    def _nothing(self, *a, **k):
        return None

    connect = bind = setsockopt = shutdown = settimeout = setblocking = do_handshake = _nothing
    connect_ex = getsockopt = lambda self, *a: 0
    getpeername = getsockname = lambda self: ("127.0.0.1", 443)
    gettimeout = selected_alpn_protocol = selected_npn_protocol = compression = _nothing
    version = lambda self: "TLSv1.3"
    cipher = lambda self: ("TLS_AES_256_GCM_SHA384", "TLSv1.3", 256)
    getpeercert = lambda self, binary_form=False: b"" if binary_form else {}

    def fileno(self):
        return -1 if self.closed else 2 ** 20

    def close(self):
        self.closed = True

    detach = lambda self: -1
    unwrap = lambda self: self

    def sendall(self, b, flags=0):
        self.sent += bytes(b)
        while self._answer():
            pass

    def send(self, b, flags=0):
        self.sendall(b)
        return len(b)

    write = send

    def recv(self, n, flags=0):
        got = bytes(self.ready[:n])
        del self.ready[:n]
        return got

    read = lambda self, n=65536: self.recv(n)

    def recv_into(self, b, n=0, flags=0):
        got = self.recv(n or len(b))
        b[:len(got)] = got
        return len(got)

    def pending(self):
        return len(self.ready)

    def makefile(self, mode="r", buffering=None, **k):
        raw = Answered(self)
        if buffering == 0:
            return raw
        f = io.BufferedRWPair(raw, raw) if "w" in mode and "r" in mode else io.BufferedWriter(raw) if "w" in mode else io.BufferedReader(raw)
        return f if "b" in mode else io.TextIOWrapper(f, k.get("encoding") or "utf-8")

    def _answer(self):
        """Takes one whole request from what was sent, and queues its answer."""
        head, sep, rest = bytes(self.sent).partition(b"\r\n\r\n")
        if not sep:
            return False
        first, *lines = head.decode("latin-1").split("\r\n")
        headers = {k.strip().lower(): v.strip() for k, _, v in (x.partition(":") for x in lines)}
        if headers.get("transfer-encoding", "").lower() == "chunked":
            body, whole = b"", False
            while (cut := rest.find(b"\r\n")) >= 0:
                n = int(rest[:cut].split(b";")[0], 16)
                if len(rest) < cut + 4 + n:
                    break
                body, rest = body + rest[cut + 2:cut + 2 + n], rest[cut + 4 + n:]
                if not n:
                    whole = True
                    break
            if not whole:
                return False
        else:
            n = int(headers.get("content-length") or 0)
            if len(rest) < n:
                return False
            body, rest = rest[:n], rest[n:]
        self.sent = bytearray(rest)
        method, target, *_ = first.split(" ")
        if "://" in target:
            target = "/" + target.split("://", 1)[1].partition("/")[2]
        status, answer = _arena.request(method, target, body)
        self.ready += (f"HTTP/1.1 {status} {'OK' if status == 200 else 'Refused'}\r\nContent-Type: application/json\r\n"
                       f"Cache-Control: no-store\r\nContent-Length: {len(answer)}\r\n\r\n").encode() + answer
        return True


_name = [(socket.AF_INET, socket.SOCK_STREAM, 6, "", ("127.0.0.1", 443))]
socket.socket = socket.SocketType = Socket
socket.socketpair = _socketpair
socket.getaddrinfo = lambda *a, **k: list(_name)
socket.gethostbyname = lambda *a: "127.0.0.1"
socket.create_connection = lambda *a, **k: Socket()
socket.has_ipv6 = False
try:
    import ssl
    ssl.SSLContext.wrap_socket = lambda self, sock, *a, **k: sock
    ssl.SSLContext.load_verify_locations = ssl.SSLContext.load_default_certs = ssl.SSLContext.set_default_verify_paths = lambda *a, **k: None
except ImportError:
    pass
# Its certificates are a file on disk; there is nothing to check here.
certifi = types.ModuleType("certifi")
certifi.where, certifi.contents = (lambda: f"{ROOT}/{MAIN}"), (lambda: "")
sys.modules["certifi"] = certifi
os.environ.setdefault("BATTLE_LAB_BOT_KEY", "sealed")

# ---------- `imports`: which of the bot's imports can't work, one JSON object a line ----------
COMPILED = {"numpy", "scipy", "pandas", "torch", "tensorflow", "jax", "numba", "cython", "sklearn", "lightgbm", "xgboost", "onnxruntime", "cv2", "ujson", "orjson",
            "pydantic_core", "cffi", "lxml", "PIL", "psutil", "uvloop", "grpc"}
ABSENT = {"tkinter", "turtle", "curses", "readline", "dbm", "test", "idlelib", "ensurepip", "venv", "pydoc_data"}
LATER = {"subprocess": "there is no other program to start", "multiprocessing": "a sealed bot can't start another Python; use threads"}


def _problem(name):
    top = name.partition(".")[0]
    if top in COMPILED:
        return (f"{top} is compiled code, which a sealed Python bot can't load. Write that part in Python alone (lists, `array`, `math`), "
                "or make the bot a Linux program or a WebAssembly module, for example in Rust, Go or C++")
    if top in ("aiohttp", "websockets"):
        return f"{top} needs real sockets. Use urllib.request or requests: a request is answered in this program, at once"
    if top in ABSENT:
        return f"{top} is left out of the sealed Python: it needs a screen, a keyboard or files"
    return f"{top} isn't packed with the bot. Add it to requirements.txt beside {MAIN}, or put its files in the bot's folder"


def _imports():
    import ast, json

    def found(name):
        try:
            return importlib.util.find_spec(name) is not None
        except (ImportError, ValueError, AttributeError):
            return False

    def walk(node, file, optional):
        for child in ast.iter_child_nodes(node):
            names = [a.name for a in child.names] if isinstance(child, ast.Import) else [child.module] if isinstance(child, ast.ImportFrom) and not child.level else []
            for name in names:
                top = name.partition(".")[0]
                if not found(top) or top in COMPILED | {"aiohttp", "websockets"}:
                    print(json.dumps({"file": file, "line": child.lineno, "name": name, "problem": _problem(name), "optional": optional}))
                elif top in LATER:
                    print(json.dumps({"file": file, "line": child.lineno, "name": name, "problem": f"{top} will import but not work: {LATER[top]}", "optional": True}))
            if isinstance(child, ast.If) and "TYPE_CHECKING" in ast.dump(child.test):
                continue
            tried = isinstance(child, ast.Try) and any(h.type is None or any(w in ast.dump(h.type) for w in ("ImportError", "ModuleNotFoundError", "'Exception'")) for h in child.handlers)
            walk(child, file, optional or tried)

    for file in sorted(FILES):
        if file.endswith(".py") and not file.startswith("site-packages/"):
            try:
                tree = ast.parse(_arena.file(file))
            except SyntaxError as e:
                print(json.dumps({"file": file, "line": e.lineno or 0, "name": "", "problem": f"Python 3.13 can't read it: {e.msg}", "optional": file != MAIN}))
                continue
            walk(tree, file, False)


if os.environ.pop("ARENA_IMPORTS", None):
    _imports()
    raise SystemExit(0)

# ---------- the bot ----------
sys.argv = [f"{ROOT}/{MAIN}"]
_m = types.ModuleType("__main__")
_m.__dict__.update(__file__=f"{ROOT}/{MAIN}", __builtins__=builtins)
sys.modules["__main__"] = _m
exec(compile(_arena.file(MAIN), f"{ROOT}/{MAIN}", "exec", dont_inherit=True), _m.__dict__)
