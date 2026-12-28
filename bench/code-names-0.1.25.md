# Code names in explicit search

The [fixture](fixtures/code-names.json) has 40 invented memories and 40 queries. The Store test calls the same explicit search and relevance gate as the server, with embeddings off. The timing run starts from 10,041 memories, including 6,667 padding memories with both a symbol and a path. It times 480 searches per version after one warm-up pass on local PostgreSQL 17.12.

| Measure | Before | After |
| --- | ---: | ---: |
| Expected memories in the first five | 17/28 | 28/28 |
| Expected memories in first place | 17/28 | 26/28 |
| Expected misses that stay empty | 12/12 | 12/12 |
| Wrong cards in the first five | 3 | 3 |
| Median search time | 15.90 ms | 16.69 ms |
| 95th-percentile search time | 24.74 ms | 21.92 ms |

The automatic prompt for `snapshot writer` stayed empty in both runs. The direct search recovers the memory that names the file. Other acceptable returned cards are listed in the fixture.

| Query | Expected memory | Before | After | Wrong before | Wrong after |
| --- | --- | ---: | ---: | --- | --- |
| `quartz claim` | `quartz-claim` | Miss | 2 | `claim-job` | `claim-job` |
| `quartz_queue` | `quartz-path` | Miss | 2 | — | — |
| `quartz_queue.rs` | `exact-filename` | 1 | 1 | — | — |
| `src/jobs/quartz_queue.rs` | `quartz-path` | 1 | 1 | — | — |
| `claimJob` | `claim-job` | Miss | 1 | — | — |
| `user_id` | `user-id` | 1 | 1 | `user-prose` | `user-prose` |
| `HTTPServer` | `http-symbol` | 1 | 1 | — | — |
| `http server` | `http-prose` | 1 | 1 | — | — |
| `retrieve` | `retrieval` | 1 | 1 | — | — |
| `retry budget` | `retry` | Miss | 1 | `budget-prose` | `budget-prose` |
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

Point `CAIRN_TEST_DATABASE_URL` at a disposable PostgreSQL 17 database with pgvector, then run the search test. Set `CAIRN_CODE_NAMES_BENCH` to a JSON output path to time the larger corpus and record every result.

`cargo test --locked -p cairn-store --test code_names -- --nocapture`

## Timing under load

The two versions ran in alternating order on the same machine for each load. No Cargo or Rust compiler process was observed. A search uses one database connection at a time before this change. It can use two while its independent lexical and code name lookups overlap. Four searches also completed through a pool with one connection.

| Searches at once | Pair | Median before | Median after | P95 before | P95 after |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 1 | 15.96 ms | 17.14 ms | 22.99 ms | 24.69 ms |
| 1 | 2 | 15.90 ms | 16.69 ms | 24.74 ms | 21.92 ms |
| 8 | 1 | 20.57 ms | 25.96 ms | 31.87 ms | 37.97 ms |
| 8 | 2 | 20.62 ms | 25.05 ms | 35.68 ms | 36.01 ms |

Set CAIRN_CODE_NAMES_CONCURRENCY=8 to run eight searches at once.
