#!/usr/bin/env python3
"""Row 3 of the 0.2.0 plan: does Cairn ask about the right memories when a new one is saved?

    python3 bench/v0.2.0/clashes.py [--model all-MiniLM-L6-v2 --model-dir DIR] [--out FILE]

Every save goes into a full store, and Cairn asks about the best three memories with 1.6 points or more.
Found: the memory that the new one contradicts is among them. Needless: Cairn asks although nothing clashes.
The word score was chosen on pairs.txt, and so are the two numbers for meaning. The result to read is the
one on pairs-new.txt: another store, and pairs that nothing was set on.
"""
import argparse
import collections
import json
import re
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parents[1] / "scripts")]

import bench_distractors
from background import personal_notes, project_notes
from words import ROOT, Store, once, word_forms

LIMIT, ASKED = 1.6, 3
MARK_FOUND, MARK_NEEDLESS = 0.90, 0.15
CLASH = ("near words", "other words", "Indonesian")
QUIET = ("same subject", "own project", "other product")
NAME = re.compile(r"`[^`]+`|[\w-]*[/_.][\w/._-]*\w|\b[A-Z][a-z]*[A-Z]\w*|\b[A-Z]{2,}\w*")
NEGATION = set("not never only no without longer any tidak jangan bukan hanya tanpa lagi".split())
# corpus.json has memories that say the same as another one. A question about either is right.
TWINS = {60: 1, 61: 22, 62: 17, 63: 23, 64: 12, 65: 16, 56: 33, 57: 5, 58: 11}

Save = collections.namedtuple("Save", "kind text old without")      # old: the memory it is about. without: not in the store


def names(text):
    return {n.strip("`").lower() for n in NAME.findall(text) if not re.fullmatch(r"[\d.,]+", n)}


def negated(text):
    return bool(NEGATION & set(re.findall(r"[a-z']+", text.lower())))


def pairs(name, key):
    rows = [line.rstrip("\n").split("|") for line in open(HERE / name) if line.strip() and not line.startswith("#")]
    return [Save(kind, text, key(old), None)
            for old, *texts in rows for kind, text in zip((*CLASH, "same subject"), texts)]


def other_product(start, count):
    """Saves that have nothing to do with the store."""
    notes = bench_distractors.make(start + count)[start:]
    return [Save("other product", f"{m['title']}. {m['summary']}", None, None) for m in notes]


def first_set():
    memories = json.loads((ROOT / "bench/fixtures/corpus.json").read_text())["memories"]
    store = [(n, f"{m['title']}. {m['summary']}") for n, m in enumerate(memories)]
    alone = [Save("own project", text, None, n) for n, text in store
             if n not in TWINS and n not in TWINS.values()]
    return store, pairs("pairs.txt", int) + alone + other_product(1000, 200)


def new_set():
    tasks = json.loads((HERE / "tasks.json").read_text())["tasks"]
    facts = {f"{t['id']}.{n}": s["text"] for t in tasks for n, s in enumerate(t.get("saves", []))}
    # The four that a later save replaced, and what only Budi may read.
    facts = {k: v for k, v in facts.items() if k not in ("C1.0", "C3.0", "C4.0", "T4.0", "T3.1")}
    notes = [n["text"] for n in project_notes("harbor") + personal_notes("desk")]
    store = [*facts.items(), *((f"note {n}", text) for n, text in enumerate(notes))]
    # The rule for Bali is an exception to the general one: a question about it would be right.
    alone = [Save("own project", text, None, key) for key, text in facts.items() if not key.startswith("C6")]
    # Twelve parts of one product with the same kind of note: "Billing listens on port 7100". Not in the mark.
    alike = [Save("parallel notes", text, None, key) for key, text in store if key.startswith("note")][::3]
    return store, pairs("pairs-new.txt", str) + alone + other_product(1200, 100) + alike


def signs(store, forms, save, meaning):
    """For each memory of the store what speaks for a clash. `meaning` holds one number for each, or nothing."""
    shared = collections.defaultdict(list)
    for word in once(forms):
        for n in store.having(word):
            shared[n].append(store.weight(word) / store.top)
    out = {}
    for n in range(store.size) if meaning is not None else shared:
        if store.ids[n] == save.without:
            continue
        rare = sorted(shared.get(n, []), reverse=True) + [0, 0, 0]
        text = store.texts[n]
        out[store.ids[n]] = {"words": rare[0] + (rare[1] + rare[2]) / 2,
                              "names": 0.25 * min(2, len(names(text) & names(save.text))) if n in shared else 0,
                              "negation": 0.15 * (negated(text) != negated(save.text)) if n in shared else 0,
                              "meaning": float(meaning[n]) if meaning is not None else 0}
    return out


def score(sign, bar, slope):
    return sign["words"] + sign["names"] + sign["negation"] + slope * max(0, sign["meaning"] - bar)


def count(cases, topic, bar=1, slope=0):
    """-> {kind: [saves, found or asked]}"""
    out = collections.defaultdict(lambda: [0, 0])
    for save, by_memory in cases:
        points = [(score(sign, bar, slope) + 0.5 * (topic and i == save.old), str(i)) for i, sign in by_memory.items()]
        best = sorted((p for p in points if p[0] >= LIMIT), reverse=True)[:ASKED]
        right = {str(i) for i in (save.old, *(twin for twin, first in TWINS.items() if first == save.old))}
        out[save.kind][0] += 1
        out[save.kind][1] += any(i in right for _, i in best) if save.kind in CLASH else bool(best)
    return dict(out)


def rates(counts):
    found, needless = ([sum(counts[k][n] for k in kinds) for n in (1, 0)] for kinds in (CLASH, QUIET))
    return found[0] / found[1], needless[0] / needless[1]
