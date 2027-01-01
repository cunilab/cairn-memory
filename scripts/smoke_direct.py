#!/usr/bin/env python3
"""`cairn up --direct` with real services: install, go on, update, go back, move to Docker and back, take down.

Runs on Linux, macOS and Windows. Needs PostgreSQL 17 or 18 with pgvector and Node.js 24. CAIRN_BINARY and
CAIRN_SERVER_BINARY name debug builds of this checkout, and the app must be built (apps/web). A made-up release on
this computer serves them. CAIRN_SMOKE_DATABASE_URL is a database elsewhere, its password in PGPASSWORD; without it the
one on this computer is used. Where systemd isn't there, a stand-in starts the programs.

  smoke_direct.py missing    only what is said when something isn't there
  smoke_direct.py            everything else
"""

import hashlib
import http.server
import io
import json
import os
import pathlib
import platform
import shutil
import signal
import subprocess
import sys
import tarfile
import tempfile
import threading
import time

import smoke_up
from smoke_up import EMAIL, PASSWORD, ROOT, answers, app, call, has, ok, save, secret, step

WINDOWS, MAC = os.name == "nt", sys.platform == "darwin"
EXE = ".exe" if WINDOWS else ""
CAIRN = os.environ.get("CAIRN_BINARY", str(ROOT / f"target/debug/cairn{EXE}"))
SERVER = os.environ.get("CAIRN_SERVER_BINARY", str(ROOT / f"target/debug/cairn-server{EXE}"))
DATABASE = os.environ.get("CAIRN_SMOKE_DATABASE_URL")
IMAGES = {name: os.environ[name] for name in ("CAIRN_SERVER_IMAGE", "CAIRN_WEB_IMAGE") if name in os.environ}

# Starts and ends the three programs as systemd would, for a computer without it.
STAND_IN = """#!/usr/bin/env python3
import os, pathlib, shlex, signal, subprocess, sys, time
runs = pathlib.Path(os.environ["HOME"]) / "units"
runs.mkdir(exist_ok=True)
words = [word for word in sys.argv[1:] if word not in ("--user", "--no-ask-password")]
verb, names = words[0], words[1:]
def stop(name):
    file = runs / name
    if file.exists():
        try: os.killpg(int(file.read_text()), signal.SIGKILL)
        except ProcessLookupError: pass
        file.unlink()
for name in names:
    if verb in ("stop", "disable", "restart"):
        stop(name)
    if verb == "restart":
        text = (pathlib.Path(os.environ.get("XDG_CONFIG_HOME") or os.environ["HOME"] + "/.config") / "systemd/user" / name).read_text()
        line = next(line for line in text.splitlines() if line.startswith("ExecStart="))[10:].replace("%%", "%").replace("$$", "$")
        loop = "while :; do " + line + "; sleep 1; done"
        log = open(runs / (name + ".log"), "ab")
        one = subprocess.Popen(["sh", "-c", loop], stdin=subprocess.DEVNULL, stdout=log, stderr=log, start_new_session=True, env=os.environ | {"CAIRN_V2": "1"})
        (runs / name).write_text(str(one.pid))
"""


def packed(folder):
    body = io.BytesIO()
    with tarfile.open(fileobj=body, mode="w:gz") as tar:
        for path in sorted(pathlib.Path(folder).iterdir()):
            tar.add(path, path.name)
    return body.getvalue()


class Release:
    """The listing of GitHub for one version, with its files."""

    def __init__(self, version):
        cpu = {"amd64": "x86_64", "arm64": "aarch64"}.get(platform.machine().lower(), platform.machine().lower())
        system = "pc-windows-msvc" if WINDOWS else "apple-darwin" if MAC else "unknown-linux-gnu"
        self.server, self.version, self.files, outer = f"cairn-server-{cpu}-{system}{EXE}", version, {}, self

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                name = self.path.rsplit("/", 1)[1]
                if self.path == f"/releases/tags/v{version}":
                    listing = [{"name": name, "browser_download_url": f"{outer.url}/files/{name}"} for name in [*outer.files, "SHA256SUMS"]]
                    body = json.dumps({"tag_name": f"v{version}", "assets": listing}).encode()
                elif name == "SHA256SUMS":
                    body = "".join(f"{hashlib.sha256(body).hexdigest()}  {name}\n" for name, body in outer.files.items()).encode()
                else:
                    body = outer.files.get(name)
                self.send_response(200 if body else 404)
                self.send_header("content-length", str(len(body or b"")))
                self.end_headers()
                try:
                    self.wfile.write(body or b"")
                except OSError:
                    pass  # That `cairn up` was stopped in the middle, on purpose.

            def log_message(self, *_):
                pass

        listener = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.url = f"http://127.0.0.1:{listener.server_port}"
        threading.Thread(target=listener.serve_forever, daemon=True).start()
        web = pathlib.Path(tempfile.mkdtemp()) / "web"
        shutil.copytree(ROOT / "apps/web/.next/standalone", web)
        shutil.copytree(ROOT / "apps/web/.next/static", web / ".next/static")
        model = web.parent / "model"
        model.mkdir()
        (model / "README").write_text("No model in this test\n")
        self.files = {self.server: pathlib.Path(SERVER).read_bytes(), "cairn-web.tar.gz": packed(web), "cairn-model.tar.gz": packed(model)}
        shutil.rmtree(web.parent)


class Computer(smoke_up.Computer):
    """The real home on a real system, because its services start for the real user. CI throws the computer away."""

    def __init__(self, folder, release):
        self.stand_in = not (WINDOWS or MAC) and subprocess.run(["systemctl", "--user", "show-environment"], capture_output=True).returncode != 0
        self.env = dict(os.environ) | {"CAIRN_V2": "1", "CAIRN_NO_UPDATE_CHECK": "1", "CAIRN_UPDATE_URL": f"{release.url}/releases/latest"}
        self.env |= IMAGES
        self.home = pathlib.Path(folder if self.stand_in else pathlib.Path.home())
        if self.stand_in:
            tools = self.home / "bin"
            tools.mkdir()
            for name in ("systemctl", "journalctl", "loginctl"):
                (tools / name).write_text(STAND_IN if name == "systemctl" else "#!/bin/sh\n[ \"$1\" = show-user ] && echo yes; exit 0\n")
                (tools / name).chmod(0o755)
            self.env |= {"HOME": folder, "PATH": f"{tools}{os.pathsep}{os.environ['PATH']}"}
            self.env.pop("XDG_CONFIG_HOME", None), self.env.pop("XDG_DATA_HOME", None)
        # No agent of this computer gets connected by a test.
        self.env |= {"CAIRN_CONFIG": str(self.home / "cairn-smoke" / "config.json")}
        self.server = self.home / "cairn-smoke" / "server"
        programs = {True: "Library/Application Support/Cairn", False: ".local/share/cairn"}[MAC]
        self.programs = pathlib.Path(os.environ["LOCALAPPDATA"]) / "cairn/server" if WINDOWS else self.home / programs

    def up(self, *words, fails=False, **env):
        done = subprocess.run([CAIRN, "up", *words], env=self.env | env, capture_output=True, text=True, timeout=600, stdin=subprocess.DEVNULL)
        said = done.stdout + done.stderr
        print("   ", said.strip().replace("\n", "\n    "), flush=True)
        assert (done.returncode != 0) == fails, said
        return said

    def tell(self):
        """What the system says about the services, after something failed."""
        logs = self.programs.parent / "logs" if WINDOWS else self.home / "Library/Logs/Cairn"
        for file in sorted(logs.glob("*.log")):
            print(f"--- {file}\n" + "\n".join(file.read_text(errors="replace").splitlines()[-25:]))
        if WINDOWS:
            asks = ["schtasks /Query /V /FO LIST /TN \\Cairn\\server", "schtasks /Query /XML /TN \\Cairn\\server", "query session", "C:\\Windows\\System32\\whoami.exe /groups"]
        elif MAC:
            asks = ["launchctl print gui/$(id -u)/cairn.server || launchctl print user/$(id -u)/cairn.server"]
        else:
            asks = [f"systemctl --user status --no-pager cairn-{name}; journalctl --user -u cairn-{name} -n 25 --no-pager" for name in ("server", "web")]
        for ask in asks:
            said = subprocess.run(ask, shell=True, env=self.env, capture_output=True, text=True, errors="replace")
            print(f"--- {ask}\n{(said.stdout + said.stderr).strip()[-4000:]}", flush=True)

    def key(self):
        return json.loads((self.server.parent / "config.json").read_text())["token"]


def missing(pc):
    step("something is missing: it says which, and nothing was changed")
    said = pc.up("--direct", fails=True)
    assert "PostgreSQL 17 or 18 is missing" in said and "Nothing was changed" in said, said
    assert not pc.server.exists() and not pc.programs.exists()


def as_a_person(pc, given):
    """The line. When it may not make the database, it names a file, and an administrator runs that once."""
    done = subprocess.run([CAIRN, "up", "--direct", *given], env=pc.env, capture_output=True, text=True, timeout=600, stdin=subprocess.DEVNULL)
    said = done.stdout + done.stderr
    print("   ", said.strip().replace("\n", "\n    "))
    if "Read this file, run it once" not in said:
        assert done.returncode == 0, said
        return said
    line = said.strip().splitlines()[-1]
    print(f"    $ {line}")
    subprocess.run(line, shell=True, check=True)
    return pc.up("--direct", *given)


def install(pc):
    given = ["--database-url", DATABASE] if DATABASE else []
    step("no Node.js: nothing was changed")
    old = pc.home / "old-node"
    old.mkdir(exist_ok=True)
    fake = old / ("node.cmd" if WINDOWS else "node")
    fake.write_text("@echo v20.1.0\n" if WINDOWS else "#!/bin/sh\necho v20.1.0\n")
    fake.chmod(0o755)
    said = pc.up("--direct", *given, fails=True, PATH=f"{old}{os.pathsep}{pc.env['PATH']}")
    assert "Node.js 20 is too old" in said and not (pc.server / ".env").exists() and not pc.programs.exists(), said

    step("the first line")
    begun = time.time()
    said = as_a_person(pc, given)
    assert "Started: server, web, backup" in said
    assert not (pc.server / "first-time.sql").exists(), "the file with the passwords is still there"
    print(f"    {time.time() - begun:.0f} s")
    status, _, pc.cookie = app("api/cairn/v2/start", {"email": EMAIL, "password": PASSWORD, "secret": secret(said)})
    assert status == 200
    said = pc.up()
    assert "Works: saved a memory, found it again" in said, said
    doctor = subprocess.run([CAIRN, "doctor"], env=pc.env, capture_output=True, text=True).stdout
    assert "runs here without Docker" in doctor, doctor
    return save(pc.key(), "The staging server restarts at 04:00.")


def crash(pc):
    step("a program that ends comes back")
    if WINDOWS:
        subprocess.run(["taskkill", "/F", "/IM", "cairn-server.exe"], check=True, capture_output=True)
    else:
        subprocess.run(["pkill", "-9", "-f", "cairn-server --bind"], check=True)
    until = time.time() + 60
    while answers():
        assert time.time() < until
        time.sleep(0.2)
    while not answers():
        assert time.time() < until, "the server didn't come back"
        time.sleep(0.5)


def update(pc, release, code):
    step("an update to a version that doesn't start: the old one runs again, with everything")
    version = pc.setting("CAIRN_VERSION")
    good = release.files[release.server]

    def older():
        """As if 0.1.20 ran here."""
        until = time.time() + 30
        while (pc.programs / "0.1.20").exists():
            # Windows keeps the file of a program that is just ending.
            shutil.rmtree(pc.programs / "0.1.20", ignore_errors=time.time() < until)
            time.sleep(0.2)
        shutil.copytree(pc.programs / version, pc.programs / "0.1.20")
        pc.set("CAIRN_VERSION", "0.1.20")

    older()
    if not WINDOWS:
        shutil.rmtree(pc.programs / version)
        release.files[release.server] = b'#!/bin/sh\n[ "$1" = --version ] && echo x && exit 0\n[ "$1" = backup ] && exec "' + str(SERVER).encode() + b'" "$@"\nexit 1\n'
        said = pc.up(fails=True, CAIRN_TEST_PATIENCE="15")
        assert "The old version runs again" in said, said
        assert pc.setting("CAIRN_VERSION") == "0.1.20" and has(pc.key(), code, "04:00")
        release.files[release.server] = good
        shutil.rmtree(pc.programs / version)

    step("stopped at any moment: the same line goes on, and nothing is lost")
    for seconds in (0.5, 2, 4):
        one = subprocess.Popen([CAIRN, "up"], env=pc.env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, stdin=subprocess.DEVNULL)
        time.sleep(seconds)
        one.kill()
        one.wait()
        said = pc.up()
        assert has(pc.key(), code, "04:00") and pc.setting("CAIRN_VERSION") == version, said
        older()
    pc.up()
    left = sorted(path.name for path in pc.programs.iterdir() if path.name[0].isdigit())
    assert left == sorted({"0.1.20", version}), left


def to_docker_and_back(pc, code):
    step("from direct to Docker, with everything")
    key = pc.key()
    said = pc.up("--docker")
    assert "Moved, with 1 memories and 1 accounts" in said, said
    assert smoke_up.docker("ps", "-q", "--filter", "name=cairn-server-1") and has(key, code, "04:00")
    second = save(key, "Invoices are numbered per country.")
    step("and back")
    said = pc.up("--direct", *(["--database-url", DATABASE] if DATABASE else []))
    assert "Moved, with 2 memories and 1 accounts" in said, said
    assert not smoke_up.docker("ps", "-q", "--filter", "name=cairn-server-1")
    assert has(key, code, "04:00") and has(key, second, "per country")


def take_down(pc, code):
    step("taken down, and started again with everything")
    done = subprocess.run([CAIRN, "uninstall", "--server"], env=pc.env, capture_output=True, text=True, timeout=300)
    print("   ", (done.stdout + done.stderr).strip().replace("\n", "\n    "))
    assert done.returncode == 0 and not answers()
    pc.up()
    assert has(pc.key(), code, "04:00")
    step("somebody lost the settings: the three logins get new passwords")
    (pc.server / ".env").unlink()
    as_a_person(pc, ["--database-url", DATABASE] if DATABASE else [])
    assert has(pc.key(), code, "04:00")


def main():
    version = subprocess.run([CAIRN, "--version"], capture_output=True, text=True, check=True).stdout.split()[1]
    if answers():
        sys.exit("something answers on port 3111 already: this test never touches it")
    with tempfile.TemporaryDirectory(prefix="cairn-direct-", ignore_cleanup_errors=True) as folder:
        release = Release(version)
        pc = Computer(folder, release)
        if sys.argv[1:] == ["missing"]:
            return missing(pc)
        try:
            code = install(pc)
            crash(pc)
            update(pc, release, code)
            if IMAGES:
                to_docker_and_back(pc, code)
            take_down(pc, code)
        except BaseException:
            pc.tell()
            raise
        finally:
            subprocess.run([CAIRN, "uninstall", "--server"], env=pc.env, capture_output=True)
            if IMAGES:
                smoke_up.clean("cairn")
    print("cairn up --direct: all of it holds")


if __name__ == "__main__":
    main()
