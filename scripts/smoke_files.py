#!/usr/bin/env python3
"""One large file from a computer to the server and to another computer, broken off three times.

  CAIRN_TEST_DATABASE_URL=... python3 scripts/smoke_files.py [GB]     5 without a number

The real server and the real `cairn`, both debug builds of this checkout. Nothing goes over a network. The server must
need at most 200 MB more memory than before it, and the sender may send again only the part that was cut.
"""

import hashlib
import os
import pathlib
import secrets
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
import json

ROOT = pathlib.Path(__file__).resolve().parent.parent
EXE = ".exe" if os.name == "nt" else ""
CAIRN = os.environ.get("CAIRN_BINARY", str(ROOT / f"target/debug/cairn{EXE}"))
SERVER = os.environ.get("CAIRN_SERVER_BINARY", str(ROOT / f"target/debug/cairn-server{EXE}"))
DATABASE = os.environ["CAIRN_TEST_DATABASE_URL"]
SCHEMA = f"files_{secrets.token_hex(6)}"
MB = 1_000_000
MOST = 200 * MB


class Server:
    def __init__(self, folder):
        with socket.socket() as free:
            free.bind(("127.0.0.1", 0))
            self.address = f"127.0.0.1:{free.getsockname()[1]}"
        self.folder = folder
        self.start()

    def start(self):
        command = [SERVER, "--database-url", DATABASE, "--schema", SCHEMA, "--bind", self.address]
        env = os.environ | {"CAIRN_V2": "1", "CAIRN_FIRST_ACCOUNT": "anybody", "CAIRN_FILES": str(self.folder), "CAIRN_TEST_ANY_ROOM": "1"}
        self.process = subprocess.Popen(command, env=env, stdout=subprocess.DEVNULL)
        for _ in range(600):
            assert self.process.poll() is None, "the server ended"
            try:
                urllib.request.urlopen(f"http://{self.address}/cairn-memory/health", timeout=2).close()
                return
            except urllib.error.HTTPError:
                return
            except OSError:
                time.sleep(0.1)
        raise SystemExit("the server doesn't answer")

    def kill(self):
        self.process.kill()
        self.process.wait()

    def memory(self, peak=False):
        """In bytes, where the system says it."""
        status = pathlib.Path(f"/proc/{self.process.pid}/status")
        if not status.exists():
            return None
        name = "VmHWM:" if peak else "VmRSS:"
        return next(int(line.split()[1]) * 1024 for line in status.read_text().splitlines() if line.startswith(name))

    def ask(self, path, body, key=None):
        headers = {"content-type": "application/json"} | ({"authorization": f"Bearer {key}"} if key else {})
        request = urllib.request.Request(f"http://{self.address}/cairn-memory/{path}", json.dumps(body).encode(), headers)
        with urllib.request.urlopen(request, timeout=30) as reply:
            return json.load(reply)

    def arrived(self):
        return sum(part.stat().st_size for part in (self.folder / "parts").glob("*"))


class Computer:
    def __init__(self, home, server, web, name):
        home.mkdir()
        self.env = {name: value for name, value in os.environ.items() if not name.startswith(("CAIRN_", "XDG_"))}
        self.env |= {"HOME": str(home), "USERPROFILE": str(home), "APPDATA": str(home), "LOCALAPPDATA": str(home)}
        self.env |= {"CAIRN_V2": "1", "CAIRN_NO_UPDATE_CHECK": "1", "CAIRN_TEST_OUTBOX_MANUAL": "1", "CAIRN_TEST_ONE_TRY": "1"}
        self.home = home
        key = server.ask("devices/register", {"name": name}, web)["token"]
        self.run("setup", f"http://{server.address}", input=key)

    def run(self, *words, **more):
        done = subprocess.run([CAIRN, *words], env=self.env, cwd=self.home, capture_output=True, text=True, timeout=1500, **more)
        assert done.returncode == 0, done.stdout + done.stderr
        return done.stdout

    def sends(self):
        return subprocess.Popen([CAIRN, "files", "send"], env=self.env, cwd=self.home)


def write(path, size):
    """Bytes that no disk and no line can make smaller, each part another one."""
    block, sha = os.urandom(4 * MB), hashlib.sha256()
    with path.open("wb") as file:
        for n in range(0, size, len(block)):
            part = n.to_bytes(8, "big") + block[8 : min(len(block), size - n)]
            file.write(part)
            sha.update(part)
    return sha.hexdigest()


def hash_of(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def main():
    size = int(float(sys.argv[1] if len(sys.argv) > 1 else 5) * 1000 * MB)
    began = time.time()
    say = lambda text: print(f"{time.time() - began:6.1f} s  {text}", flush=True)
    with tempfile.TemporaryDirectory(prefix="cairn-large-") as folder:
        folder = pathlib.Path(folder)
        server = Server(folder / "shelf")
        try:
            web = server.ask("auth/bootstrap", {"email": "sam@example.test", "password": "correct horse battery staple"})["token"]
            one, two = (Computer(folder / name, server, web, name) for name in ("laptop", "tower"))
            video = folder / "video.bin"
            wanted = write(video, size)
            say(f"a file of {size / MB:.0f} MB")
            saved = one.run("save", "The recording of the demo in December.", "--topic", "Demo", "--file", str(video))
            code = saved.split()[2].strip(".")
            video.unlink()
            say(f"saved: {saved.strip().splitlines()[0]}")
            before, most = server.memory(), 0

            for share, what in ((0.2, "the sender"), (0.45, "the server"), (0.7, "the sender")):
                sender = one.sends()
                while server.arrived() < share * size:
                    assert sender.poll() is None, "the sender ended by itself"
                    time.sleep(0.02)
                there = server.arrived()
                if what == "the server":
                    most = max(most, server.memory(peak=True) or 0)
                    server.kill()
                    sender.wait(60)
                    server.start()
                else:
                    sender.send_signal(signal.SIGKILL if os.name != "nt" else signal.SIGTERM)
                    sender.wait(60)
                assert server.arrived() >= there, "what had arrived is gone"
                say(f"{what} was stopped at {there / MB:.0f} MB")
            assert one.sends().wait(1500) == 0
            assert server.arrived() == 0 and [file.name for file in server.folder.iterdir() if file.is_file()] == [wanted]
            say("all of it is there, under its hash")
            told = two.run("get", code, "--open").splitlines()
            line = next(n for n, line in enumerate(told) if line.startswith("file: "))
            copy = pathlib.Path(told[line + 1].strip())
            assert copy.stat().st_size == size and hash_of(copy) == wanted
            say("the other computer has the same bytes")
            if before:
                most = max(most, server.memory(peak=True))
                say(f"the server used {before / MB:.0f} MB before, and {most / MB:.0f} MB at most")
                assert most - before <= MOST, "too much memory for one file"
        finally:
            server.kill()
            if shutil.which("psql"):
                subprocess.run(["psql", DATABASE, "-qc", f"DROP SCHEMA IF EXISTS {SCHEMA} CASCADE"], stderr=subprocess.DEVNULL)


if __name__ == "__main__":
    main()
