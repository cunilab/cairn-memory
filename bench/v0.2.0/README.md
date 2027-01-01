# Tests on data for 0.2.0

Rows 1 to 4 of the build plan (`apps/docs/content/v0.2.0/`) checked the riskiest ideas before anything was built, without product code. [Part 5](#5-the-built-020) scores the built programs (row 13). No agent, no AI key. The workflow "Data tests 0.2.0" runs them when a file here changes.

| Row | Script | Question | Mark | Result, December 30, 2026 |
| --- | --- | --- | --- | --- |
| 1 | `tasks.py` | Which facts reach an agent by themselves? | The numbers of #64 come out again | **Reached** |
| 2 | `rules.py` | Do all rules fit at the start of a session? | 50 rules of 160 characters, whole | **Reached** |
| 3 | `clashes.py` | Does Cairn bring up the older memory that a new one contradicts? | 90 of 100, and at most 15 of 100 needless questions | **Missed** |
| 4 | `search.py` | Do search words work without a model? Is another model better than today's? | 15 of 22 facts, then 40 of 50 questions | Search words **reached**, models **missed** |
| 13 | `tasks.py --v2`, `messages.py` | The same as row 1, with the built 0.2.0 | 22 of 22 in a small project. 18, 15 and 15 among 500 other memories | **Reached**, January 1, 2027 |

A missed mark doesn't turn the check red. Only `rules.py` fails when its mark is missed.

## Run them

```sh
export CAIRN_TEST_DATABASE_URL=postgres://…          # a PostgreSQL that may be used. tasks.py needs pgvector
pip install -r bench/v0.2.0/requirements.txt         # for clashes.py and search.py
python3 bench/v0.2.0/rules.py
python3 bench/v0.2.0/tasks.py --bin DIR              # DIR holds cairn and cairn-server. --model-dir DIR adds the search model
python3 bench/v0.2.0/tasks.py --bin DIR --v2 rules --others 500    # 0.2.0: about 4 minutes on 4 cores
python3 bench/v0.2.0/messages.py --bin DIR --others 500            # 0.2.0: messages with and without a right memory
python3 bench/v0.2.0/model.py all MODELS             # today's model and the two candidates, 0.9 GB
python3 bench/v0.2.0/clashes.py --models MODELS
python3 bench/v0.2.0/search.py --models MODELS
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
- The 8-bit files of both candidates move by about 1 of 100 from one GitHub computer to the next, see 4.
- What is missed are clashes told in other words: 14 of 30 are listed by words alone, 17 to 19 with a model. In the same words it is 30 of 30.
- A list has no needless questions, but it costs its tokens at every save. Whether an agent acts on it isn't measured.

## 4. Search words and search models

A copy of the plan's search rules, with 2,070 memories. Each memory has three search words from its agent, one of them in Indonesian. 50 questions in Indonesian and 50 in other English words. The mark is 40 of 50 with the right memory in the first 5. Numbers are from `amd64`.

| | Indonesian | Other English words | bench v1, of 25 | bench v2, of 43 | Another first result on arm64, of 197 |
| --- | --- | --- | --- | --- | --- |
| Words | 20 | 3 | 20 | 26 | 0 |
| Words and search words | 33 | 11 | 21 | 26 | 0 |
| Words and all-MiniLM-L6-v2, as today | 19 | 15 | 24 | 31 | 0 |
| Words, search words and all-MiniLM-L6-v2 | 29 | 21 | 24 | 31 | 0 |
| The same with multilingual-e5-small, 8-bit | **41** | 16 | 22 | 28 | **29** |
| The same with multilingual-e5-small, full | **42** | 17 | 23 | 30 | 0 |
| The same with paraphrase-multilingual-MiniLM-L12-v2, 8-bit | 37 | 17 | 24 | 32 | 7 |

Without a model, search words bring 15 of 22 facts in every wording, among 500 other memories. Without them it is 15, 10 and 10. **That mark is reached,** exactly.

`multilingual-e5-small`, 8-bit, against the marks of the plan:

| Mark | Result |
| --- | --- |
| Indonesian, 40 of 50 | Reached, 40 or 41 depending on the computer |
| Other English words, 40 of 50 | **Missed,** 16 |
| `bench` v1 and v2 don't go down | **Missed,** 22 and 28 against 24 and 31 today |
| Silent as often as today where nothing fits | Reached, it speaks 3 of 25 times, as today |
| Slowest 5 of 100 hook recalls under 500 ms | Only the model was timed: 7 to 9 ms for a question |
| The same first result on `amd64` and `arm64` | **Missed,** 29 of 197 differ. The full file has no difference |

**No way reaches 40 in other English words,** so by the rule of the plan today's model stays.

- **Search words do more for Indonesian than today's model:** 33 against 19.
- **Joining costs hits.** Alone, with a vector for each search word, all-MiniLM-L6-v2 finds 31 in other English words. Joined by rank with names and words it falls to 22: a word that matches by chance counts as much as a near meaning.
- **The 8-bit file of e5 reads differently on other processors.** The one tested is made for AVX-512 VNNI, which is probably why. `paraphrase-multilingual-MiniLM-L12-v2` differs less.

**A better way to join:** each search word gets its own vector, and meaning counts more than words. How much more was chosen on bench v1 and v2, so those two columns are not a fair test. The idea came after the first look at the 100 questions.

| | Indonesian | Other English words | bench v1 | bench v2 |
| --- | --- | --- | --- | --- |
| all-MiniLM-L6-v2, meaning counts twice | 32 | 25 | 24 | 31 |
| multilingual-e5-small, 8-bit, 5 times | 40 | 22 | 24 | 32 |
| multilingual-e5-small, full, 5 times | 38 | 24 | 24 | 34 |
| paraphrase-multilingual-MiniLM-L12-v2, 8-bit, 5 times | **41** | 23 | 24 | 34 |

With this, both 8-bit multilingual models reach the Indonesian mark and lose nothing in bench v1 and v2. The other English words still miss. It costs four vectors for a memory where there is one now.

Not run: the coding suite and whole hook recalls with a new model. Both need server code.

## What these numbers can't show

Claude wrote the tasks, the saves, the pairs, the labels, the Indonesian search words and 71 of the 100 questions, so real memories may be harder. The filler notes come from templates. Nothing here says that an agent solves more.

## 5. The built 0.2.0

`tasks.py --v2` saves, asks and searches through the real `cairn` and `cairn-server`, as an agent's hooks and tools do. What a person made a rule is saved as one (`--v2 rules`). With `--v2 lessons` everything is a lesson. Nothing but the words decides: no search model.

Facts that arrive without a search, of 22, in the same words, in other words and in Indonesian:

| | By themselves | After two searches | Wrong ones shown, of 4 | Shown to a task that needs none, of 6 | Bytes for a task |
| --- | --- | --- | --- | --- | --- |
| 0.2.0, small project | 22, 22, 22 | 22, 22, 22 | 4, 4, 4 | 6 | 546 |
| **0.2.0, 500 others** | **18, 15, 17** | 22, 21, 22 | 3, 3, 2 | 4 | 600 |
| 0.2.0 with the search model, 500 others | 19, 16, 17 | 22, 20, 22 | 3, 4, 2 | 4 | 620 |
| 0.1.24, 156 others for each person | 15, 9, 10 | | 3, –, – | | |
| A plain notes file with 156 other notes | 22, 22, 22 | | 4, 4, 4 | 6 | 7,965 |

- The topic rule (“a rare topic is enough” in the docs) came in because the first run among 500 others gave 15, 15 and 15. It was chosen on the messages below with 3, 5 and 8 memories for a topic, and then run on the 34 tasks once. So 18 is a little kind.
- The topics and search words of the 34 tasks (`topics-tasks.json`) and of the 70 memories (`topics.txt`) were written from the memory alone. An agent may pick worse ones.
- A wrong memory still comes in 3 of 4 tasks that hold one. Nothing in the message says that it is wrong.
- Not proven: that an agent solves more tasks with it.

`messages.py` asks for 117 messages with a right memory and 65 without, among 70 memories and 500 others:

| | Right one | Wrong one | Nothing |
| --- | --- | --- | --- |
| Messages as people write them, 46 | 31 | 6 | 9 |
| Questions in Indonesian, 50 | 11 | 4 | 35 |
| Questions in other English words, 21 | 1 | 5 | 15 |
| Nothing fits, 65 | – | 4 | 61 |
