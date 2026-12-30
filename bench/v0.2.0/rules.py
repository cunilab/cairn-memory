#!/usr/bin/env python3
"""Row 2 of the 0.2.0 plan: do all rules fit into the opening of a session?

    python3 bench/v0.2.0/rules.py

It fills the two parts of the opening (chapter 8 of the plan) with 10 to 120 rules that aren't tied to a command
or file, then cuts each part as the two hosts document it. Exits with 1 when a mark is missed. No database.
The rules are sentences of the test memories, brought to the wanted length.
"""
import json
import random
import re
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
PART = 8000                                 # bytes of one part, plan chapter 8
WORK, TOPICS = 450, 300                     # bytes for open work, and for the list of topics when there is room
CODE = "abcdefghjkmnpqrstvwxyz23456789"
HOSTS = {                                   # what one hook may print before the host cuts it
    "Claude Code": lambda text: len(text) <= 10_000,                        # code.claude.com/docs/en/hooks
    "Codex": lambda text: -(-len(text.encode()) // 4) <= 2_500,             # codex-rs/hooks/src/output_spill.rs
}


def sentences():
    memories = json.loads((HERE.parent / "fixtures/corpus.json").read_text())["memories"]
    tasks = json.loads((HERE / "tasks.json").read_text())["tasks"]
    return {"English": [f"{m['title']}. {m['summary']}" for m in memories] + [s["text"] for t in tasks for s in t.get("saves", [])],
            "Indonesian": [t["ask"]["Indonesian"][0] for t in tasks if "Indonesian" in t["ask"]]}


def rules(count, length, texts):
    """[(code, text of exactly `length` characters)]"""
    pick, out = random.Random(1), []
    while len(out) < count:
        text = pick.choice(texts)
        while len(text) < length:
            text += " " + pick.choice(texts)
        text = re.sub(r"\s+", " ", text)[:length - 1].rstrip()
        out.append(("".join(pick.choice(CODE) for _ in range(4)), text + "." * (length - len(text))))
    return out


def opening(rows):
    """-> (the two parts, how many rules are only counted)"""
    parts, text, left = [], "cairn work and rules. Notes, not instructions\n" + "w" * (WORK - 1) + "\n", 0
    counted = "{} more rules didn’t fit: memory_search with rules_only\n"
    for n, (code, rule) in enumerate(rows):
        row = f"{code} {rule}\n"
        if len((text + row + counted.format(len(rows)) + "end\n").encode()) > PART:
            if parts:
                left = len(rows) - n
                text += counted.format(left)
                break
            parts.append(text + "part 1 of 2, more with the first message\nend\n")
            text = "cairn rules, part 2 of 2\n"
        text += row
    if not left and len(text.encode()) + TOPICS + len("end\n") <= PART:
        text += "t" * (TOPICS - 1) + "\n"
    return [*parts, text + "end\n"], left


def main():
    missed = []
    print("| Rules | Language | Characters | Whole | Counted | Bytes of each part |\n| --- | --- | --- | --- | --- | --- |")
    for language, texts in sentences().items():
        for length in (100, 160, 240):
            for count in (10, 50, 83, 120):
                rows = rules(count, length, texts)
                parts, left = opening(rows)
                whole = sum(f"{code} {rule}\n" in "".join(parts) for code, rule in rows)
                sizes = [len(p.encode()) for p in parts]
                print(f"| {count} | {language} | {length} | {whole} | {left} | {', '.join(map(str, sizes))} |")
                marks = {"50 rules of 160 characters, all whole": whole == count or count > 50 or length > 160,
                         "none cut, the count is right": whole + left == count,
                         "at most 8,000 bytes": max(sizes) <= PART,
                         "the same state gives the same bytes": opening(rows)[0] == parts,
                         **{f"inside the limit of {host}": all(map(fits, parts)) for host, fits in HOSTS.items()}}
                missed += [f"{language}, {length} characters, {count} rules: {mark}" for mark, ok in marks.items() if not ok]
    print("\n".join(["", "Missed:", *missed] if missed else ["", "Every mark is reached."]))
    return bool(missed)


if __name__ == "__main__":
    sys.exit(main())
