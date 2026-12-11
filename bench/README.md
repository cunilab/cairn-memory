# Cairn benchmarks

`scripts/bench.py` drives the real server and measures retrieval, weak-query results, latency and agent-context size. Fixtures are under `bench/fixtures/`. The script reads the sample aliases in `bench/aliases-0.1.9.md`; keep the markers and file in place. `scripts/bench_write.py` exercises capture, handoffs, digests and the save ask.

CI runs v2 with 2,000 distractors, a hit@5 floor of 0.65 and no weak-query hits. It also runs v1 with a hit@5 floor of 0.88. Coding suite floors: explicit MRR@5 0.79, recall-all@5 0.79, weak-empty 0.6667; hook MRR@5 0.60, recall-all@5 0.56, weak-empty 0.6667; unauthorized_shown 0. These are fixture measurements, not a guarantee of performance on other data.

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

```sh
python3 scripts/bench.py --coding --label before-0.1.12 \
  --out bench/fixtures/before-0.1.12-search.json
```

The run uses a disposable database and the same server binary as the other benches. It reports hit@5, MRR@5, strict recall-all@5, weak-query empty rate, bytes delivered and p95 separately for explicit `memory_search` and for `cairn hook`. A neutral first prompt takes the session brief, and the hook score is only the next event. Postgres full text and an in-process grep score the same explicit queries on the memories the caller can see in the current project. A `forbid_win` id above the gold memory scores 0. A `never` id in the delivered list scores 0 and increments `unauthorized_shown`. FTS p95 includes `docker exec psql` and is not a server latency. The 0.1.19 measurement was explicit search MRR@5 0.8462, recall-all@5 0.8462, weak-empty rate 0.6667; hook recall MRR@5 0.6538, recall-all@5 0.6154, weak-empty rate 0.6667; unauthorized_shown 0. CI floors are explicit MRR@5 0.79, recall-all@5 0.79, weak-empty 0.6667, and hook MRR@5 0.60, recall-all@5 0.56, weak-empty 0.6667. unauthorized_shown must be 0. Weak-empty stays at the measured rate. Each other floor is the measured rate minus 0.05, rounded down to two decimals. This suite gates CI.
