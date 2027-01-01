#!/usr/bin/env python3
"""`cairn up` with real containers: install, go on, update, go back, take down and start again.

Needs Docker and a debug build of `cairn`. CAIRN_SERVER_IMAGE and CAIRN_WEB_IMAGE name the images of this checkout.
CAIRN_OLDER_SERVER_IMAGE and CAIRN_OLDER_WEB_IMAGE are those of 0.1.24, for the move of an older server.
All data is made up. It stops when a server of Cairn is here already, so it never touches a real one.
"""

import json
import os
import pathlib
import signal
import shutil
import socket
import ssl
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

ROOT = pathlib.Path(__file__).resolve().parent.parent
CAIRN = os.environ.get("CAIRN_BINARY", str(ROOT / "target/debug/cairn"))
IMAGE, WEB = os.environ.get("CAIRN_SERVER_IMAGE", ""), os.environ.get("CAIRN_WEB_IMAGE", "")
OLDER, OLDER_WEB = os.environ.get("CAIRN_OLDER_SERVER_IMAGE"), os.environ.get("CAIRN_OLDER_WEB_IMAGE")
REAL = "ghcr.io/cunilab/cairn-memory-server:v0.1.24", "ghcr.io/cunilab/cairn-memory-web:v0.1.24"
EMAIL, PASSWORD = "sam@example.test", "correct horse battery staple"
DOMAIN, PROJECT = "cairn.localhost", "cairn-smoke-old"
API = "http://127.0.0.1:3111/cairn-memory"


def docker(*words, check=True, **more):
    return subprocess.run(["docker", *words], check=check, capture_output=True, text=True, **more).stdout.strip()


def call(path, body=None, token=None, at=False, method=None, api=API):
    request = urllib.request.Request(f"{api}/{path}", method=method or ("GET" if body is None else "POST"))
    request.data = None if body is None else json.dumps(body).encode()
    request.add_header("content-type", "application/json")
    if token:
        request.add_header("authorization", f"Bearer {token}")
    if at:
        request.add_header("cairn-at", json.dumps({"session": "s1", "agent": "codex"}))
    try:
        with urllib.request.urlopen(request, timeout=30) as reply:
            return reply.status, json.loads(reply.read() or b"null")
    except urllib.error.HTTPError as error:
        return error.code, error.read().decode()


def app(path, body=None, cookie=None, raw=None, **headers):
    """Through the app on port 3000, as a browser does it."""
    data = raw if raw is not None else None if body is None else json.dumps(body).encode()
    request = urllib.request.Request(f"http://localhost:3000/{path}", data=data)
    request.add_header("content-type", "application/json" if raw is None else "application/octet-stream")
    for name, value in headers.items():
        request.add_header(name.replace("_", "-"), value)
    if cookie:
        request.add_header("cookie", cookie)
    try:
        with urllib.request.urlopen(request, timeout=120) as reply:
            return reply.status, reply.read(), (reply.headers["set-cookie"] or "").split(";")[0]
    except urllib.error.HTTPError as error:
        return error.code, error.read(), ""


def ok(path, *more, **named):
    status, body = call(path, *more, **named)
    assert status == 200, (path, status, body)
    return body


class Computer:
    def __init__(self, folder):
        self.home = pathlib.Path(folder)
        self.server = self.home / ".config/cairn/server"
        keep = ("PATH", "DOCKER_HOST", "DOCKER_CONFIG", "TMPDIR", "SSL_CERT_FILE")
        self.env = {name: os.environ[name] for name in keep if name in os.environ}
        self.env |= {
            "HOME": folder,
            "CAIRN_V2": "1",
            "CAIRN_NO_UPDATE_CHECK": "1",
            "CAIRN_SERVER_IMAGE": IMAGE,
            "CAIRN_WEB_IMAGE": WEB,
        }
        # Only what this test puts there is an agent of this computer.
        tools = self.home / "tools"
        tools.mkdir()
        for name in ("docker", "id", "hostname", "git", "lsof", "ss", "sh", "env"):
            if found := shutil.which(name):
                (tools / name).symlink_to(found)
        self.env["PATH"] = str(tools)
        # A version that never starts is waited for, and nothing here needs two minutes.
        self.env["CAIRN_TEST_PATIENCE"] = "60"

    def up(self, *words, fails=False, **env):
        done = subprocess.run([CAIRN, "up", *words], env=self.env | env, capture_output=True, text=True, timeout=400)
        said = done.stdout + done.stderr
        print("   ", said.strip().replace("\n", "\n    "))
        assert (done.returncode != 0) == fails, said
        return said

    def setting(self, name):
        for line in (self.server / ".env").read_text().splitlines():
            if line.startswith(f"{name}="):
                return line.split("=", 1)[1].strip("'")

    def set(self, name, value):
        text = (self.server / ".env").read_text().replace(f"{name}='{self.setting(name)}'", f"{name}='{value}'")
        (self.server / ".env").write_text(text)

    def key(self):
        return json.loads((self.home / ".config/cairn/config.json").read_text())["token"]

    def image(self, service="server", project="cairn"):
        return docker("inspect", "--format", "{{.Config.Image}}", f"{project}-{service}-1")


def step(text):
    print(f"== {text}", flush=True)


def secret(said):
    return said.split("/start#")[1].split()[0]


def save(key, text):
    return ok("v2/memories", {"answer": text, "topic": "Tests"}, key, at=True)["code"]


def has(key, code, text):
    return text in json.dumps(ok(f"v2/memories/{code}", token=key, at=True))


def new_server(pc):
    step("a port that is taken: it names the program, and nothing was changed")
    with socket.socket() as other:
        other.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        other.bind(("127.0.0.1", 3111))
        other.listen()
        said = pc.up(fails=True)
        assert "port 3111 is taken by" in said and "--port-server" in said
        assert not (pc.server / ".env").exists() and not docker("ps", "-aq", "--filter", "label=com.docker.compose.project=cairn")

    step("the first line on a clean computer")
    said = pc.up()
    assert "Started: db, server, web, backup" in said
    first = secret(said)
    status, _ = call("auth/bootstrap", {"email": "eve@example.test", "password": PASSWORD})
    assert status == 403, "a stranger made the first account"
    status, page, _ = app("start")
    assert status == 200 and b"<title>Start" in page
    for path in (pc.server, pc.server / ".env", pc.server / "compose.yaml"):
        assert path.stat().st_mode & 0o077 == 0, f"others can read {path}"

    step("the same line again: another link, and the older one ends")
    second = secret(pc.up())
    account = {"email": EMAIL, "password": PASSWORD}
    begin = lambda secret: app("api/cairn/v2/start", account | {"secret": secret})
    assert begin(first)[0] == 404
    status, _, pc.cookie = begin(second)
    assert status == 200 and pc.cookie.startswith("cairn_token=")
    assert begin(second)[0] == 404

    step("and it goes on: this computer is connected, and a memory came back")
    said = pc.up()
    assert "Works: saved a memory, found it again" in said, said
    key = pc.key()
    pc.up()
    assert pc.key() == key, "a second run made another key"
    return key


def update(pc, key):
    code = save(key, "The staging server restarts at 04:00.")
    step("an update to a version that doesn't start: the old one runs again, with everything")
    docker("build", "-t", "cairn-smoke-broken", "-", input=f'FROM {IMAGE}\nCMD ["sh", "-c", "echo no; sleep 1; exit 1"]\n')
    pc.set("CAIRN_VERSION", "0.1.20")
    said = pc.up(fails=True, CAIRN_SERVER_IMAGE="cairn-smoke-broken")
    assert "The old version runs again" in said, said
    assert pc.image() == IMAGE and pc.setting("CAIRN_VERSION") == "0.1.20"
    assert has(key, code, "04:00")
    assert not (pc.server / "before").exists() and not (pc.server / "next").exists()

    step("stopped at any moment: the same line goes on, and nothing is lost")
    docker("tag", IMAGE, "cairn-smoke-newer")
    for seconds in (0.3, 1, 2, 3, 4.5, 6, 8):
        pc.set("CAIRN_VERSION", "0.1.20")
        newer = pc.env | {"CAIRN_SERVER_IMAGE": "cairn-smoke-newer"}
        one = subprocess.Popen([CAIRN, "up"], env=newer, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)
        time.sleep(seconds)
        os.killpg(one.pid, signal.SIGKILL)
        one.wait()
        until = time.time() + 60
        while call("health")[0] != 200 if answers() else True:
            assert time.time() < until, f"stopped after {seconds} s, and no server answers"
            time.sleep(0.5)
        assert has(key, code, "04:00"), seconds
        print(f"    stopped after {seconds} s: {pc.image()} {sorted(path.name for path in pc.server.iterdir())}")
        pc.up(CAIRN_SERVER_IMAGE="cairn-smoke-newer")
        assert has(key, code, "04:00") and pc.image() == "cairn-smoke-newer"
        assert not (pc.server / "before").exists()
    names = sorted((pc.server / "backups").iterdir())
    assert names and all(name.stat().st_mode & 0o077 == 0 for name in names)
    return code


def domain(pc, key, code):
    step("HTTPS for a domain, with one door to the outside")
    root = pc.home / "root.crt"
    names = {"SSL_CERT_FILE": str(root)}
    one = subprocess.Popen([CAIRN, "up", "--domain", DOMAIN], env=pc.env | names, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    # Caddy signs names under .localhost itself. This computer trusts it from the moment the file is there.
    until = time.time() + 120
    while not root.exists() and time.time() < until:
        made = subprocess.run(["docker", "exec", "cairn-caddy-1", "cat", "/data/caddy/pki/authorities/local/root.crt"], capture_output=True)
        if made.returncode == 0 and made.stdout:
            root.write_bytes(made.stdout)
        time.sleep(0.5)
    said = one.communicate(timeout=200)[0]
    print("   ", said.strip().replace("\n", "\n    "))
    if one.returncode != 0:
        # Who has the ports 80 and 443 of this computer?
        subprocess.run(["sudo", "-n", "ss", "-ltnp", "( sport = :80 or sport = :443 )"], check=False)
    assert one.returncode == 0 and "HTTPS: certificate ready" in said
    trusted = ssl.create_default_context(cafile=str(root))
    for path, what in (("agent/cairn-memory/health", b"ok"), ("", b"<html")):
        with urllib.request.urlopen(f"https://{DOMAIN}/{path}", context=trusted, timeout=30) as reply:
            assert what in reply.read(), path
    ports = docker("ps", "--filter", "label=com.docker.compose.project=cairn", "--format", "{{.Names}} {{.Ports}}")
    for line in ports.splitlines():
        assert line.startswith("cairn-caddy") or "0.0.0.0" not in line and "[::]" not in line, line
    # The other computers' address is the domain. This one was connected before, and stays.
    assert pc.key() == key and has(key, code, "04:00")


def other_computer(pc):
    step("the line of the page Devices: this server's version, and its address")
    for name, line in (("install.sh", "version='v"), ("install.ps1", "$version = 'v")):
        status, script, _ = app(name)
        text = script.decode()
        assert status == 200 and line in text and "http://127.0.0.1:3111" in text, text[:800]


def move(pc, code):
    step("a backup from the app starts another server, with its accounts and memories")
    assert app("api/cairn/v2/server/backup", {}, pc.cookie)[0] == 200
    before, until = None, time.time() + 90
    while before is None:
        assert time.time() < until, "no backup after the button was pressed"
        time.sleep(1)
        page = json.loads(app("api/cairn/v2/server", cookie=pc.cookie)[1])
        newest = page["backups"][0]["name"]
        wanted = docker("exec", "cairn-db-1", "psql", "-U", "cairn", "-Atc", "select count(*) from cairn.server_state where key = 'backup_wanted'")
        before = newest if wanted == "0" else None
    status, file, _ = app(f"api/cairn/v2/server/backups/{before}", cookie=pc.cookie)
    assert status == 200 and file[:5] == b"PGDMP" and len(file) == page["backups"][0]["bytes"]
    key = pc.key()
    clean("cairn")
    shutil.rmtree(pc.server)
    link = secret(pc.up())
    assert app("api/cairn/v2/start/backup", raw=b"PGDMP but not really", cairn_start=link)[0] == 400
    status, said, _ = app("api/cairn/v2/start/backup", raw=file, cairn_start=link)
    assert status == 200 and json.loads(said)["accounts"] == 1, said
    until = time.time() + 60
    while app("api/cairn/auth/login", {"email": EMAIL, "password": PASSWORD})[0] != 200:
        assert time.time() < until, "nobody can sign in after the backup"
        time.sleep(1)
    assert has(key, code, "04:00"), "the key of a computer doesn't work any more"
    assert "Works: saved a memory" in pc.up()


def take_down(pc, key, code):
    step("taken down, and started again with everything")
    done = subprocess.run([CAIRN, "uninstall", "--server"], env=pc.env, capture_output=True, text=True, timeout=300)
    print("   ", (done.stdout + done.stderr).strip().replace("\n", "\n    "))
    assert done.returncode == 0 and not answers()
    assert docker("volume", "ls", "-q", "--filter", "name=^cairn_db$") == "cairn_db"
    pc.up(SSL_CERT_FILE=str(pc.home / "root.crt"))
    assert has(key, code, "04:00")
    step("somebody lost the settings: the database gets a new password from inside")
    (pc.server / ".env").unlink()
    pc.up()
    assert has(key, code, "04:00")


OLD_FILE = """services:
  db:
    image: pgvector/pgvector:1.0.0-pg17
    environment:
      POSTGRES_USER: cairn
      POSTGRES_DB: cairn
      POSTGRES_PASSWORD: ${POSTGRES_PASSWORD:?set POSTGRES_PASSWORD}
    volumes:
      - cairn_data:/var/lib/postgresql/data
    healthcheck:
      test: ["CMD-SHELL", "pg_isready -U cairn -d cairn"]
      interval: 5s
      timeout: 5s
      retries: 20
  server:
    image: %s
    environment:
      CAIRN_DATABASE_URL: postgres://cairn:${POSTGRES_PASSWORD}@db:5432/cairn
    depends_on:
      db:
        condition: service_healthy
    ports:
      - "127.0.0.1:3111:3111"
  web:
    image: %s
    environment:
      CAIRN_API_URL: http://server:3111
    depends_on:
      - server
    ports:
      - "127.0.0.1:3000:3000"
volumes:
  cairn_data:
"""


def older(pc):
    step("a server of 0.1.24 that its owner started with an own file")
    for image, name in ((OLDER, REAL[0]), (OLDER_WEB, REAL[1])):
        if image != name:
            docker("tag", image, name)
    folder = pc.home / "my cairn"
    folder.mkdir()
    file = folder / "compose.yaml"
    file.write_text(OLD_FILE % REAL)
    # The password was typed in the shell, so no file has it.
    shell = os.environ | {"POSTGRES_PASSWORD": "typed-once"}
    subprocess.run(["docker", "compose", "-p", PROJECT, "up", "-d", "--wait"], cwd=folder, env=shell, check=True, capture_output=True)
    until = time.time() + 60
    while not answers() or call("health")[0] != 200:
        assert time.time() < until
        time.sleep(0.5)
    web = ok("auth/bootstrap", {"email": EMAIL, "password": PASSWORD})["token"]
    key = ok("devices/register", {"name": "laptop"}, web)["token"]
    lesson = {"title": "Staging", "summary": "The staging server restarts at 04:00.", "reason": "The provider does it.", "kind": "fact"}
    old_id = ok("remember", lesson, key)["id"]

    step("an update that fails leaves it as it was")
    docker("build", "-t", "cairn-smoke-broken", "-", input=f'FROM {IMAGE}\nCMD ["sh", "-c", "echo no; sleep 1; exit 1"]\n')
    said = pc.up(fails=True, CAIRN_SERVER_IMAGE="cairn-smoke-broken")
    assert "The old version runs again" in said
    assert pc.image("server", PROJECT) == REAL[0] and not (pc.server / ".env").exists()
    assert ok(f"memories/{old_id}", token=key)

    step("the same line updates it")
    said = pc.up()
    assert "Server and app: 0.1 to" in said
    assert file.read_text() == OLD_FILE % REAL, "the file of its owner was changed"
    found = ok("v2/memories/search", {"query": "when does staging restart"}, key, at=True)
    assert "04:00" in json.dumps(found)
    code = save(key, "Invoices are numbered per country.")
    pc.up()
    assert has(key, code, "per country")

    step("and back to 0.1, with what was saved since")
    said = pc.up("--back-to-0.1")
    assert pc.image("server", PROJECT) == REAL[0]
    found = ok("search", {"query": "invoices numbered"}, key)
    assert "per country" in json.dumps(found), found
    assert not docker("ps", "-aq", "--filter", f"name={PROJECT}-cairn-backup")


def answers():
    with socket.socket() as probe:
        return probe.connect_ex(("127.0.0.1", 3111)) == 0


def clean(project):
    """Only what this test made: it checked before that there was nothing."""
    filters = "--filter", f"label=com.docker.compose.project={project}"
    for kind, words in (("container", ["-f"]), ("volume", []), ("network", [])):
        ids = docker(kind, "ls", *(["-a"] if kind == "container" else []), "-q", *filters).split()
        if ids:
            docker(kind, "rm", *words, *ids)


def main():
    parts = sys.argv[1:] or ["old", "new"]
    here = docker("ps", "-a", "--format", "{{.Names}}", "--filter", "name=^cairn-(db|server|web|backup)-")
    volume = docker("volume", "ls", "-q", "--filter", "name=^cairn_db$")
    if here or volume:
        sys.exit(f"a server of Cairn is here already ({here} {volume}): this test never touches it")
    with tempfile.TemporaryDirectory(prefix="cairn-up-") as folder:
        try:
            if "old" in parts and OLDER:
                (old := pathlib.Path(folder) / "old").mkdir()
                older(Computer(str(old)))
                clean(PROJECT)
            if "new" in parts:
                (new := pathlib.Path(folder) / "new").mkdir()
                pc = Computer(str(new))
                key = new_server(pc)
                code = update(pc, key)
                other_computer(pc)
                move(pc, code)
                domain(pc, key, code)
                take_down(pc, key, code)
        except BaseException:
            print(docker("logs", "--tail", "40", "cairn-server-1", check=False), file=sys.stderr)
            raise
        finally:
            clean(PROJECT)
            clean("cairn")
    print("cairn up: all of it holds")


if __name__ == "__main__":
    main()
