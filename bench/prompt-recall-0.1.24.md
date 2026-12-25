# Prompt recall limits in 0.1.24

Prompt recall decides from the prompt alone whether a note speaks up. Up to 0.1.23 a note needed 60 percent of the prompt's words, or enough meaning to make up for them. A person who asks for work writes 10 to 30 words, and the right note has 3 or 4 of them.

`fixtures/prompt-recall-dev.json` has 24 task prompts and 26 off-topic ones, written for this over the 70 memories of `corpus.json`. The other 33 off-topic queries are the weak ones of `questions.json`, `questions-v2.json` and `coding-memory.json`.

Each word weighs `ln(1 + notes / notes with the word)`. A note passes with at least `n` shared words that carry at least `w` of the prompt's weight. A second card needs 0.7 of the first one's score. No embedding model was used.

| Rule | Right note, 24 task prompts | Other cards on them | Spoke on 59 off-topic prompts |
| --- | --- | --- | --- |
| 0.1.23, 70 notes | 7 | 7 | 1 |
| n 2, w 0.25 | 18 | 12 | 6 |
| n 2, w 0.30 | 18 | 12 | 3 |
| **n 2, w 0.35** | **17** | **7** | **3** |
| n 2, w 0.40 | 15 | 7 | 2 |
| n 3, w 0.35 | 14 | 8 | 3 |
| 0.1.23, 226 notes | 6 | 8 | 1 |
| **n 2, w 0.35, 226 notes** | **16** | **10** | **3** |

The 32 direct questions of v1 and v2 stay at 32 with every rule.

On the coding suite, word search only, hook recall went from 0.70 to 0.75 and weak-empty stayed at 0.8571.

## What this does not show

- With the embedding model, the same words also need a cosine of at least 0.35, the bound that search already uses. That should make recall quieter. It was not measured.
- One person wrote the prompts and chose the limits. They are small sets.
