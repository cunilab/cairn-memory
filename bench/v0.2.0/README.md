# Tests on data for 0.2.0

Rows 1 to 3 of the build plan (`apps/docs/content/v0.2.0/`). They check the riskiest ideas before anything is built. No product code, no agent, no AI key. The workflow "Data tests 0.2.0" runs them when a file here changes.

| Row | Script | Question | Mark | Result, December 30, 2026 |
| --- | --- | --- | --- | --- |
| 1 | `tasks.py` | Which facts reach an agent by themselves? | The numbers of #64 come out again | **Reached** |
| 2 | `rules.py` | Do all rules fit at the start of a session? | 50 rules of 160 characters, whole | **Reached** |
| 3 | `clashes.py` | Does Cairn bring up the older memory that a new one contradicts? | 90 of 100, and at most 15 of 100 needless questions | **Missed** |

A missed mark doesn't turn the check red. Only `rules.py` fails when its mark is missed.

## Run them

```sh
export CAIRN_TEST_DATABASE_URL=postgres://…          # a PostgreSQL that may be used. tasks.py needs pgvector
pip install -r bench/v0.2.0/requirements.txt         # for clashes.py
python3 bench/v0.2.0/rules.py
python3 bench/v0.2.0/tasks.py --bin DIR              # DIR holds cairn and cairn-server. --model-dir DIR adds the search model
python3 bench/v0.2.0/model.py all MODELS             # today's model and the two candidates, 0.9 GB
python3 bench/v0.2.0/clashes.py --models MODELS
```

## 1. The 34 tasks

Facts that arrive without a search, of the 22 tasks that need one. The store holds 156 other notes for each person.

| | Same words | Other English words | Indonesian |
| --- | --- | --- | --- |
| 0.1.24, no model | 15 | 9 | 10 |
| 0.1.24, today's model | 19 | 13 | 12 |
| 0.1.25, no model | 15 | 9 | 8 |
| 0.1.25, today's model | 19 | 13 | 10 |
| A plain notes file | 22 | 22 | 22 |

- 0.1.24 without a model gives 15, 9 and 10, as in #64.
- 0.1.25 shows at most one memory for a message and 0.1.24 up to two. That probably costs the two Indonesian ones.
- Four tasks hold a wrong memory. In the same words, 3 of 4 come by themselves without the model and all 4 with it, in both versions.
- Not done: 10 tasks reworded by people.

## 2. The rules

50 rules are whole with 100, 160 and 240 characters, in English and Indonesian, inside the limits of Claude Code and Codex. 83 rules fit with 160 characters. With 240, 62 of them fit and 21 are counted.

## 3. Clashes

The word score was chosen on `pairs.txt`, so its 60 and 87 of 100 were too kind. `pairs-new.txt` has 90 clashes with 30 other memories, in a store of 246. Nothing was set on them: the limit and the weight of each model come from `pairs.txt`.

**As planned: Cairn asks when the score reaches a limit.** Found, and asked without need:

| | The agent picks another topic | The same topic |
| --- | --- | --- |
| Words, limit 1.6 | 48%, 7% | 61%, 20% |
| Words and all-MiniLM-L6-v2 (today) | 50%, 8% | 61%, 17% |
| Words and multilingual-e5-small | 49%, 4% | 62%, 18% |
| Words and paraphrase-multilingual-MiniLM-L12-v2 | 52%, 8% | 68%, 17% |

**Without a limit: the reply to a save lists the 3 nearest memories.** Is the older one among them?

| | Another topic | The same topic | Another topic, 2,000 more memories | The same topic, 2,000 more |
| --- | --- | --- | --- | --- |
| Words | 76% | 88% | 69% | 83% |
| Words and all-MiniLM-L6-v2 (today) | 82% | **91%** | 74% | **90%** |
| Words and multilingual-e5-small | 84% | **91%** | 79% | **92%** |
| Words and paraphrase-multilingual-MiniLM-L12-v2 | 86% | **92%** | 79% | **90%** |

- **The limit loses the clashes, not the search.** A clash and a harmless note about the same subject get nearly the same score.
- A list reaches 90 only with a search model **and** the same topic. No model does it with another topic.
- The three models are about equal here. With 90 clashes, 91% can be anything from 83 to 95%.
- What is missed are clashes told in other words: 14 of 30 are listed by words alone, 17 to 19 with a model. In the same words it is 30 of 30.
- A list has no needless questions, but it costs its tokens at every save. Whether an agent acts on it isn't measured.

## What these numbers can't show

Claude wrote the tasks, the saves, the pairs and the labels, so real memories may be harder. The filler notes come from templates. Nothing here says that an agent solves more.
