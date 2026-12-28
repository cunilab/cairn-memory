# Code names in explicit search

The [fixture](fixtures/code-names.json) has 43 invented memories and 43 queries. The Store test calls the same explicit search and relevance gate as the server, with embeddings off. The timing run starts from 10,044 memories, including 10,000 padding memories, of which 6,667 have both a symbol and a path. It times 516 searches per version after one warm-up pass on local PostgreSQL 17 in Docker.

| Measure | Before | After |
| --- | ---: | ---: |
| Expected memories in the first five | 19/31 | 31/31 |
| Expected memories in first place | 19/31 | 27/31 |
| Expected misses that stay empty | 12/12 | 12/12 |
| Wrong cards in the first five | 3 | 3 |
| Median search time | 17.59 ms | 17.69 ms |
| 95th-percentile search time | 24.23 ms | 21.89 ms |

The automatic prompt for `snapshot writer` stayed empty in both runs. The direct search recovers the memory that names the file. Other acceptable returned cards are listed in the fixture.

| Query | Expected memory | Before | After | Wrong before | Wrong after |
| --- | --- | ---: | ---: | --- | --- |
| `quartz claim` | `quartz-claim` | Miss | 3 | `claim-job` | `claim-job` |
| `quartz_queue` | `quartz-path` | Miss | 2 | — | — |
| `quartz_queue.rs` | `exact-filename` | 1 | 1 | — | — |
| `src/jobs/quartz_queue.rs` | `quartz-path` | 1 | 1 | — | — |
| `claimJob` | `claim-job` | Miss | 1 | — | — |
| `user_id` | `user-id` | 1 | 1 | `user-prose` | `user-prose` |
| `HTTPServer` | `http-symbol` | 1 | 1 | — | — |
| `http server` | `http-prose` | 1 | 1 | — | — |
| `retrieve` | `retrieval` | 1 | 1 | — | — |
| `retry budget` | `retry` | Miss | 2 | `budget-prose` | `budget-prose` |
| `cache writer` | `cache` | Miss | 1 | — | — |
| `snapshot writer` | `cache-path` | Miss | 1 | — | — |
| `readShard` | `shard` | Miss | 1 | — | — |
| `tls config` | `tls` | Miss | 1 | — | — |
| `csv header` | `csv` | Miss | 1 | — | — |
| `json frame` | `json` | 1 | 1 | — | — |
| `socket_pool.py` | `socket` | Miss | 1 | — | — |
| `cargo test --workspace` | `build` | 1 | 1 | — | — |
| `npm ci` | `install` | 1 | 1 | — | — |
| `migrateSchema` | `schema` | Miss | 1 | — | — |
| `4.7.2` | `version` | 1 | 1 | — | — |
| `error: unable to hydrate quartzClaim` | `failure` | 1 | 1 | — | — |
| `notification setting` | `english` | 1 | 1 | — | — |
| `pengaturan notifikasi` | `indonesian` | 1 | 1 | — | — |
| `"local artifact"` | `phrase` | 1 | 1 | — | — |
| `mirror -artifact` | — | Empty | Empty | — | — |
| `alphaToken` | `alpha` | 1 | 1 | — | — |
| `usage report` | `report` | 1 | 1 | — | — |
| `garden handbook` | `manual` | 1 | 1 | — | — |
| `retr` | — | Empty | Empty | — | — |
| `nebulisticRenderer` | — | Empty | Empty | — | — |
| `zircon oscillator` | — | Empty | Empty | — | — |
| `absentPath.rs` | — | Empty | Empty | — | — |
| `nonexistent_pool` | — | Empty | Empty | — | — |
| `"quartz claim"` | — | Empty | Empty | — | — |
| `-retrieve foxtrot` | — | Empty | Empty | — | — |
| `9.9.9` | — | Empty | Empty | — | — |
| `gryphon` | — | Empty | Empty | — | — |
| `warna pelangi` | — | Empty | Empty | — | — |
| `quasar telescope` | — | Empty | Empty | — | — |
| `claim_job` | `member-call` | Miss | 2 | — | — |
| `retry_count` | `member-field` | 1 | 1 | — | — |
| `max connections` | `member-setting` | 1 | 1 | — | — |

Point `CAIRN_TEST_DATABASE_URL` at a disposable PostgreSQL 17 database with pgvector, then run the search test. Set `CAIRN_CODE_NAMES_BENCH` to a JSON output path to time the larger corpus and record every result.

`cargo test --locked -p cairn-store --test code_names -- --nocapture`

## Timing under load

One run of each version per load. No other Cargo or Rust compiler process was running. A search used one database connection at a time before this change. It can use two while its independent lexical and code name lookups overlap. Four searches also completed through a pool with one connection.

| Searches at once | Median before | Median after | P95 before | P95 after |
| ---: | ---: | ---: | ---: | ---: |
| 1 | 17.59 ms | 17.69 ms | 24.23 ms | 21.89 ms |
| 8 | 20.45 ms | 25.45 ms | 30.13 ms | 38.87 ms |

Set CAIRN_CODE_NAMES_CONCURRENCY=8 to run eight searches at once.

## Common words in long memories

10,000 memories with 2 to 4 KB of detail, in which code names made of 16 common words occur in every fourth sentence. Main and this change ran twice each, in turns, on the same rows. Each value is the mean of the two medians.

| Search | Before | After |
| --- | ---: | ---: |
| `node buffer` | 1188 ms | 1205 ms |
| `server` | 1173 ms | 1171 ms |
| `config` | 1200 ms | 1164 ms |
| `server config loader` | 802 ms | 802 ms |
| `node_buffer` | 2645 ms | 2591 ms |
| `serverConfig` | 938 ms | 945 ms |
| Console Related `server config` | 5630 ms, 9855 found | 5518 ms, 9871 found |
| Console Related `node_buffer` | 3606 ms, none found | 7204 ms, 9888 found |

Migration 0048 took 6.7 seconds on these rows, saves waited up to 6.5 seconds, and the index is 2.2 MB.
