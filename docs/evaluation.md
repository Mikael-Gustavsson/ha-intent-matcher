# Evaluation

These are measurements from one Swedish household during development, in December 2026. They show what to expect,
but they are not a benchmark. Run `--eval` on your own catalog and test set before trusting
the thresholds.

**Hardware:** Intel N305 mini PC (8 efficiency cores, no GPU). Everything ran in one Proxmox LXC limited to 6 cores,
together with two Whisper servers and Piper.

## Test sets

| Set | Cases | Content |
|---|---|---|
| `examples/testset.yaml` | 31 (27 in catalog, 4 out) | synthetic, for `examples/sentences/sv` |
| `examples/testset.en.yaml` | 31 (27 in catalog, 4 out) | synthetic, for `examples/sentences/en` |
| household (private) | 82 (72 in catalog, 10 out) | real transcripts from KB-Whisper on a phone, plus rephrasings; 15 intents, about 2 000 catalog sentences |

The household set is not published because it contains names and real speech. Its results are reported as
aggregates only.

The outcomes follow the client policy in [architecture](architecture.md#client-policy):

| Outcome | Meaning |
|---|---|
| sure right | `sure` and correct intent and slots; the answer is given directly |
| sure wrong | `sure` but wrong; **the error that must be avoided** |
| guess right | `unsure`; the labelled guess ("I understood that as …") is correct |
| guess wrong | `unsure`; the labelled guess is wrong (the label lets the listener notice) |
| ask again | `none`, or `unsure` with a guessed required slot |

For out-of-catalog cases, "ask again" and an `unsure` answer that Home Assistant handles with its built-in
sentences are both acceptable.

## Results with multilingual-e5-small

Thresholds: sure 0.91, margin 0, unsure 0.86.

| Set | Top-1 intent (in catalog) | Sure right | Sure wrong | Guess right | Guess wrong | Ask again |
|---|---|---|---|---|---|---|
| example | 26 / 27 | 23 | 0 | 3 | 2 | 3 |
| example, English | 26 / 27 | 25 | 0 | 1 | 2 | 3 |
| household | 69 / 72 | 58 | 0 | 9 | 6 | 9 |

**Baseline.** Sending the same 72 in-catalog household transcripts straight to Home Assistant's
`/api/conversation/process` (exact hassil matching, same custom sentences) gave 11 answers. One of the 10
out-of-catalog cases was answered by a built-in intent.

What the errors look like:

* Misheard names cannot be recovered from spelling ("turnas" for a name ending in -vas). The slot check flags them
  as guessed, so they are asked again instead of answered with the wrong name.
* Questions outside the catalog that share words with it ("what does electricity cost tomorrow", when only
  "today" exists) become a labelled guess about the nearest question.
* In the English example, "what's the weather tomorrow" scores 0.92 against "when is electricity cheapest
  tomorrow", above the `sure` threshold. It is asked again only because the price slot is guessed. In Home
  Assistant the built-in weather sentences take that question first.

## Model comparison

Both models were run on an earlier version of the household set (61 in-catalog cases, before slot handling was
added), with thresholds chosen by the grid search in the evaluation tool.

| Model | Parameters | Top-1 (in catalog) | Sure right | Sure wrong | Median per question |
|---|---|---|---|---|---|
| `intfloat/multilingual-e5-small` (prefix `query: `) | 118 M | 59 / 61 | 52 | 3 | 36 ms |
| `KBLab/sentence-bert-swedish-cased` | 125 M | 54 / 61 | 40 | 1 | 77 ms |

After that run, the slot check described in [architecture](architecture.md#slot-values) was added and the
thresholds were recalibrated, which brought e5-small to 0 `sure wrong` on the larger set above. e5-small was better on every other measure, even
though KB-SBERT is trained on Swedish. A likely reason is that e5 is
trained with a lot of question-like retrieval data, which suits short spoken questions. Both presets are kept so
the comparison can be repeated.

**Margin.** With e5-small, requiring a margin to the runner-up intent did not remove any `sure wrong` that the
score threshold had not already removed, and it cost `sure right` answers. The default is therefore 0. Near-identical
sentences within one intent do not lower the margin, because it is measured against other intents only.

## Latency

Per question, measured inside the service (`ms` in the response), household catalog:

| Threads (`--threads`) | Median |
|---|---|
| 1 | 39 ms |
| **2 (default)** | **29 ms** |
| 4 | 79 ms |
| 6 (PyTorch default here) | 160 ms |

These were measured with the Python implementation (0.2, PyTorch). The Rust implementation (0.3) gives the same
scores and was as fast or faster per question in the comparison in [rust-port](rust-port.md).

A single short sentence gains nothing from more threads. With other CPU work running beside it (here Whisper),
the extra threads mostly wait for each other. The catalog is embedded at the first start (a few seconds for
2 000 sentences) and then loaded from the cache.

## The rest of the voice chain

These were measured with a phone test page (voice-bench, kept outside this repository since 0.4): push-to-talk on a phone, streaming 16 kHz PCM, and Swedish
KB-Whisper through `wyoming-faster-whisper` with int8 on CPU. "STT after stop" is the time from releasing the
button until the transcript is ready.

| Speech-to-text | STT after stop | Notes |
|---|---|---|
| KB-Whisper tiny | ≈ 0.55 s | good enough with the matcher in front; the default choice |
| KB-Whisper base | 1.0–1.2 s | fewer misheard words |
| KB-Whisper small | ≈ 3 s | too slow on this CPU |
| NVIDIA Parakeet TDT 0.6B v3 (onnx-asr) | ≈ 0.4 s | fast, but drifted into Polish or English on short Swedish questions |

The whole chain from stop to the reply playing took about 1.1–1.3 s with KB-Whisper tiny, the matcher, Home
Assistant and Piper (`sv_SE-nst-medium`). Of that time the matcher takes about 3 %.

## Reproduce

```bash
ha-intent-matcher --sentences examples/sentences/sv --eval examples/testset.yaml --details
ha-intent-matcher --sentences examples/sentences/en --eval examples/testset.en.yaml --details
docker exec -i ha-intent-matcher /ha-intent-matcher --sentences /sentences --eval - < my-testset.yaml
```

The second line runs it inside the running container, with the same model and cache. It loads its own copy of the
model while it runs (about 0.75 GB more memory).

The tool prints the outcome table, a list of every miss with `--details`, and the threshold combinations with the
fewest `sure wrong`.
