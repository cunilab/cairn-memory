# Prompt recall limits in 0.1.25

A message now brings at most one memory, and only one that fits very well. Up to 0.1.24 it brought up to two, and a skill hint on top.

`fixtures/prompt-recall-dev.json` has 24 task prompts and 26 off-topic ones; with the 33 weak queries of the older fixtures that makes 59 off-topic prompts. The limit was chosen on these. `fixtures/prompt-recall-holdout.json` has 22 task prompts and 20 off-topic ones, written before the limit was chosen and run once after it. All are invented, over the 70 memories of `corpus.json` (226 with invented distractors).

## Chosen rule

The one card is a memory that shares at least 2 words carrying 0.35 of the prompt's weight, or has a score of words and meaning of at least 0.70, or is named, or is a confirmed paraphrase. A shared file, folder or name alone does not count. Only memories that fit this well are ranked, and of those only the ones the session may still get. Scores within 0.95 of the best are equal, and the one used more wins.

## Dev set, with the model

"Wrong" is a task prompt that got a card it should not have.

| Rule, 70 notes | Right, of 24 | Wrong, of 24 | Silent, of 24 | Spoke on 59 off-topic | Wrong cards | Cards | Bytes per prompt |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 0.1.24: two cards | 15 | 2 | 8 | 3 | 7 | 25 | 72 |
| one card, same limits | 15 | 1 | 8 | 3 | 4 | 19 | 60 |
| bar 0.70, shared folder counts | 15 | 1 | 8 | 3 | 4 | 19 | 60 |
| bar 0.60 to 0.80, or no score path | 15 | 1 | 8 | 1 | 2 | 17 | 54 |
| **chosen (bar 0.70)** | **15** | **1** | **8** | **1** | **2** | **17** | **54** |
| words 0.40 | 15 | 1 | 8 | 1 | 2 | 17 | 54 |
| words 0.50 | 14 | 2 | 8 | 1 | 3 | 17 | 51 |
| paraphrase at 0.45 | 13 | 0 | 11 | 1 | 1 | 14 | 45 |
| 0.1.24, 226 notes | 15 | 3 | 7 | 3 | 8 | 26 | 74 |
| **chosen, 226 notes** | **15** | **2** | **7** | **1** | **3** | **18** | **55** |

Bytes are averaged over all 83 prompts, silent ones included. A prompt that got a card paid about 255 bytes, and at most 349 (501 before).

Paraphrase at 0.45 was not taken: it loses 2 right memories to remove 1 wrong card.

## Dev set, without the model

| Rule, 70 notes | Right | Wrong | Silent | Off-topic | Wrong cards | Cards |
| --- | --- | --- | --- | --- | --- | --- |
| 0.1.24: two cards | 17 | 6 | 6 | 4 | 14 | 36 |
| **chosen** | **14** | **4** | **6** | **2** | **6** | **20** |
| no score path | 14 | 2 | 8 | 2 | 4 | 18 |

## Held-back set

Run once after the limits were chosen, and once more on the final build, which ranks only fitting memories (the review fixes). Both runs gave the rows below. The dev and off-topic sets were also run again on the final build, with and without the model: the same rows as above.

| Rule | Right, of 22 | Wrong, of 22 | Silent, of 22 | Spoke on 20 off-topic | Wrong cards | Cards | Bytes per prompt |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 0.1.24 | 17 | 1 | 4 | 1 | 3 | 21 | 119 |
| **chosen** | **17** | **1** | **4** | **0** | **1** | **18** | **105** |

The same with 70 and 226 notes.

## What is lost

- A second memory, even when it was also right.
- Without the model, 3 of 24 right memories that only came as the second card.
- A memory that only shares a folder, file or name with the message. Opening the file still brings its file card.

## What this does not show

- The number 0.70 is not measured: 0.60, 0.80 and no score path at all give the same rows with the model. It is kept on the side of silence.
- Without the model, dropping the score path would remove 2 more wrong cards. This was seen before the held-back run and left as it is, so that set measures the shipped rule.
- One person wrote the prompts and chose the limits. The sets are small: one prompt is 4 to 5 percent.
- Which of two equal memories wins is tested in code, not measured here: a fresh bench has no use counts.

## Whole sessions

What a session got by itself, 0.1.24 against this change. 24 invented sessions per data set: a start, then 9 to 31 messages, file reads and edits, commands and errors, with one compaction. Small has few memories and one re-learned note, typical more and 6, large 150 extra and 14. Both builds got the same captures. Bytes, with tokens in brackets as bytes divided by 4 (Cairn's own estimate). "Median" counts the moments that got text. Replayed again on the final build after the review fixes: the tables came out the same.

**Small**

| Moment | With text, before → after | Median | Maximum | Moments that got more (most) |
| --- | --- | --- | --- | --- |
| Session start (24) | 24 → 24 | 844 (211) → 808 (202) | 844 (211) → 808 (202) | 0 |
| After compaction (24) | 24 → 24 | 1078 (270) → 1042 (261) | 1157 (290) → 1121 (281) | 0 |
| Message (183) | 11 → 9 | 314 (79) → 314 (79) | 314 (79) → 314 (79) | 0 |
| File (148) | 6 → 10 | 270 (68) → 270 (68) | 270 (68) → 272 (68) | 4 (+272) |
| Command (112) | 0 → 17 | 0 → 261 (66) | 0 → 261 (66) | 17 (+261) |
| Error (65) | 0 → 0 | 0 → 0 | 0 → 0 | 0 |
| **Whole session (24)** | 16 grew (most +461) | 2015 (504) → 2171 (543) | 2306 (577) → 2745 (687) | |

**Typical**

| Moment | With text, before → after | Median | Maximum | Moments that got more (most) |
| --- | --- | --- | --- | --- |
| Session start (24) | 24 → 24 | 2246 (562) → 1756 (439) | 2246 (562) → 1756 (439) | 0 |
| After compaction (24) | 24 → 24 | 2480 (620) → 1990 (498) | 2559 (640) → 2069 (518) | 0 |
| Message (183) | 86 → 83 | 250 (63) → 250 (63) | 501 (126) → 349 (88) | 1 (+257) |
| File (148) | 118 → 119 | 269 (68) → 269 (68) | 299 (75) → 299 (75) | 6 (+281) |
| Command (112) | 33 → 45 | 261 (66) → 261 (66) | 261 (66) → 264 (66) | 12 (+264) |
| Error (65) | 0 → 0 | 0 → 0 | 0 → 0 | 0 |
| **Whole session (24)** | 0 grew (most +0) | 7300 (1825) → 6324 (1581) | 8154 (2039) → 7244 (1811) | |

**Large**

| Moment | With text, before → after | Median | Maximum | Moments that got more (most) |
| --- | --- | --- | --- | --- |
| Session start (24) | 24 → 24 | 3647 (912) → 3212 (803) | 3647 (912) → 3212 (803) | 0 |
| After compaction (24) | 24 → 24 | 3881 (971) → 3446 (862) | 3960 (990) → 3525 (882) | 0 |
| Message (183) | 92 → 83 | 255 (64) → 256 (64) | 501 (126) → 349 (88) | 0 |
| File (148) | 120 → 118 | 269 (68) → 267 (67) | 299 (75) → 299 (75) | 6 (+195) |
| Command (112) | 0 → 44 | 0 → 261 (66) | 0 → 264 (66) | 44 (+264) |
| Error (65) | 0 → 0 | 0 → 0 | 0 → 0 | 0 |
| **Whole session (24)** | 0 grew (most +0) | 9884 (2471) → 9315 (2329) | 10621 (2656) → 9927 (2482) | |

MCP `initialize` instructions, small / typical / large: 1045 (262) → 959 (240), 3244 (811) → 2657 (665), 5645 (1412) → 5010 (1253).
All 72 sessions together: median 7300 (1825) → 6324 (1581), maximum 10621 (2656) → 9927 (2482).

**Small stores got more text, not less.** 0.1.24 listed a re-learned gotcha or decision by title at the start, which counted as shown, so its file or command card was held back. It is no longer listed, so the card appears when that file is opened or that command runs. One session: start 844 → 808, a file card 0 → 272, after compaction 1142 → 1106, a command card 0 → 261.

What is proven by test, not only measured: given the same pins and memories, the brief formatter never gives a longer text than the frozen 0.1.24 one (6000 generated cases). That test does not cover which memories the database selects, the delivery ledger, the MCP framing, the title the hook extracts or the compaction wrapper; the replay above measured those on invented sessions. The caps per card and the 8 card slots are unchanged. Some single moments give more than before: file and command moments on all three data sets, and one message moment on Typical, none on Small or Large.
