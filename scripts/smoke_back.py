#!/usr/bin/env python3
"""The move to 0.2.0 and the way back, with the real server of an older release: it makes the memories, this
checkout takes them over and adds its own, and the older one goes on with all of them.

  CAIRN_OLDER_SERVER=/path/to/cairn-server CAIRN_TEST_DATABASE_URL=... python3 scripts/smoke_back.py
"""

import json
import os
import re
import secrets
import socket
import subprocess
import time
import urllib.error
import urllib.request
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
DATABASE = os.environ["CAIRN_TEST_DATABASE_URL"]
OLDER = os.environ["CAIRN_OLDER_SERVER"]
SCHEMA = f"back_{secrets.token_hex(6)}"
PASSWORD = "correct horse battery staple"
ROWS = f"SELECT memory_id, md5((to_jsonb(m) - 'embedding' - 'search_tsv')::text) FROM {SCHEMA}.memories m ORDER BY 1"
KINDS = ["decision", "rule", "gotcha", "procedure", "fact"]


def sql(text):
    command = ["psql", DATABASE, "-v", "ON_ERROR_STOP=1", "-qAt", "-F", " ", "-c", text]
    out = subprocess.run(command, capture_output=True, text=True, check=True).stdout
    return [line for line in out.splitlines() if line]


class Server:
    """One of the two programs, on the same schema."""

    def __init__(self, program, **env):
        with socket.socket() as free:
            free.bind(("127.0.0.1", 0))
            self.address = f"127.0.0.1:{free.getsockname()[1]}"
        command = [program, "--database-url", DATABASE, "--schema", SCHEMA, "--bind", self.address]
        self.process = subprocess.Popen(command, env={**os.environ, **env})
        for _ in range(300):
            assert self.process.poll() is None, f"{program} ended"
            try:
                urllib.request.urlopen(f"http://{self.address}/health", timeout=2).close()
                return
            except urllib.error.HTTPError:
                return
            except OSError:
                time.sleep(0.1)
        raise SystemExit(f"{program} doesn't answer")

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.process.terminate()
        self.process.wait(20)

    def ask(self, method, path, body=None, key=None, at=None):
        headers = {"content-type": "application/json"}
        if key:
            headers["authorization"] = f"Bearer {key}"
        if at:
            headers["cairn-at"] = json.dumps(at)
        data = None if body is None else json.dumps(body).encode()
        url = f"http://{self.address}/cairn-memory/{path}"
        request = urllib.request.Request(url, data, headers, method=method)
        try:
            with urllib.request.urlopen(request, timeout=20) as reply:
                return reply.status, json.load(reply)
        except urllib.error.HTTPError as error:
            return error.code, json.loads(error.read() or b"{}")

    def post(self, path, body, key=None, at=None):
        status, reply = self.ask("POST", path, body, key, at)
        assert status == 200, f"{path} {body}: {status} {reply}"
        return reply


def person(server, name, admin=None):
    account = {"email": f"{name}@example.test", "password": PASSWORD}
    if admin:
        server.post("auth/register", account, admin)
        web = server.post("auth/login", account)["token"]
    else:
        web = server.post("auth/bootstrap", account)["token"]
    return web, server.post("devices/register", {"name": name}, web)["token"]


def main():
    subprocess.run(["cargo", "build", "-q", "--locked", "-p", "cairn-server"], cwd=REPO, check=True)
    metadata = ["cargo", "metadata", "--format-version", "1", "--no-deps"]
    metadata = subprocess.run(metadata, cwd=REPO, check=True, capture_output=True).stdout
    newer = Path(json.loads(metadata)["target_directory"]) / "debug/cairn-server"

    with Server(OLDER) as old:
        web, ann = person(old, "ann")
        _, bob = person(old, "bob", web)
        _, cat = person(old, "cat", web)
        shop = old.post("projects/init", {"repository": "git.example.test/shop"}, ann)["project_id"]
        here = {"project_id": shop}
        made = []
        for n in range(30):
            kind = KINDS[n % len(KINDS)]
            note = {"kind": kind, "title": f"Part {n}", "summary": f"Part {n} of the shop listens on port {4100 + n}.",
                    "reason": "Seen in compose.yaml.", "context": here}
            if kind != "rule":
                note["scope"] = "project"
            made.append(old.post("remember", note, bob if n % 6 == 0 else ann)["id"])
    before = sql(ROWS)
    assert len(before) >= 30, len(before)

    at = {"session": "ann-1", "project": shop, "agent": "claude"}
    with Server(str(newer), CAIRN_V2="1", CAIRN_FIRST_ACCOUNT="anybody") as new:
        save = lambda **save: new.post("v2/memories", {"topic": "Shop", **save}, ann, at)["code"]
        moved = save(answer="Part 2 of the shop listens on port 5102.", replaces=made[2])
        hangs = save(answer="npm test hangs in CI. Use npm run test:ci.", instead_of=["npm test"])
        words = {"event_id": "e1", "session_id": "ann-1", "kind": "prompt", "content": "never deploy on fridays", "context": here}
        new.post("observe", words, ann)
        rule = save(answer="Never deploy on Fridays.", rule=True, said="never deploy on fridays")
        mine = save(answer="My train leaves at nine.", space="me")
        new.post(f"v2/memories/{made[3]}/settle", {"choice": "forget"}, web)
    sql(f"""INSERT INTO {SCHEMA}.project_removed (project_id, person_id, removed_by)
              SELECT '{shop}', b.person_id, a.person_id FROM {SCHEMA}.accounts a, {SCHEMA}.accounts b WHERE a.email LIKE 'ann@%' AND b.email LIKE 'bob@%';
            DELETE FROM {SCHEMA}.project_members WHERE person_id = (SELECT person_id FROM {SCHEMA}.accounts WHERE email LIKE 'bob@%');
            UPDATE {SCHEMA}.accounts SET closed_at = now() WHERE email LIKE 'cat@%'""")

    back = [str(newer), "back-to-0.1", "--database-url", DATABASE, "--schema", SCHEMA]
    done = json.loads(subprocess.run(back, check=True, capture_output=True, text=True).stdout.splitlines()[-1])
    print("the way back:", done)
    assert (done["new"], done["corrected"], done["forgotten"], done["accounts"]) == (4, 1, 1, 1), done
    assert [it["person"] for it in done["removed"]] == ["bob@example.test"], done

    after = dict(line.split(" ") for line in sql(ROWS))
    changed = {memory for memory, text in (line.split(" ") for line in before) if after[memory] != text}
    assert changed == {made[2], made[3]}, changed

    with Server(OLDER) as old:
        ids = [made[2], f"mem_v2_{moved}", f"mem_v2_{hangs}", f"mem_v2_{rule}", f"mem_v2_{mine}"]
        got = old.post("get", {"ids": ids}, ann)
        seen = [(it["kind"], it["status"]) for it in got["memories"]]
        expected = [("gotcha", "superseded"), ("fact", "active"), ("gotcha", "active"), ("rule", "active"), ("fact", "active")]
        assert seen == expected and not got.get("missing"), got
        found = old.post("search", {"query": "port of part 2 of the shop", "context": here}, ann)
        assert f"mem_v2_{moved}" in [it["id"] for it in found["results"]], found
        brief = old.post("session/brief", {"session_id": "old-1", "context": here}, ann)["brief"]
        assert "Never deploy on Fridays" in brief, brief
        # It saves as before, also over a memory that it got from 0.2.0.
        note = {"kind": "fact", "title": "Part 2", "summary": "Part 2 of the shop listens on port 5202.", "reason": "Moved.",
                "scope": "project", "supersedes": f"mem_v2_{moved}", "context": here}
        newest = old.post("remember", note, ann)["id"]
        # Who was removed or closed gets nothing.
        for key, allowed in ((bob, (200, 403, 404)), (cat, (401, 403))):
            old.ask("POST", "remember", {**note, "summary": "Hello again.", "supersedes": None}, key)
            status, found = old.ask("POST", "search", {"query": "port of part 1 of the shop", "context": here}, key)
            assert status in allowed, (status, found)
            theirs = [it for it in found.get("results", []) if not re.search(r"Hello again|Part (0|6|12|18|24) ", it["summary"])]
            assert not theirs, theirs
        login = {"email": "cat@example.test", "password": PASSWORD}
        assert old.ask("POST", "auth/login", login)[0] in (401, 403)

    with Server(str(newer), CAIRN_V2="1", CAIRN_FIRST_ACCOUNT="anybody") as new:
        status, memory = new.ask("GET", f"v2/memories/{moved}", None, ann, at)
        assert (status, memory["state"]) == (200, "replaced"), memory
        status, memory = new.ask("GET", f"v2/memories/{newest}", None, ann, at)
        assert (status, memory["state"]) == (200, "current"), memory
    print("there, back and there again: nothing is lost")


if __name__ == "__main__":
    try:
        main()
    finally:
        sql(f"DROP SCHEMA IF EXISTS {SCHEMA} CASCADE")
