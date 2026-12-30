#!/usr/bin/env python3
"""Row 4 of the 0.2.0 plan: search words of the agent without a search model, then each model on top of them.

    python3 bench/v0.2.0/search.py [--models DIR] [--out FILE]
    python3 bench/v0.2.0/search.py --compare FILE FILE

Nothing of 0.2.0 is built, so this is a copy of the plan's rules (chapter 8), not Cairn's code: names, words with
`asks`, and nearness in meaning, joined by rank. DIR holds a folder for each model, made by model.py.
"""
import argparse
import collections
import json
import re
import sys
import time
from pathlib import Path

import numpy as np

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parents[1] / "scripts")]

import bench_distractors
from background import personal_notes, project_notes
from bench import derived_aliases, sample_aliases
from clashes import TWINS, names
from model import MODELS, TODAY, Model
from rules import opening
from words import ROOT, Store, once, word_forms

FIXTURES = ROOT / "bench/fixtures"
SHARE = 0.40             # a message needs 2 shared words with this share of the weight
RRF_K, NEAREST = 60, 20  # ranks are joined as in crates/core/src/retrieve/hybrid.rs. Meaning adds the 20 nearest


def fixture(name):
    return json.loads((FIXTURES / name).read_text())


def rows(name):
    return [line.rstrip("\n").split("|") for line in open(HERE / name) if not line.startswith("#")]


class Memories:
    """A store with and without the search words of its agent."""

    def __init__(self, items):
        """items: (id, text, [search words])"""
        self.ids, self.texts, self.asks = zip(*items)
        plain = word_forms(self.texts)
        more = word_forms([" . ".join(a) for a in self.asks])
        self.names = [names(t) for t in self.texts]
        self.words = {}
        for key, forms in (("without", plain), ("with", [a + b for a, b in zip(plain, more)])):
            store = Store(list(zip(self.ids, self.texts)), forms)
            store.length = np.array([len(once(f)) for f in forms])
            self.words[key] = store

    def by_words(self, query, asks):
        """BM25 over distinct words: [score of each memory]"""
        store = self.words[asks]
        norm = 2.2 / (1 + 1.2 * (0.25 + 0.75 * store.length / store.length.mean()))
        score = np.zeros(store.size)
        for word in once(query["forms"]):
            for n in store.having(word):
                score[n] += store.weight(word)
        return score * norm

    def search(self, query, asks, near=None, times=1):
        """The five best: each way ranks its own finds, and the ranks are added. Meaning counts `times`."""
        by_name = np.array([len(query["names"] & n) for n in self.names], float)
        lists = [(ranked(by_name), 1), (ranked(self.by_words(query, asks)), 1)] + ([(ranked(near, NEAREST), times)] if near is not None else [])
        total = collections.Counter()
        for found, counts in lists:
            for rank, n in enumerate(found):
                total[n] += counts / (RRF_K + rank + 1)
        return [self.ids[n] for n, _ in total.most_common(5)]

    def answer(self, query, asks, near=None, limit=None):
        """What a message brings by itself: the one memory that fits best, or nothing."""
        store, best = self.words[asks], collections.Counter()
        for forms in [query["forms"], *query["sentences"]]:
            words = once(forms)
            weight = {w: store.weight(w) for w in words}
            shared = collections.defaultdict(list)
            for word in words:
                for n in store.having(word):
                    shared[n].append(weight[word])
            for n, found in shared.items():
                if len(found) >= 2:
                    best[n] = max(best[n], sum(found) / sum(weight.values()))
        fits = {n: share for n, share in best.items() if share >= SHARE}
        if near is not None:
            for n in np.flatnonzero(near >= limit):
                fits[n] = fits.get(n, 0) + near[n]
        return self.ids[max(fits, key=fits.get)] if fits else None


def ranked(score, most=None):
    order = np.argsort(-score, kind="stable")[:most]
    return order if most else order[score[order] > 0]


def queries(texts):
    """Each text once, with its word forms and names, for the whole and for each sentence."""
    texts = list(dict.fromkeys(texts))
    parts = [[s for s in re.split(r"(?<=[.!?:])\s+|\n+", t) if s.strip()] for t in texts]
    forms = iter(word_forms([*texts, *(s for p in parts for s in p)]))
    out = {t: {"forms": next(forms), "names": names(t)} for t in texts}
    for t, p in zip(texts, parts):
        out[t]["sentences"] = [next(forms) for _ in p]
    return out


def corpus(more):
    """The 70 memories with their search words, among `more` others that have some too."""
    indonesian = {int(n): ask for n, ask in rows("asks.txt")}
    memories = fixture("corpus.json")["memories"]
    items = [(n, f"{m['title']}. {m['summary']}", [*m["aliases"][:2], indonesian[n]]) for n, m in enumerate(memories)]
    sample = sample_aliases()
    for n, m in enumerate(bench_distractors.make(more)):
        english = sample[n][:2] if n < len(sample) else derived_aliases(m)[:2]
        items.append((f"other {n}", f"{m['title']}. {m['summary']}", [*english, f"soal {m['title']}"]))
    return Memories(items), {m["key"]: n for n, m in enumerate(memories)}


def tasks_among(others):
    """For each project the notes of one person and `others` more, then what each task's sessions saved."""
    tasks = json.loads((HERE / "tasks.json").read_text())["tasks"]
    asks = json.loads((HERE / "asks-tasks.json").read_text())
    stores = {}
    for project in ("harbor", "atlas", "desk"):
        notes = project_notes(project) + personal_notes(project)
        rest = bench_distractors.make(others - len(notes))
        items = [(f"note {n}", x["text"], [f"question about {x['title']}", f"tanya soal {x['title']}"], x["kind"]) for n, x in enumerate(notes)]
        items += [(f"other {n}", f"{x['title']}. {x['summary']}", [f"question about {x['title']}", f"tanya soal {x['title']}"], x["kind"]) for n, x in enumerate(rest)]
        stores[project] = items
    out = {}
    for task in tasks:
        if "needs" not in task:
            continue
        saves = [s for s in task["saves"] if "scope" not in s or s["person"] == task["person"]]
        # The save of a changed fact replaces the old one. C6 adds an exception and H1 a second person, so both stay.
        saves = saves if task["id"] in ("C6", "H1") else saves[-1:]
        mine = [(f"{task['id']} {n}", s["text"], asks[s["title"]], s["kind"]) for n, s in enumerate(saves)]
        out[task["id"]] = task, [*mine, *stores[task["project"]]]
    return out


def compare(one, other):
    print("| | Questions with another first result |\n| --- | --- |")
    for a, b in zip(one, other):
        first = [[r for found in x["first results"].values() for r in found] for x in (a, b)]
        print(f"| {a['way']} | {sum(x != y for x, y in zip(*first))} of {len(first[0])} |")


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--models", type=Path)
    parser.add_argument("--out", type=Path)
    parser.add_argument("--compare", type=Path, nargs=2, metavar="FILE", help="two results of this script, from two computers")
    args = parser.parse_args()
    if args.compare:
        return compare(*(json.loads(path.read_text()) for path in args.compare))

    store, number = corpus(2000)
    right = {n: {n, *(t for t, first in TWINS.items() if first == n), *([TWINS[n]] if n in TWINS else [])} for n in range(70)}
    older = [q for f in ("questions-v2.json", "questions-holdout.json") for q in fixture(f)["questions"]]
    paraphrase = {number[q["gold"][0]]: q["query"] for q in older if q["kind"].startswith("paraphrase")}
    asked = [(int(n), paraphrase[int(n)] if english == "-" else english, indonesian) for n, english, indonesian in rows("questions.txt")]
    sets = {"Indonesian": [(indonesian, right[n]) for n, _, indonesian in asked], "other English words": [(english, right[n]) for n, english, _ in asked]}
    sets["of these, the older questions"] = [(paraphrase[int(n)], right[int(n)]) for n, english, _ in rows("questions.txt") if english == "-"]
    for label, name in (("bench v1", "questions.json"), ("bench v2", "questions-v2.json")):
        sets[label] = [(q["query"], {number[k] for k in q["gold"]}) for q in fixture(name)["questions"]]
    weak = [q["query"] for f in ("questions-v2.json", "questions-holdout.json") for q in fixture(f)["weak_queries"]]
    messages = {s: fixture(f"prompt-recall-{s}.json") for s in ("dev", "holdout")}
    quiet = {s: [m if isinstance(m, str) else m["prompt"] for m in messages[s]["quiet"]] for s in messages}
    quiet["dev"] += weak[:14]           # the limit of a model is set on `dev`, and read on `holdout`
    quiet["holdout"] += weak[14:]
    told = {s: [(m["prompt"], {number[k] for k in m["gold"]}) for m in messages[s]["task"]] for s in messages}

    small = {key: (task, Memories([i[:3] for i in items]), items) for key, (task, items) in tasks_among(500).items()}
    texts = [q for s in (*sets.values(), *told.values()) for q, _ in s] + [q for s in quiet.values() for q in s]
    texts += [message for task, _, _ in small.values() for message, _ in task["ask"].values()]
    known = queries(texts)

    ways = [("no search words, no model", "without", None), ("search words, no model", "with", None)]
    for name in MODELS if args.models else ():
        ways += [(f"no search words, {name}", "without", name), (f"search words, {name}", "with", name)]
    second = []       # what a model finds alone, and when each search word has a vector of its own
    first_five = lambda find: [sum(bool(gold & set(find(q))) for q, gold in questions) for questions in sets.values()]
    near, limit, speed, cache = {None: lambda memories, q: None}, {None: None}, {}, {}
    for name in dict.fromkeys(name for _, _, name in ways if name):
        model = Model(name, args.models / name)
        asking = dict(zip(known, model(list(known), "question")))
        every = list(dict.fromkeys([*store.texts, *(t for _, m, _ in small.values() for t in m.texts)]))
        kept = dict(zip(every, model(every, "memory")))
        cache[name] = {id(m): np.array([kept[t] for t in m.texts]) for m in (store, *(m for _, m, _ in small.values()))}
        near[name] = lambda memories, q, name=name, asking=asking: cache[name][id(memories)] @ asking[q]
        words = list(dict.fromkeys(a for asks in store.asks for a in asks))
        kept = dict(zip(words, model(words, "memory")))
        beside = np.array([[kept[a] for a in asks] + [np.zeros(384)] * (3 - len(asks)) for asks in store.asks])
        plain = {q: near[name](store, q) for questions in sets.values() for q, _ in questions}
        each = {q: np.maximum(n, (beside @ asking[q]).max(1)) for q, n in plain.items()}
        found = lambda times: first_five(lambda q: store.search(known[q], "with", each[q], times))
        # How much meaning counts is chosen on the older questions of bench v1 and v2.
        times = max((1, 2, 3, 5), key=lambda t: (sum(found(t)[-2:]), -t))
        second += [(f"{name} alone", first_five(lambda q: [store.ids[n] for n in ranked(plain[q], 5)])),
                   (f"{name} alone, a vector for each search word", first_five(lambda q: [store.ids[n] for n in ranked(each[q], 5)])),
                   ("the same, joined with names and words", found(1)),
                   (f"the same, meaning counts {times} times", found(times))]
        # Nothing that stays silent without the model may speak because of it.
        silent = [q for q in quiet["dev"] if store.answer(known[q], "with") is None]
        limit[name] = float(max(near[name](store, q).max() for q in silent)) + 1e-4
        took = []
        for q in list(known)[:100]:
            start = time.perf_counter()
            model([q], "question")
            took.append((time.perf_counter() - start) * 1000)
        speed[name] = sorted(took)[94]

    result = []
    for way, asks, name in ways:
        row = {"way": way}
        firsts = {}
        for label, questions in sets.items():
            found = [store.search(known[q], asks, near[name](store, q)) for q, _ in questions]
            row[f"{label}, first 5 of {len(questions)}"] = sum(bool(gold & set(f)) for f, (_, gold) in zip(found, questions))
            firsts[label] = [str(f[0]) if f else None for f in found]
        for part in ("dev", "holdout"):
            brought = [store.answer(known[q], asks, near[name](store, q), limit[name]) for q, _ in told[part]]
            row[f"message brings the right one, {part}, of {len(brought)}"] = sum(b in gold for b, (_, gold) in zip(brought, told[part]))
            row[f"a wrong one, {part}"] = sum(b is not None and b not in gold for b, (_, gold) in zip(brought, told[part]))
            row[f"speaks where nothing fits, {part}, of {len(quiet[part])}"] = sum(
                store.answer(known[q], asks, near[name](store, q), limit[name]) is not None for q in quiet[part])
        for wording in ("same words", "other words", "Indonesian"):
            count = 0
            for task, memories, items in small.values():
                rules = [(i[0], i[1]) for i in items if i[3] == "rule"]
                parts, _ = opening([("code", text) for _, text in rules])
                text = "\n".join(parts)
                q = task["ask"][wording][0]
                hit = memories.answer(known[q], asks, near[name](memories, q), limit[name])
                text += "\n" + (memories.texts[memories.ids.index(hit)] if hit else "")
                for path in task.get("opens", ()):
                    text += "\n" + next((t for t in memories.texts if path in t), "")
                count += all(need in text for need in task["needs"])
            row[f"facts that arrive among 500, {wording}, of 22"] = count
        result.append({**row, "first results": firsts})

    heads = [k for k in result[0] if k not in ("way", "first results")]
    print("| | " + " | ".join(r["way"] for r in result) + " |\n|" + " --- |" * (len(result) + 1))
    for head in heads:
        print(f"| {head} | " + " | ".join(str(r[head]) for r in result) + " |")
    print("\n| First 5 | " + " | ".join(sets) + " |\n|" + " --- |" * (len(sets) + 1))
    for way, counts in second:
        print(f"| {way} | " + " | ".join(map(str, counts)) + " |")
    for name in speed:
        print(f"\n{name}: 95 of 100 questions in at most {speed[name]:.1f} ms, limit for meaning {limit[name]:.3f}", end="")
    print()
    if args.out:
        args.out.write_text(json.dumps(result, indent=1) + "\n")


if __name__ == "__main__":
    main()
