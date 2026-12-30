# Cairn benchmarks

`scripts/bench.py` drives the real server and measures retrieval, weak-query results, latency and agent-context size. Fixtures are under `bench/fixtures/`. The script reads the sample aliases in `bench/aliases-0.1.9.md`; keep the markers and file in place. `scripts/bench_write.py` exercises capture, handoffs, digests and the save ask. It checks the exact observed file list and preserves the shell-only deletion as command evidence.

The tests on data for 0.2.0 are in [`v0.2.0/`](v0.2.0/README.md), with their own workflow.

Both benches keep Git discovery inside their temporary fixtures, so `TMPDIR` can point inside a checkout.

CI runs v2 with 2,000 distractors, a hit@5 floor of 0.65 and no weak-query hits. It also runs v1 with a hit@5 floor of 0.88. Coding suite floors, set over all cases: explicit MRR@5 0.83, recall-all@5 0.83, weak-empty 0.7778; hook MRR@5 0.70, recall-all@5 0.67, weak-empty 0.7778; unauthorized_shown 0. The nine `real_use` cases changed the denominators, so the floors were reset on purpose and rose with the 0.1.20 fixes. The 0.1.19 cases are also gated on their own at their 0.1.19 values: explicit MRR@5 0.79 and recall-all@5 0.79, hook MRR@5 0.60 and recall-all@5 0.56, weak-empty 0.6667 for both. These are fixture measurements, not a guarantee of performance on other data.

## Model and gate

The server uses local all-MiniLM-L6-v2 embeddings when configured. Comparisons with larger models did not show a reliable end-to-end gain at the same weak-query constraint. The relevance gate accepts an entity hit, sufficient lexical coverage or cosine of at least 0.43. Lowering the cosine gate recovered some paraphrases but admitted off-topic results because their scores overlap. The 0.65 floor leaves a small margin below the measured v2 result; a small fixture makes individual questions consequential.

## Aliases and reranking

Aliases are stored and embedded, but alias vector search is disabled: enabling it increased weak-query hits in the benchmark. A local cross-encoder trial increased v2 hit@5 from 0.6744 to 0.7442 but only 6 of 14 weak queries stayed empty, and local p95 latency rose substantially. It is not shipped. These measurements were made on a small test set and local hardware; they do not establish production latency.


## Automatic recall latency

Run the latency gate locally with Docker, the pinned MiniLM model and a quiet development machine.

```sh
python3 scripts/bench.py --questions questions-v2.json --distractors 2000 \
  --check-recall-latency --out /tmp/cairn-recall-latency.json
```

The check seeds a disposable PostgreSQL database, waits for embedding and linking, and runs the brief, file topic, command warning, failed-command and prompt paths through loopback HTTP and the real hook binary. Each path has three warm-up requests and 20 measured requests in distinct sessions. The JSON includes p50, p95 and maximum latency. The command fails if a path misses recall, if any HTTP p95 reaches 100 ms, or if any hook p95 reaches 500 ms. The gate is opt-in because process scheduling, Docker and embedding performance vary across CI runners.

A local ARM64 macOS run with MiniLM and 2,072 memories measured HTTP p95 at 12.1–63.9 ms and hook p95 at 128.0–462.2 ms. Prompt recall measured 54.3 ms over HTTP and 442.8 ms end to end. Every sample met its budget in this run.

## Coding-memory suite

`questions.json` and `questions-v2.json` stay the frozen recall sets. The coding suite is a separate small gold set of memories: exact file, symbol and error text, a paraphrase, sibling branches, a superseded decision, an unauthorized memory, a second project, a recorded date, a version string, a symbol competing with a folder note, the same relative path in another project, a file read after three sibling reads, and weak queries. It does not index documents or code outlines. Each hook question starts from an empty push ledger. A question is left out of the eligible hook score when its gold needs a search selector the hook does not send (`recorded_from`, `recorded_to`, `version` or `projects`). A checkout branch does not do that. PreToolUse is not scored yet.

Nine `real_use` cases in the same fixture match how people and agents really write. Each states, in the fixture, the hook result expected at baseline and after its 0.1.20 step. The result lists every case and whether its baseline expectation held.

| Case | What it checks | Hook at 0.1.19 | Target |
| --- | --- | --- | --- |
| `ro1` | a short question recalls a seeded procedure | hit | stays a hit |
| `ro2` | the same question, then a question mark, then `Answer in one short sentence and do not use any tools.` | miss: the added sentence lowers word coverage | hit after step 3 (measured: hit) |
| `rp1` | about 90 words of unrelated paste, then the question | miss: coverage is measured over the whole prompt | hit after step 3 (measured: hit) |
| `rb1` | a gotcha saved without symptom, cause or fix, then its file is read | miss: the save hint makes it a candidate, and a candidate is never pushed | hit after step 2 (measured: hit) |
| `rr1` | a rule saved with a reason under 20 characters, scored on the session brief | miss: it is a candidate, so the brief leaves it out | hit after step 2 (measured: hit) |
| `ra1` | a note whose `applies_when` command matches none of its entities, then that command fails | nothing pushed | nothing pushed; step 2 adds a save-reply line only |
| `lw1` to `lw3` | long off-topic prompts of 64, 85 and 99 words; the last uses job and queue words about a print shop | nothing pushed | nothing pushed |

The notes behind these cases are saved through `/remember`, the route agents use, so the save hints apply. The result records each save reply and each note's rank. A fixture note that names a path that does not exist turns stale and is never pushed, so the load fails when any coding note is stale. `c14` reads three unrelated files first: unused cards must not hide the note on the opened file. The coding fixture prompts fit within the hook’s 1,024-byte request. These cases isolate recall quality from request clipping.

```sh
python3 scripts/bench.py --coding --label before-0.1.12 \
  --out bench/fixtures/before-0.1.12-search.json
```

The run uses a disposable database and the same server binary as the other benches. It reports hit@5, MRR@5, strict recall-all@5, weak-query empty rate, bytes delivered and p95 separately for explicit `memory_search` and for `cairn hook`. A neutral first prompt takes the session brief, and the hook score is only the next event. Postgres full text and an in-process grep score the same explicit queries on the memories the caller can see in the current project. A `forbid_win` id above the gold memory scores 0. A `never` id in the delivered list scores 0 and increments `unauthorized_shown`. FTS p95 includes `docker exec psql` and is not a server latency.

The result lists the totals, then `groups.legacy` (the 0.1.19 cases) and `groups.real_use`, so old and new numbers stay comparable. Measured on revision `cdff2ec` (the 0.1.19 code, no product change), MiniLM, semantic search on: the `legacy` group matches the 0.1.19 notes. Explicit search hit@5 0.8462, MRR@5 0.8462, recall-all@5 0.8462, weak-empty 4/6; hook recall hit@5 0.6923, MRR@5 0.6538, recall-all@5 0.6154, weak-empty 4/6; unauthorized_shown 0. Over all cases: explicit hit@5 0.8889, MRR@5 0.8444, recall-all@5 0.8889, weak-empty 7/9; hook hit@5 0.5556, MRR@5 0.5278, recall-all@5 0.5, weak-empty 7/9. The `real_use` group alone: explicit hit@5 1.0; hook hit@5 0.2 (one of five), weak-empty 3/3, so no false push on the long off-topic prompts. After step 2 (the card-visible gate), same bench: the `legacy` group is unchanged. Over all cases: explicit hit@5 0.8889, MRR@5 0.8889, recall-all@5 0.8889, weak-empty 7/9; hook hit@5 0.6667, MRR@5 0.6389, recall-all@5 0.6111, weak-empty 7/9. The `real_use` group: explicit hit@5 1.0, MRR@5 1.0; hook hit@5 0.6 (three of five): `rb1` and `rr1` are now hits, `ra1` stays empty and its save reply carries the `Not shown automatically` line. After step 3 (prompt recall scores each sentence), same bench: the `legacy` group is unchanged. Over all cases: explicit hit@5 0.8889, MRR@5 0.8889, recall-all@5 0.8889, weak-empty 7/9; hook hit@5 0.7778, MRR@5 0.75, recall-all@5 0.7222, weak-empty 7/9; unauthorized_shown 0. The `real_use` group: hook hit@5 1.0 (five of five): `ro2` and `rp1` are now hits, `ro1`, `rb1` and `rr1` stay hits, and `lw1` to `lw3` and every weak query stay empty. The hook p95 over all cases is 272 ms, and the slowest prompt took 316 ms. The all-case floors above are that measurement minus 0.05, rounded down. After step 4 (every pushed note shows its memory id, and the `(why: …)` label is no longer shown), same bench: retrieval is unchanged and no card loses a note. The hook `bytes_delivered` goes from 3979 to 4131. The fixture gives the two `rr1` brief rules distinct update times, with the expected match most recent. Hook MRR@5 is 0.75. The grep control orders equal scores by fixture key.

CI floors are set over all cases: explicit MRR@5 0.83, recall-all@5 0.83, weak-empty 0.7778, and hook MRR@5 0.70, recall-all@5 0.67, weak-empty 0.7778. unauthorized_shown must be 0. Weak-empty stays at the measured rate. Each other floor is the measured rate minus 0.05, rounded down to two decimals. The new cases changed the denominators, so the hook floors and the explicit recall-all floor were reset on purpose, not lowered for the old cases. They rose with the 0.1.20 fixes. The 0.1.19 cases are also gated on their own at their 0.1.19 values: explicit MRR@5 0.79 and recall-all@5 0.79, hook MRR@5 0.60 and recall-all@5 0.56, weak-empty 0.6667 for both. This suite gates CI.

The coding gate checks `c04`, `sp1`, and `sp2` for paraphrase recall and `sw1`–`sw5` for empty results on both search and the hook. The added semantic cases have their own `groups.semantic` results and count in the totals. The older floor denominators in `groups.legacy` stay fixed. In `c10`, the Read hook must return both the file and symbol notes when the request names only the path.

## Session brief rule delivery

```sh
python3 scripts/bench.py --lexical-only --rule-delivery --min-planted-rules 6 --min-overflow-rules 1 \
  --out /tmp/bench-rules.json
```

The check uses a fresh database and measures 10 and 40 eligible rules, each with and without a long handoff. Six older personal and project rules are planted in each case. The hook must show their titles on the first prompt and after compaction in the same session. MCP must show their IDs and titles. The check compares the opening briefs with `session_shown` and records the planted count, total delivered, overflow and brief bytes for each case. CI requires all six planted rules in all three briefs. A separate case uses 80 rules, two pins and a long handoff. CI requires the matching overflow rule once through prompt recall and once through file recall in separate sessions. The case also checks unrelated triggers, repeat triggers and a matching rule already in the brief.
