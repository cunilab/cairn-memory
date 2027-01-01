#!/usr/bin/env python3
"""Row 13 of the 0.2.0 plan: how often does a message bring the right memory, a wrong one, or one where nothing fits?

    python3 bench/v0.2.0/messages.py --bin DIR [--others N]

The 70 memories of bench/fixtures with their topics and search words, among N others, in the real server of 0.2.0.
118 messages with a right memory: 46 written as people write to an agent, and the 24 and 48 paraphrases of questions.txt.
151 without one. No agent runs.
"""
import argparse
import collections
import json
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from tasks import Cairn                            # first, because it finds scripts/
import bench_distractors
from bench import derived_aliases, sample_aliases
from search import TWINS, fixture, rows


def memories(more):
    """-> [(key, what is saved)]"""
    indonesian, topics = dict(rows("asks.txt")), dict(rows("topics.txt"))
    out = [(n, {"answer": f"{m['title']}. {m['summary']}", "topic": topics[str(n)], "asks": [*m["aliases"][:2], indonesian[str(n)]]})
           for n, m in enumerate(fixture("corpus.json")["memories"])]
    sample = sample_aliases()
    for n, m in enumerate(bench_distractors.make(more)):
        part = next((c for c in bench_distractors.COMPONENTS if c in m["title"].lower()), m["title"].split(":")[0])
        asks = sample[n][:2] if n < len(sample) else derived_aliases(m)[:2]
        out.append((f"other {n}", {"answer": f"{m['title']}. {m['summary']}", "topic": part[:40].capitalize(), "asks": [*asks, f"soal {m['title']}"]}))
    return [(key, {**save, "answer": save["answer"][:240], "asks": [ask[:120] for ask in save["asks"]]}) for key, save in out]


def messages():
    """-> {set: [(message, [the right ones])]}. Nothing is right for an empty list"""
    number = {m["key"]: n for n, m in enumerate(fixture("corpus.json")["memories"])}
    twin = lambda n: {n, *(t for t, first in TWINS.items() if first == n), *([TWINS[n]] if n in TWINS else [])}
    sets = collections.OrderedDict()
    for part in ("dev", "holdout"):
        told = fixture(f"prompt-recall-{part}.json")
        sets[f"messages, {part}"] = [(m["prompt"], {number[k] for k in m["gold"]}) for m in told["task"]]
        sets[f"nothing fits, {part}"] = [(m if isinstance(m, str) else m["prompt"], set()) for m in told["quiet"]]
    weak = [q["query"] for f in ("questions-v2.json", "questions-holdout.json") for q in fixture(f)["weak_queries"]]
    sets["nothing fits, questions"] = [(q, set()) for q in weak]
    asked = rows("questions.txt")
    sets["questions in Indonesian"] = [(indonesian, twin(int(n))) for n, _, indonesian in asked]
    sets["questions in other words"] = [(english, twin(int(n))) for n, english, _ in asked if english != "-"]
    return sets


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--bin", type=Path, required=True)
    parser.add_argument("--others", type=int, default=500)
    parser.add_argument("--model-dir", help="the search model. Without it only words count")
    parser.add_argument("--show", action="store_true", help="print each message that went wrong")
    args = parser.parse_args()
    args.bin, args.v2 = args.bin.resolve(), "lessons"
    with tempfile.TemporaryDirectory(prefix="cairn-messages.") as folder:
        cairn = Cairn(args, Path(folder))
        cairn.accounts()
        cairn.seat("here", "harbor", "laptop")
        project = json.loads(cairn.project)["project_id"]
        token = cairn.tokens["laptop"]

        def call(path, body, session):
            at = {"project": project, "agent": "claude", "session": session}
            return cairn.http.call(f"/v2/{path}", body, token, headers={"cairn-at": json.dumps(at)})

        names, texts = {}, {}
        for key, save in memories(args.others):
            code = call("memories", save, "saves")["code"]
            names[code], texts[code] = key, save["answer"]
        cairn.settle()
        print(f"| {args.others} other memories, {'with' if args.model_dir else 'without'} a model | Right one | Wrong one | Nothing |\n| --- | --- | --- | --- |")
        for label, asked in messages().items():
            found = collections.Counter()
            with ThreadPoolExecutor(6) as pool:
                told = list(pool.map(lambda x: call("recall", {"moment": "message", "text": x[1][0]}, f"{label} {x[0]}".replace(" ", "-").replace(",", "")), enumerate(asked)))
            for (message, right), reply in zip(asked, told):
                first = next((i["code"] for i in reply.get("items", [])), None)
                how = "nothing" if first is None else "right" if names[first] in right else "wrong"
                found[how] += 1
                if args.show and how == "wrong":
                    print(f"    {message[:110]}\n        {texts[first][:110]}")
            print(f"| {label}, {len(asked)} | {found['right'] if any(r for _, r in asked) else '–'} | {found['wrong']} | {found['nothing']} |")
        cairn.stop(drop=True)


if __name__ == "__main__":
    main()
