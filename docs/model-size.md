# Model memory: the word-embedding table as f16

December 2026. The aim was to make the service fit small Home Assistant machines (HA Green and Yellow, boxes with
about 1 GB). This report covers where the memory goes, what was changed, how it was checked to give the same
answers, and an int8 variant that was tried and not adopted.

## Result

| | 0.3.1 | f16 word embeddings |
|---|---|---|
| Memory after start (RssAnon), example catalog | 776 MiB | **582 MiB** |
| Memory after start (RssAnon), household catalog | 783 MiB | **603 MiB** |
| Peak while loading (VmHWM) | 1 200 MiB | **1 016 MiB** |
| One question, median (p90) | 14.9 ms (16.5) | 14.7 ms (16.6) |
| Answers | | **identical**: the embeddings are bit for bit the same |

multilingual-e5-small has 118 M weights (450 MiB as f32). The word-embedding table, 250 002 tokens × 384, is 96 M of
them (366 MiB, 82 %), and it is only ever looked up: a question uses a dozen of its rows. It is now stored as f16
(183 MiB) and the looked-up rows are converted to f32, so everything after the lookup computes in f32 as before.

It turned out that every weight of multilingual-e5-small is exactly representable in f16 (it is evidently an f16
model published as f32). So storing the table as f16 loses nothing, and the embeddings, scores and decisions
are exactly the same as before. The table is stored as f16 only when that is lossless; a model with true f32
values, such as KB-SBERT (0.01 % of its weights fit f16 exactly), keeps an f32 table and behaves as before.

Measured with Docker Desktop on WSL2, `--cpus 2`, `--threads 2`, on a 12-thread x86-64 machine, both binaries
release builds from the same toolchain, run side by side in one container.

## What was changed

candle's `BertModel` (candle-transformers 0.11) keeps its layers private, so the table cannot be replaced from
outside. `src/bert.rs` is a copy of candle's BERT encoder (Apache-2.0, see `licenses/`) with the masked-LM head,
tracing and dropout left out, and two changes:

* **The word-embedding table** is read as f16 if every value fits; a lookup selects the f16 rows and converts them
  to f32.
* **Loading** converts the table straight from the memory-mapped file. candle's own loader first copies the whole
  table as f32 and then converts it, which raised the loading peak from 1 200 to 1 330 MiB in a first attempt; it
  also left the freed f32 copy in the allocator after a warm start (RssAnon 877 MiB until the first questions
  were asked). Reading the file directly avoids both.

candle-transformers is no longer a dependency.

## How it was checked

As for the [Rust port](rust-port.md): 0.3.1 (`95f13f4`) and the new build side by side, with the same sentence files
and model, each with its own embedding cache.

1. **Embeddings.** The catalog embeddings written to the cache were compared directly: **bit-identical** for all
   1 193 sentences of the example catalog and all 2 245 of the household catalog.
2. **The running services** (`tools/parity/compare.py service`): the test questions, 300 catalog sentences with
   speech-to-text-like damage, and a few nonsense questions.

   | Catalog | HTTP | Wyoming | Largest score/margin difference |
   |---|---|---|---|
   | Example (`examples/sentences/sv`, 11 intents, 1 193 sentences, 31 test questions) | 333 of 333 same | 334 of 334 same | 0 |
   | A real household catalog (16 intents, 2 245 sentences, 95 test questions) | 397 of 397 same | 398 of 398 same | 0 |

3. **`tools/eval.py`** gave the same outcome table for both versions:

   | Catalog | sure right | sure wrong | guess right | guess wrong | ask again |
   |---|---|---|---|---|---|
   | Example | 23 | 0 | 3 | 2 | 3 |
   | Household | 72 | 0 | 9 | 5 | 9 |

4. **Upgrade.** The new build started on the old build's embedding cache (as after an upgrade, when the catalog
   has not changed) gave the same answers to all questions as the old build.
5. **Unit test.** `bert::tests::f16_only_when_lossless`: a tensor whose values fit f16 is returned as f16, one
   that does not is returned unchanged as f32.

## Memory in detail

RssAnon from `/proc/<pid>/status` (anonymous memory, which is what counts on a machine without swap; the
memory-mapped model file is released after loading). "Cold" is the first start, which embeds the catalog; "warm"
starts from the cache.

| | Example 0.3.1 | Example f16 | Household 0.3.1 | Household f16 |
|---|---|---|---|---|
| Cold start, after start | 776 MiB | 582 MiB | 783 MiB | 603 MiB |
| Cold start, after 60 s idle | 776 MiB | 582 MiB | 783 MiB | 603 MiB |
| Cold start, after the test runs | 769 MiB | 578 MiB | 774 MiB | 582 MiB |
| Warm start, after start | 753 MiB | 569 MiB | 759 MiB | 575 MiB |
| Peak while loading (VmHWM) | 1 200 MiB | 1 016 MiB | 1 200 MiB | 1 014 MiB |

The peak includes the memory-mapped model file (450 MiB, file-backed and reclaimable under memory pressure).

Where the remaining ~580 MiB goes:

| | |
|---|---|
| Word-embedding table (f16) | 183 MiB |
| The other weights (f32, 22 M) | 83 MiB |
| Tokenizer | **about 265 MiB** |
| Catalog embeddings, runtime, allocator | the rest (40–70 MiB) |

The tokenizer was measured alone: loading the model's `tokenizer.json` (17 MB, a 250 002-piece unigram vocabulary)
with Hugging Face's `tokenizers` crate takes 273 MiB, and dropping it returns all but 9 MiB. It is now as large
as the whole model and is the next thing to look at.

Time per question did not change (the `ms` field of 155 or 475 questions per run, medians within 0.2 ms of each
other in both directions across runs).

| Catalog | 0.3.1 median (p90) | f16 median (p90) |
|---|---|---|
| Example, cold start | 14.9 ms (16.5) | 14.7 ms (16.6) |
| Example, warm start | 15.0 ms (16.5) | 15.0 ms (16.8) |
| Household, cold start | 13.6 ms (15.3) | 13.6 ms (15.2) |
| Household, warm start | 14.0 ms (15.7) | 14.2 ms (15.9) |

## int8 (tried, not adopted)

The same table as int8 with one f32 scale per row (scale = largest absolute value / 127), measured the same way
with an experimental build:

| | f16 | int8 |
|---|---|---|
| Table | 183 MiB | 92 MiB |
| RssAnon after start (example / household) | 582 / 603 MiB | 503 / 515 MiB |
| Same result over HTTP, example | 333 of 333 | 333 of 333 |
| Same result over HTTP, household | 397 of 397 | **392 of 397** |
| Same events over Wyoming | all | all |
| `eval.py` outcome tables | same | same |
| Largest score/margin difference | 0 | 0.001 |
| Median time per question | unchanged | unchanged |

int8 changed no intent, slot value or decision, but in 5 of 397 household questions it changed the canonical
sentence (another catalog sentence with the same intent and slots: a near-tie resolved the other way). The scores in the
API have three decimals, so 0.001 is one rounding step. int8 would save another 90 MiB, but it is lossy where f16
is exact, it would need its own loader to keep the loading peak down (the experimental build peaked at 1.4 GiB),
and the tokenizer is now a larger target. Whole-model quantisation was out of scope.

## Reproducing

```sh
# both builds, side by side, each with its own --cache-dir (the model directory can be shared)
old --sentences S --cache-dir /tmp/c-old --port 8091 --wyoming tcp://127.0.0.1:10501 --threads 2 &
new --sentences S --cache-dir /tmp/c-new --port 8092 --wyoming tcp://127.0.0.1:10502 --threads 2 &
python tools/parity/compare.py service --old http://127.0.0.1:8091 --new http://127.0.0.1:8092 \
    --wyoming-old tcp://127.0.0.1:10501 --wyoming-new tcp://127.0.0.1:10502 --sentences S --testset T
old --sentences S --cache-dir /tmp/c-old --eval T   # and new (tools/eval.py when this was measured)
grep -E 'RssAnon|VmHWM' /proc/<pid>/status
```
