#!/usr/bin/env python3
"""Row 3 of the 0.2.0 plan: does Cairn ask about the right memories when a new one is saved?

    python3 bench/v0.2.0/clashes.py [--models DIR] [--out FILE]

Every save goes into a full store. Two ways to bring the older memory to the agent:

1. The plan: Cairn asks about the best three memories that reach a limit. Found: the memory that the new one
   contradicts is among them. Needless: Cairn asks although nothing clashes.
2. No limit: the reply to a save lists the nearest memories, and asks nothing.

The word score was chosen on pairs.txt, and the numbers for "close in meaning" are set on it here, in a store of
70 and one of 2,070. The result to read is the one on pairs-new.txt: another store, and pairs that nothing was set on.
DIR holds a folder for each search model, made by model.py. Without it only the words are scored.
"""
import argparse
import collections
import itertools
import json
import re
import sys
from pathlib import Path

import numpy as np

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parents[1] / "scripts")]

import bench_distractors
from background import personal_notes, project_notes
from model import MODELS, Model
from words import ROOT, Store, once, word_forms

FOUND, NEEDLESS = 0.90, 0.15                # the pass marks
ASKED = 3
LISTED = 1, 3, 5
CLASH = ("near words", "other words", "Indonesian")
QUIET = ("same subject", "own project", "other product")
NAME = re.compile(r"`[^`]+`|[\w-]*[/_.][\w/._-]*\w|\b[A-Z][a-z]*[A-Z]\w*|\b[A-Z]{2,}\w*")
NEGATION = set("not never only no without longer any tidak jangan bukan hanya tanpa lagi".split())
# corpus.json has memories that say the same as another one. A question about either is right.
TWINS = {60: 1, 61: 22, 62: 17, 63: 23, 64: 12, 65: 16, 56: 33, 57: 5, 58: 11}

Save = collections.namedtuple("Save", "kind text old without")      # old: the memory it is about. without: not in the store
Rule = collections.namedtuple("Rule", "limit form bar slope")       # meaning adds slope * (nearness - bar)
PLAN = Rule(1.6, None, 0, 0)


def pairs(name, key):
    rows = [line.rstrip("\n").split("|") for line in open(HERE / name) if line.strip() and not line.startswith("#")]
    return [Save(kind, text, key(old), None) for old, *texts in rows for kind, text in zip((*CLASH, "same subject"), texts)]


def other_product(start, count):
    """Notes about something else, all different."""
    return [Save("other product", f"{m['title']}. {m['summary']}", None, None) for m in bench_distractors.make(start + count)[start:]]


def filler(count):
    """`count` notes of another product fill the store. The saves about that product differ from all of them."""
    return [(f"other {n}", save.text) for n, save in enumerate(other_product(0, count))] if count else []


def first_set(more=0):
    memories = json.loads((ROOT / "bench/fixtures/corpus.json").read_text())["memories"]
    store = [(n, f"{m['title']}. {m['summary']}") for n, m in enumerate(memories)]
    alone = [Save("own project", text, None, n) for n, text in store if n not in TWINS and n not in TWINS.values()]
    return store + filler(more), pairs("pairs.txt", int) + alone + other_product(2000 if more else 1000, 200)


def new_set(more=0):
    tasks = json.loads((HERE / "tasks.json").read_text())["tasks"]
    facts = {f"{t['id']}.{n}": s["text"] for t in tasks for n, s in enumerate(t.get("saves", []))}
    # The four that a later save replaced, and one that only Budi may read.
    facts = {k: v for k, v in facts.items() if k not in ("C1.0", "C3.0", "C4.0", "T4.0", "T3.1")}
    notes = [n["text"] for n in project_notes("harbor") + personal_notes("desk")]
    store = [*facts.items(), *((f"note {n}", text) for n, text in enumerate(notes)), *filler(more)]
    # The rule for Bali is an exception to the general one: a question about it would be right.
    alone = [Save("own project", text, None, key) for key, text in facts.items() if not key.startswith("C6")]
    # Twelve parts of one product with the same kind of note: "Billing listens on port 7100". Beside the mark.
    alike = [Save("parallel notes", text, None, key) for key, text in store if key.startswith("note")][::3]
    return store, pairs("pairs-new.txt", str) + alone + other_product(2000, 100) + alike


def names(text):
    return {n.strip("`").lower() for n in NAME.findall(text) if not re.fullmatch(r"[\d.,]+", n)}


def negated(text):
    return bool(NEGATION & set(re.findall(r"[a-z']+", text.lower())))


class Case:
    """One set of saves against one store. Rows are saves, columns are memories."""

    def __init__(self, items, saves):
        self.saves = saves
        self.texts = [t for _, t in items], [s.text for s in saves]
        forms = word_forms(self.texts[0] + self.texts[1])
        store = Store(items, forms[:len(items)])
        shape = len(saves), len(items)
        self.words, self.topic, self.right, self.absent = np.zeros(shape), np.zeros(shape), np.zeros(shape, bool), np.zeros(shape, bool)
        about = [(names(t), negated(t)) for t in store.texts]
        for row, (save, words) in enumerate(zip(saves, forms[len(items):])):
            shared = collections.defaultdict(list)
            for word in once(words):
                for n in store.having(word):
                    shared[n].append(store.weight(word) / store.top)
            mine = names(save.text), negated(save.text)
            for n, weights in shared.items():
                rare = sorted(weights, reverse=True) + [0, 0]
                self.words[row, n] = (rare[0] + (rare[1] + rare[2]) / 2 + 0.25 * min(2, len(about[n][0] & mine[0]))
                                      + 0.15 * (about[n][1] != mine[1]))
            for n, key in enumerate(store.ids):
                self.topic[row, n] = save.old is not None and key == save.old
                self.right[row, n] = save.kind in CLASH and (key == save.old or save.old is not None and TWINS.get(key) == save.old)
                self.absent[row, n] = save.without is not None and key == save.without
        self.kinds = np.array([s.kind for s in saves])

    def nearness(self, model):
        old, new = (model(texts, "memory") for texts in self.texts)
        return np.where(self.absent, np.nan, new @ old.T)

    def points(self, rule, topic, near=None):
        more = 0 if near is None else rule.slope * np.maximum(0, near[rule.form] - rule.bar)
        return np.where(self.absent, -1, self.words + 0.5 * topic * self.topic + more)

    def judge(self, points, limit):
        """-> for each save: is a right one among the best three, and does Cairn ask at all"""
        right = np.where(self.right, points, -1).max(1)
        return (right >= limit) & ((points > right[:, None]).sum(1) < ASKED), points.max(1) >= limit

    def rates(self, points, limit):
        found, asked = self.judge(points, limit)
        return found[np.isin(self.kinds, CLASH)].mean(), asked[np.isin(self.kinds, QUIET)].mean()

    def counts(self, points, limit):
        found, asked = self.judge(points, limit)
        return {kind: [int((found if kind in CLASH else asked)[self.kinds == kind].sum()), int((self.kinds == kind).sum())]
                for kind in dict.fromkeys(self.kinds.tolist())}

    def nearest(self, points, most):
        """For each clash: is a right one among the `most` best, whatever its points? A memory with the same points stands before it."""
        clash = np.isin(self.kinds, CLASH)
        right, others = np.where(self.right, points, 0).max(1), np.where(self.right, -1, points)
        return ((right > 0) & ((others >= right[:, None]).sum(1) < most))[clash]

    def at_mark(self, points):
        """Found with the limit that is best for this very set: what no other limit could beat."""
        top = np.sort(points.max(1)[np.isin(self.kinds, QUIET)])[::-1]
        return self.rates(points, top[int(NEEDLESS * len(top))] + 1e-9)[0]


def forms(near, middle, spread):
    """Two ways to read a nearness, because each model spreads it differently. "plain": against all pairs of the first
    set. "stands out": against the other memories of this store."""
    own = np.nanmean(near, 1, keepdims=True), np.nanstd(near, 1, keepdims=True)
    return {"plain": np.nan_to_num((near - middle) / spread, nan=-9), "stands out": np.nan_to_num((near - own[0]) / own[1], nan=-9)}


def settle(cases, nears=None):
    """The rule that finds most in these cases, over both topics, with needless questions inside the mark in all of them."""
    best = (0, PLAN)
    for form, bar, slope in [(None, 0, 0)] if nears is None else itertools.product(
            nears[0], np.arange(0, 4.5, 0.5), (0.1, 0.2, 0.3, 0.4, 0.6, 0.8, 1)):
        points = [(case, case.points(Rule(0, form, bar, slope), topic, near))
                  for case, near in zip(cases, nears or [None] * len(cases)) for topic in (0, 1)]
        for limit in np.arange(1.4, 2.9, 0.1).round(1):
            all_rates = [case.rates(p, limit) for case, p in points]
            if max(needless for _, needless in all_rates) <= NEEDLESS:
                best = max(best, (sum(found for found, _ in all_rates), Rule(float(limit), form, float(bar), slope)), key=lambda b: b[0])
    return best[1]


def weigh(cases, nears):
    """How much meaning counts in a list without a limit: the weight that lists most right ones first in these cases."""
    def listed(weight):
        rule = Rule(0, "stands out", 0, weight)
        return sum(case.nearest(case.points(rule, topic, near), most).mean()
                   for case, near in zip(cases, nears) for topic in (0, 1) for most in LISTED)
    return Rule(0, "stands out", 0, max((0.05, 0.1, 0.15, 0.2, 0.3, 0.4, 0.6, 0.8, 1, 1.5), key=listed))


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--models", type=Path)
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    cases = {"pairs.txt, set on these": Case(*first_set()), "pairs.txt, 2,000 more in the store, set on these": Case(*first_set(2000)),
             "pairs-new.txt": Case(*new_set()), "pairs-new.txt, 2,000 more in the store": Case(*new_set(2000))}
    first = list(cases.values())[:2]
    ways, lists = [("words, limit of the plan", None, PLAN), ("words, limit set again", None, settle(first))], [("words", None, PLAN)]
    for name in MODELS if args.models else ():
        model = Model(name, args.models / name)
        plain = [case.nearness(model) for case in cases.values()]
        near = [forms(n, np.nanmean(plain[0]), np.nanstd(plain[0])) for n in plain]
        ways.append((f"words and {name}", near, settle(first, near[:2])))
        lists += [(f"{name} alone", [np.nan_to_num(n, nan=-1) for n in plain], None), (f"words and {name}", near, weigh(first, near[:2]))]

    result = {"no limit": [], "limit": []}
    print("Without a limit: the memory that the new one contradicts is among the best\n")
    print("| Pairs | Score | Topic | 1 | 3 | 5 | " + " | ".join(f"3, {k}" for k in CLASH) + " |\n|" + " --- |" * (6 + len(CLASH)))
    for n, (label, case) in enumerate(cases.items()):
        kinds = case.kinds[np.isin(case.kinds, CLASH)]
        for way, near, rule in lists:
            for topic in (0, 1) if rule else (None,):
                points = case.points(rule, topic, near and near[n]) if rule else near[n]
                hits = {most: case.nearest(points, most) for most in LISTED}
                counts = {k: [int(hits[ASKED][kinds == k].sum()), int((kinds == k).sum())] for k in CLASH}
                result["no limit"].append({"pairs": label, "score": way, "weight": rule and rule.slope, "same_topic": topic and bool(topic),
                                           **{f"best {most}": float(h.mean()) for most, h in hits.items()}, "counts": counts})
                print(f"| {label} | {way} | {('another', 'the same')[topic] if rule else '–'} | " + " | ".join(f"{h.mean():.0%}" for h in hits.values())
                      + " | " + " | ".join("{}/{}".format(*c) for c in counts.values()) + " |")
    print("\n" + "\n".join(f"{way}: each standard deviation of nearness adds {rule.slope}" for way, _, rule in lists[1:] if rule))

    print("\nWith a limit\n")
    kinds = [*CLASH, *QUIET, "parallel notes"]
    print("| Pairs | Score | Limit | Topic | Found | Needless | Found, with the best limit for this set | " + " | ".join(kinds) + " |\n|" + " --- |" * (7 + len(kinds)))
    for n, (label, case) in enumerate(cases.items()):
        for way, near, rule in ways:
            for topic in (0, 1):
                points = case.points(rule, topic, near and near[n])
                (found, needless), counts, best = case.rates(points, rule.limit), case.counts(points, rule.limit), case.at_mark(points)
                result["limit"].append({"pairs": label, "score": way, "rule": rule._asdict(), "same_topic": bool(topic), "found": float(found),
                                        "needless": float(needless), "found_with_the_best_limit": float(best), "counts": counts,
                                        "passed": bool(found >= FOUND and needless <= NEEDLESS)})
                print(f"| {label} | {way} | {rule.limit} | {'the same' if topic else 'another'} | {found:.0%} | {needless:.0%} | {best:.0%} | "
                      + " | ".join("{}/{}".format(*counts[k]) if k in counts else "–" for k in kinds) + " |")
    print()
    for way, _, rule in ways[2:]:
        print(f"{way}: meaning adds {rule.slope} for each standard deviation over {rule.bar}, read as “{rule.form}”")
    if args.out:
        args.out.write_text(json.dumps(result, indent=1) + "\n")


if __name__ == "__main__":
    main()
