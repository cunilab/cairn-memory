#!/usr/bin/env python3
"""The install scripts against a made-up release on this computer. Runs on Linux, macOS and Windows.

CAIRN_BINARY names a real `cairn` for the last check; without one a stand-in is installed. No network is used.
"""

import hashlib
import http.server
import os
import pathlib
import platform
import shutil
import subprocess
import sys
import tempfile
import threading

ROOT = pathlib.Path(__file__).resolve().parent.parent
PUBLIC = ROOT / "apps/docs/public"
WINDOWS = os.name == "nt"


def target():
    cpu = {"amd64": "x86_64", "arm64": "aarch64"}.get(platform.machine().lower(), platform.machine().lower())
    return {
        "Windows": "x86_64-pc-windows-msvc.exe",
        "Darwin": f"{cpu}-apple-darwin",
        "Linux": f"{cpu}-unknown-linux-musl",
    }[platform.system()]


ASSET = f"cairn-{target()}"


class Releases:
    """What github.com answers: /latest leads to the page of the newest tag."""

    def __init__(self):
        self.files, self.asked, outer = {}, [], self
        self.latest = "v9.8.7"

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                outer.asked.append(self.path)
                body = outer.files.get(self.path)
                if self.path == "/latest":
                    self.send_response(302)
                    self.send_header("location", f"/tag/{outer.latest}")
                    self.send_header("content-length", "0")
                    return self.end_headers()
                if self.path.startswith("/tag/"):
                    body = b"a page"
                self.send_response(404 if body is None else 200)
                self.send_header("content-length", str(len(body or b"")))
                self.end_headers()
                if self.command == "GET":
                    self.wfile.write(body or b"")

            do_HEAD = do_GET

            def log_message(self, *_):
                pass

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.url = f"http://127.0.0.1:{self.server.server_port}"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def publish(self, version, program, sum_=None):
        sum_ = sum_ or hashlib.sha256(program).hexdigest()
        self.files[f"/download/v{version}/{ASSET}"] = program
        self.files[f"/download/v{version}/SHA256SUMS"] = f"{'0' * 64}  another\n{sum_}  {ASSET}\n".encode()


def stand_in(version):
    """A program that says its version, and writes down how it was called."""
    return f"""#!/bin/sh
if [ "$1" = --version ]; then echo "cairn {version}"; exit 0; fi
printf '%s\\n' "$*" >> "$HOME/called"
""".encode()


class Home:
    def __init__(self, folder, name):
        self.path = pathlib.Path(folder) / name
        self.path.mkdir()
        self.env = {name: os.environ[name] for name in ("SystemRoot", "TEMP", "TMP", "TMPDIR", "PATHEXT", "COMSPEC", "PSModulePath") if name in os.environ}
        self.env |= {"HOME": str(self.path), "USERPROFILE": str(self.path), "SHELL": "/bin/bash", "CAIRN_V2": "1", "CAIRN_NO_UPDATE_CHECK": "1"}
        self.env |= {"LOCALAPPDATA": str(self.path / "Local"), "APPDATA": str(self.path / "Roaming")}
        self.env["PATH"] = os.environ["PATH"] if WINDOWS else "/usr/bin:/bin:/usr/sbin:/sbin"
        self.place = self.path / ("Local/cairn/bin/cairn.exe" if WINDOWS else ".local/bin/cairn")

    def run(self, releases, *words, script=None, shell=None):
        env = self.env | {"CAIRN_RELEASES": releases.url}
        if WINDOWS:
            text = script or (PUBLIC / "install.ps1").read_text()
            file = self.path / "served.ps1"
            file.write_text(text, encoding="utf-8")
            line = f"& ([scriptblock]::Create([IO.File]::ReadAllText('{file}'))) {' '.join(words)}"
            call = [shell or "powershell.exe", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", line]
            done = subprocess.run(call, env=env, capture_output=True, text=True, timeout=300)
        else:
            text = script or (PUBLIC / "install.sh").read_text()
            # As in `curl … | sh -s -- words`, without a terminal.
            call = [shell or "sh", "-s", "--", *words]
            done = subprocess.run(call, env=env, input=text, capture_output=True, text=True, timeout=300, start_new_session=True)
        return done.returncode, done.stdout + done.stderr

    def profiles(self):
        return {path.name: path.read_text() for path in self.path.glob(".*") if path.is_file()}


def check(name, holds, said=""):
    print(("ok   " if holds else "FAIL ") + name)
    if not holds:
        sys.exit(said or "stopped")


def made_up(folder):
    releases = Releases()
    releases.publish("9.8.7", stand_in("9.8.7"))
    shells = [shell for shell in ("sh", "dash", "bash", "zsh") if shutil.which(shell)]
    for shell in shells:
        home = Home(folder, f"clean-{shell}")
        code, said = home.run(releases, "--domain", "cairn.example.com", shell=shell)
        check(f"{shell}: a clean computer", code == 0 and "Checksum matches" in said and home.place.exists(), said)
        called = (home.path / "called").read_text()
        check(f"{shell}: its options go to cairn up", called == "up --domain cairn.example.com\n", called)
        line = f'export PATH="{home.place.parent}:$PATH" # cairn\n'
        check(f"{shell}: new terminals find it", line in "".join(home.profiles().values()))
        before = home.profiles()
        code, said = home.run(releases, shell=shell)
        check(f"{shell}: the same line again changes no profile", code == 0 and home.profiles() == before, said)

    home = Home(folder, "wrong")
    releases.publish("9.8.7", stand_in("9.8.7"), sum_="ab" * 32)
    code, said = home.run(releases)
    check("a wrong checksum installs nothing", code != 0 and "checksum is wrong" in said and not list(home.path.iterdir()), said)
    del releases.files[f"/download/v9.8.7/{ASSET}"]
    code, said = home.run(releases)
    check("a missing file installs nothing", code != 0 and not list(home.path.iterdir()), said)
    releases.publish("9.8.7", b"#!/bin/sh\nexit 1\n")
    code, said = home.run(releases)
    check("a program that doesn't run here replaces nothing", code != 0 and not list(home.path.iterdir()), said)
    text = (PUBLIC / "install.sh").read_text()
    for part in (0.3, 0.6, 0.99):
        home.run(releases, script=text[: int(len(text) * part)])
        check(f"a script that broke off at {part:.0%} does nothing", not list(home.path.iterdir()))

    home = Home(folder, "older")
    other = home.path / "bin"
    other.mkdir()
    (other / "cairn").write_bytes(stand_in("0.1.24"))
    (other / "cairn").chmod(0o755)
    home.env["PATH"] = f"{other}:{home.env['PATH']}"
    releases.publish("9.8.7", stand_in("9.8.7"))
    code, said = home.run(releases)
    now = subprocess.run([other / "cairn", "--version"], capture_output=True, text=True).stdout
    check("an older cairn elsewhere is replaced where it is", code == 0 and now == "cairn 9.8.7\n" and not home.place.exists(), said)
    check("and the profiles stay", not home.profiles())


def real(folder, binary):
    """The script as a server serves it, with a `cairn` that was built here. Nothing answers at that address."""
    version = subprocess.run([binary, "--version"], capture_output=True, text=True, check=True).stdout.split()[1]
    releases = Releases()
    releases.publish(version, pathlib.Path(binary).read_bytes())
    releases.latest = "v0.0.1"
    for shell in ("powershell.exe", "pwsh") if WINDOWS else ("sh",):
        home = Home(folder, f"real-{shell}")
        text = (PUBLIC / ("install.ps1" if WINDOWS else "install.sh")).read_text()
        space = " " if WINDOWS else ""
        for name, value in (("server", "http://127.0.0.1:9"), ("version", f"v{version}")):
            assert text.count(f"{name}{space}={space}''") == 1
            text = text.replace(f"{name}{space}={space}''", f"{name}{space}={space}'{value}'")
        code, said = home.run(releases, script=text, shell=shell)
        check(f"{shell}: the version of the server, and not the newest", "/latest" not in releases.asked and home.place.exists(), said)
        said_version = subprocess.run([home.place, "--version"], capture_output=True, text=True).stdout.split()
        check(f"{shell}: it runs", said_version == ["cairn", version], said)
        check(f"{shell}: without a token nothing is connected", code != 0 and not list(home.path.glob("**/config.json")), said)
        if WINDOWS:
            releases.publish(version, pathlib.Path(binary).read_bytes(), sum_="ab" * 32)
            before = home.place.stat().st_mtime
            code, said = home.run(releases, script=text, shell=shell)
            check(f"{shell}: a wrong checksum installs nothing", "checksum is wrong" in said and home.place.stat().st_mtime == before, said)
            releases.publish(version, pathlib.Path(binary).read_bytes())


def main():
    with tempfile.TemporaryDirectory(prefix="cairn-install-") as folder:
        if not WINDOWS:
            made_up(folder)
        if binary := os.environ.get("CAIRN_BINARY"):
            real(folder, binary)
    print("the install scripts hold")


if __name__ == "__main__":
    main()
