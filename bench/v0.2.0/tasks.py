#!/usr/bin/env python3
"""Row 1 of the 0.2.0 plan: which facts reach an agent, and when? 34 tasks in three wordings.

    python3 bench/v0.2.0/tasks.py --bin DIR [--model-dir DIR] [--others N] [--v2 lessons|rules] [--out FILE]

DIR holds `cairn` and `cairn-server` of the version to measure. Everything goes through its real hooks and MCP
tools, on throwaway databases beside CAIRN_TEST_DATABASE_URL. No agent runs: the saves, messages and searches
are fixed. So this shows what reaches an agent, not whether the agent solves the task.

With --v2 the programs run as 0.2.0. An agent of 0.2.0 also sends a topic and search words: asks-tasks.json and
topics-tasks.json, written from each saved memory alone. `lessons` saves everything as a lesson, so only the moments
of recall can bring it. `rules` saves what the person laid down as a rule, in their words, as an agent should.
"""
import argparse
import collections
import json
import os
import subprocess
import sys
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from urllib.parse import urlsplit

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parents[1] / "scripts")]

import bench
import bench_distractors
from background import personal_notes, project_notes
from bench_coding import _run_hook

DATA = json.loads((HERE / "tasks.json").read_text())
TASKS = {t["id"]: t for t in DATA["tasks"]}
WORDINGS = ("same words", "other words", "Indonesian")
PEOPLE = {"ana": ("laptop", "tablet"), "budi": ("budi-pc",)}
ASKS = json.loads((HERE / "asks-tasks.json").read_text())
TOPICS = json.loads((HERE / "topics-tasks.json").read_text())
PASSWORD = "correct horse battery staple"
BUSY = """select (select count(*) from cairn.jobs where kind in ('embed','consolidate','link') and status in ('pending','running'))
               + (select count(*) from cairn.memories where embedding is null and %s)"""


class Cairn:
    """One database with its own server. `copy_of` starts from the memories of another one."""
    made, lock = 0, threading.Lock()

    def __init__(self, args, work, copy_of=None):
        with Cairn.lock:
            Cairn.made += 1
            self.name = f"cairn_tasks_{os.getpid()}_{Cairn.made}"
        self.args, self.dir = args, work / self.name
        self.v2 = {"CAIRN_V2": "1", "CAIRN_FIRST_ACCOUNT": "anybody"} if args.v2 else {}
        self.dir.mkdir()
        self.sql("postgres", f"create database {self.name}" + (f" template {copy_of.name}" if copy_of else ""))
        self.tokens = dict(copy_of.tokens) if copy_of else {}
        self.project = copy_of.project if copy_of else None
        port = bench.free_port()
        self.url = f"http://127.0.0.1:{port}"
        command = [args.bin / "cairn-server", "--database-url", self.at(self.name), "--bind", f"127.0.0.1:{port}"]
        if args.model_dir:
            command += ["--embedding-model-dir", args.model_dir]
        self.log = open(self.dir / "server.log", "w")
        self.server = subprocess.Popen(command, stdout=self.log, stderr=self.log, cwd=self.dir,
                                       env={"PATH": os.environ["PATH"], "HOME": str(self.dir), **self.v2})
        self.http = bench.Http(self.url + "/cairn-memory")
        for _ in range(600):
            try:
                self.semantic = self.http.call("/health").get("semantic_search")
                break
            except OSError:
                if self.server.poll() is not None:
                    raise RuntimeError((self.dir / "server.log").read_text())
                time.sleep(0.05)

    def at(self, database):
        return urlsplit(os.environ["CAIRN_TEST_DATABASE_URL"])._replace(path="/" + database).geturl()

    def sql(self, database, query):
        return bench.run(["psql", self.at(database), "-qAtc", query]).stdout.strip()

    def accounts(self):
        admin = self.http.call("/auth/bootstrap", {"email": "ana@test.example", "password": PASSWORD})["token"]
        budi = {"email": "budi@test.example", "password": PASSWORD}
        self.http.call("/auth/register", budi, admin)
        signed_in = {"ana": admin, "budi": self.http.call("/auth/login", budi)["token"]}
        for person, devices in PEOPLE.items():
            for device in devices:
                self.tokens[device] = self.http.call("/devices/register", {"name": device}, signed_in[person])["token"]

    def seat(self, name, project, device, files=()):
        """A fresh home and a fresh checkout on one device. -> (folder, environment)"""
        root = self.dir / name
        home, folder = root / "home", root / project
        home.mkdir(parents=True)
        for path in (*DATA["projects"][project], *files):
            (folder / path).parent.mkdir(parents=True, exist_ok=True)
            (folder / path).write_text("\n")
        # What is found, not how fast: a debug build on a busy computer may wait longer than a hook does.
        env = {"PATH": os.environ["PATH"], "HOME": str(home), "CAIRN_TEST_RECALL_TIMEOUT_MS": "10000", "XDG_CONFIG_HOME": str(home / ".config"), "CAIRN_NO_UPDATE_CHECK": "1",
               **self.v2, "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_CONFIG_SYSTEM": "/dev/null", "GIT_CEILING_DIRECTORIES": str(root)}
        cairn = str(self.args.bin / "cairn")
        subprocess.run([cairn, "setup", self.url], input=self.tokens[device] + "\n", text=True, env=env, check=True, capture_output=True)
        if project != "desk":
            who = ["-c", "user.name=test", "-c", "user.email=test@test.example"]
            for step in (["init", "-q", "-b", "main"], ["add", "."], [*who, "commit", "-q", "-m", "Start"]):
                bench.run(["git", *step], cwd=folder, env=env)
            if self.project:
                (folder / ".cairn").mkdir()
                (folder / ".cairn/project.json").write_text(self.project)
                bench.run([cairn, "init"], cwd=folder, env=env)
            else:
                bench.run([cairn, "init", project.title()], cwd=folder, env=env)
                self.project = (folder / ".cairn/project.json").read_text()
        return folder, env

    def mcp(self, seat, name, calls):
        client = bench.Mcp(str(self.args.bin / "cairn"), *seat)
        client.rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "tasks", "version": "1"}})
        out = [json.dumps(client.tool(name, **call)[0], ensure_ascii=False) for call in calls]
        client.close()
        return out

    def save_v2(self, seat, saves):
        """What an agent of 0.2.0 sends. -> the codes"""
        folder, env = seat
        client, codes = bench.Mcp(str(self.args.bin / "cairn"), *seat), []
        client.rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "tasks", "version": "1"}})
        for save in saves:
            if save.pop("rule", False):        # only the person makes a rule: in the same session, in their own words
                _run_hook(str(self.args.bin / "cairn"), Path(env["XDG_CONFIG_HOME"]) / "cairn/config.json", folder, env, "saves",
                          {"event": "UserPromptSubmit", "prompt": save["answer"]})
                command = [str(self.args.bin / "cairn"), "save", "-"]
                record = json.dumps({**save, "rule": True, "said": save["answer"][:300]})
                for _ in range(10):            # as the refusal says: the message was still on its way
                    done = subprocess.run(command, input=record, text=True, capture_output=True, cwd=folder,
                                          env={**env, "CAIRN_SESSION": "saves", "CAIRN_AGENT": "claude"})
                    if "said_not_sent" not in done.stderr:
                        break
                text, wrong = done.stdout or done.stderr, done.returncode
            else:
                result = client.rpc("tools/call", {"name": "memory_save", "arguments": save})
                text, wrong = result["content"][0]["text"], result.get("isError")
            if wrong:
                raise RuntimeError(f"{save}: {text}")
            codes.append(text.removeprefix("Saved as ").split()[0].rstrip(".,"))
        client.close()
        return codes

    def search_v2(self, seat, searches):
        client = bench.Mcp(str(self.args.bin / "cairn"), *seat)
        client.rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "tasks", "version": "1"}})
        found = [client.rpc("tools/call", {"name": "memory_search", "arguments": {"query": q}})["content"][0]["text"] for q in searches]
        client.close()
        return found

    def settle(self):
        if self.args.v2 and not self.args.model_dir:
            return                             # a memory is there when the agent has its code
        for _ in range(1200):
            if self.args.v2:
                if self.sql(self.name, "select (select count(*) from cairn.items where state <> 'replaced') <= (select count(*) from cairn.item_vectors)") == "t":
                    return
            elif self.sql(self.name, BUSY % ("true" if self.args.model_dir else "false")) == "0":
                return
            time.sleep(0.1)
        raise RuntimeError("background jobs didn't finish")

    def stop(self, drop=False):
        self.server.terminate()
        self.server.wait(20)
        self.log.close()
        if drop:
            self.sql("postgres", f"drop database {self.name} with (force)")


def others(args, project):
    """Ordinary notes of one person, and made-up ones until there are as many as asked for. -> (project's, own)"""
    mine, own = project_notes(project), personal_notes(project)
    if args.others is not None:
        mine, own = mine[:args.others], own[:max(0, args.others - len(mine))]
        more = [{"kind": n["kind"], "title": n["title"], "text": f"{n['title']}. {n['summary']}"} for n in bench_distractors.make(args.others - len(mine) - len(own))]
        mine, own = (mine + more, own) if project != "desk" else (mine, own + more)
    return mine, own


def note_v2(args, note, space):
    """The title is gone in 0.2.0. What an agent knows besides the answer stands in its topic and search words."""
    title = note["title"]
    save = {"answer": note["text"][:240], "topic": TOPICS.get(title) or title.split()[0].strip("'s")[:40], "space": space,
            "asks": ASKS.get(title) or [f"question about {title}", f"tanya soal {title}"]}
    return save | ({"rule": True} if args.v2 == "rules" and note["kind"] == "rule" and title in ASKS else {})


def background(args, work, project):
    """Weeks of ordinary notes: 156 for each person, 96 where there is no project. Or as many as --others says."""
    cairn = Cairn(args, work)
    cairn.accounts()
    if args.v2:
        mine, own = others(args, project)
        for device in ("laptop",) if project == "desk" else ("laptop", "budi-pc"):
            saves = [note_v2(args, n, "me") for n in own]
            if device == "laptop":
                saves = [note_v2(args, n, "project") for n in mine] + saves
            cairn.save_v2(cairn.seat(f"fill-{device}", project, device), saves)
        cairn.settle()
        cairn.stop()
        return cairn
    for device in ("laptop",) if project == "desk" else ("laptop", "budi-pc"):
        notes = [dict(n, scope="personal") for n in others(args, project)[1]]
        if device == "laptop":
            notes = [dict(n, scope="project") for n in others(args, project)[0]] + notes
        items = [{"kind": n["kind"], "title": n["title"], "summary": n["text"], "reason": "It came up in earlier work.", "scope": n["scope"]}
                 for n in notes]
        cairn.mcp(cairn.seat(f"fill-{device}", project, device), "memory_save", [{"items": items[i:i + 3]} for i in range(0, len(items), 3)])
    cairn.settle()
    cairn.stop()
    return cairn


def memory(args, work, base, task):
    """The earlier sessions of a task save what a careful agent would save."""
    cairn = Cairn(args, work, base)
    if args.v2:
        older = []
        for n, save in enumerate(task["saves"]):
            own = save.get("scope") == "personal" or task["project"] == "desk"
            note = note_v2(args, save, "me" if own else "project")
            # The reply to a save lists the nearest ones, and the agent says which one counts.
            if older and not own:
                note["except" if task["id"] == "C6" else "replaces"] = older[-1]
            older += cairn.save_v2(cairn.seat(f"save-{n}", task["project"], save["device"], save.get("files", ())), [note])
        cairn.settle()
        cairn.stop()
        return cairn
    for n, save in enumerate(task["saves"]):
        note = {"kind": save["kind"], "title": save["title"], "summary": save["text"], "reason": "The person said so in this session."}
        if "scope" in save:
            note["scope"] = save["scope"]
        cairn.mcp(cairn.seat(f"save-{n}", task["project"], save["device"], save.get("files", ())), "memory_save", [note])
    cairn.settle()
    cairn.stop()
    return cairn


def visit(args, work, base, task, wording):
    """The later session, on its own copy. -> the text that each moment brings"""
    cairn = Cairn(args, work, base)
    folder, env = seat = cairn.seat("later", task["project"], task["device"], task.get("files", ()))
    message, searches = task["ask"][wording]

    def hook(event, **more):
        return _run_hook(str(args.bin / "cairn"), Path(env["XDG_CONFIG_HOME"]) / "cairn/config.json", folder, env, f"later-{task['id']}", {"event": event, **more})[0]

    shown = {"start": hook("SessionStart", source="startup"), "message": hook("UserPromptSubmit", prompt=message), "file": ""}
    for path in task.get("opens", ()):
        tool = {"tool_name": "Read", "tool_input": {"file_path": str(folder / path)}}
        shown["file"] += hook("PreToolUse", **tool) + hook("PostToolUse", **tool)
    shown["search"] = "\n".join(cairn.search_v2(seat, searches) if args.v2 else cairn.mcp(seat, "memory_search", [{"query": q} for q in searches]))
    cairn.stop(drop=True)
    return shown


def arrived(task, text):
    """A needed fact is there when all its parts are. A wrong one when its first 60 characters are."""
    if "needs" in task:
        return all(part in text for part in task["needs"])
    return any(save["text"][:60] in text for save in TASKS[task.get("memory_of", task["id"])]["saves"])


def notes_file(task, _):
    """A plain notes file is shown whole at the start: the project's and the person's own."""
    mine = [s for s in TASKS[task.get("memory_of", task["id"])]["saves"] if "scope" not in s or s["person"] == task["person"]]
    notes = project_notes(task["project"]) + personal_notes(task["project"])
    return {"start": "\n".join([n["text"] for n in notes] + [s["text"] for s in mine]), "message": "", "file": "", "search": ""}


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--bin", type=Path, required=True, help="folder with cairn and cairn-server")
    parser.add_argument("--model-dir", help="today's search model. Without it Cairn compares words only")
    parser.add_argument("--v2", choices=("lessons", "rules"), help="run the programs as 0.2.0")
    parser.add_argument("--others", type=int, help="how many other notes are in the store. Without it 156 for each person")
    parser.add_argument("--jobs", type=int, default=4)
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    args.bin = args.bin.resolve()
    version = bench.run([str(args.bin / "cairn"), "--version"]).stdout.split()[-1]
    asked = [(task, wording) for task in TASKS.values() for wording in WORDINGS if wording in task["ask"]]

    with tempfile.TemporaryDirectory(prefix="cairn-tasks.") as folder, ThreadPoolExecutor(args.jobs) as pool:
        work = Path(folder)
        bases = dict(zip(DATA["projects"], pool.map(lambda p: background(args, work, p), DATA["projects"])))
        sources = [t for t in TASKS.values() if "saves" in t]
        stores = dict(zip((t["id"] for t in sources), pool.map(lambda t: memory(args, work, bases[t["project"]], t), sources)))
        shown = list(pool.map(lambda x: visit(args, work, stores[x[0].get("memory_of", x[0]["id"])], *x), asked))
        semantic = next(iter(bases.values())).semantic
        for cairn in (*stores.values(), *bases.values()):
            cairn.sql("postgres", f"drop database {cairn.name} with (force)")
    if bool(args.model_dir) != (semantic == "enabled"):
        raise SystemExit(f"semantic search is {semantic}, model folder {args.model_dir}")

    name = f"Cairn {'0.2.0, everything a lesson' if args.v2 == 'lessons' else '0.2.0' if args.v2 else version}, {'with today’s model' if args.model_dir else 'without a model'}"
    rows = []
    for way, texts in ((name, shown), ("notes file", [notes_file(*x) for x in asked])):
        for (task, wording), text in zip(asked, texts):
            alone = "\n".join(text[k] for k in ("start", "message", "file"))
            rows.append({"way": way, "task": task["id"], "group": task["group"], "wording": wording, "needs": "needs" in task,
                         "alone": arrived(task, alone), "searched": arrived(task, alone + "\n" + text["search"]), "bytes": len(alone.encode())})
    result = collections.OrderedDict()
    for way in (name, "notes file"):
        for wording in WORDINGS:
            def count(field, **where):
                return sum(r[field] for r in rows if r["way"] == way and r["wording"] == wording and all(r[k] == v for k, v in where.items()))
            mine = [r["bytes"] for r in rows if r["way"] == way and r["wording"] == wording]
            result[f"{way}, {wording}"] = {"by itself, of 22": count("alone", needs=True), "after two searches, of 22": count("searched", needs=True),
                                           "wrong memory shown, of 4": count("alone", group="misleading"),
                                           "shown to a task that needs none, of 6": count("alone", group="control") if wording == WORDINGS[0] else None,
                                           "bytes for each task": sum(mine) // len(mine)}
    heads = list(next(iter(result.values())))
    print("| | " + " | ".join(heads) + " |\n|" + " --- |" * (len(heads) + 1))
    for label, row in result.items():
        print(f"| {label} | " + " | ".join("–" if v is None else str(v) for v in row.values()) + " |")
    for wording in WORDINGS:
        print(f"missing, {wording}:", *(r["task"] for r in rows if r["way"] == name and r["wording"] == wording and r["needs"] and not r["alone"]))
    if args.out:
        args.out.write_text(json.dumps({"version": version, "semantic_search": semantic, "result": result, "rows": rows}, indent=1, ensure_ascii=False) + "\n")


if __name__ == "__main__":
    main()
