# From Python to Rust (0.2 → 0.3)

December 2026. Version 0.2 was Python: hassil for the templates, rapidfuzz for the slot check, PyTorch and
sentence-transformers for the model. Version 0.3 is the same service in Rust, as one statically linked binary in an
empty container image (`FROM scratch`). This report covers why, what was ported, how it was checked to give the
same answers, and what differs.

## Result

| | 0.2 (Python) | 0.3 (Rust) |
|---|---|---|
| Image | 1.53 GB (Debian, Python, PyTorch) | **11.1 MB** (one binary, nothing else) |
| Start with a warm cache | 7.9 s | **0.5 s** |
| One question, median (p90) | 14.7 ms (16.0) | **13.4 ms** (14.1) |
| Memory while running | 710–770 MB | 755–770 MB |
| Answers on the example catalog | | identical (see below) |

The model was downloaded from Hugging Face on first start in both versions. Measured with Docker Desktop on WSL2,
`--cpus 2`, `--threads 2`, the example catalog (1 193 sentences), on a 12-thread x86-64 machine. The household's N305 will
be slower in absolute terms for both.

Memory is mostly the model's weights (118 M parameters as f32, 470 MB) and is the same in both versions. While
loading, the Rust version briefly holds both the mapped file and the weights (peak about 1.2 GB); give the
container at least 1.5 GB.

## Why it was possible

The question was whether Rust can run the model without a Python runtime, in an image with no libc, no shell and
no CA store. It can:

* **Model:** [candle](https://github.com/huggingface/candle) (Hugging Face) has BERT, which is the architecture of
  both presets (multilingual-e5-small and KB-SBERT). Pooling (mean or CLS) and normalisation follow
  sentence-transformers' `1_Pooling/config.json`.
* **Tokenizer:** Hugging Face's `tokenizers` crate reads the model's `tokenizer.json`, built with its pure-Rust regex
  engine instead of Oniguruma.
* **Download:** HTTPS with rustls and bundled root certificates, because the image has no certificate store.
* **Static linking:** built on Alpine (musl). The C parts (the mimalloc allocator, TLS crypto) are linked into the
  binary, so the image needs nothing else.

The embeddings are the same as PyTorch's to within 2·10⁻⁷ (cosine ≥ 0.9999999 on 1 224 sentences), so the
thresholds calibrated in [evaluation](evaluation.md) still apply.

## What was ported

| Python 0.2 | Rust 0.3 | Notes |
|---|---|---|
| `hassil.sample_intents` | `src/template.rs` | Parser and expander ported chunk by chunk from hassil 3.13: same sentences, same order, same whitespace |
| `hassil.recognize` (labels) | `src/catalog.rs` | Not ported as a recogniser. Expansion records the slot values of each sentence. A sentence that several readings can produce gets the one hassil finds first: templates in file order, then list values in hassil's order (plain-text values before templates, shorter first). Fixed `slots` and `requires_context` behave as with hassil |
| `rapidfuzz.fuzz.partial_ratio` | `src/fuzz.rs` | rapidfuzz's short-needle algorithm and its exact floating-point formula. The thresholds 85/55/12 sit on values such as 85.0 exactly, so the last bit matters |
| sentence-transformers + PyTorch | `src/encoder.rs` | candle BERT, mean/CLS pooling, `max_seq_length` from `sentence_bert_config.json` |
| `matcher.py` | `src/matcher.rs` | Same steps, same tie-breaking (first maximum wins, stable sorts) |
| aiohttp | `src/http.rs` (axum) | Same endpoints, errors and `openapi.json` |
| `wyoming` package | `src/wyoming.rs` | The event framing (JSON line, data, payload) and the five event types the service uses |
| `eval.py` | `tools/eval.py` | Still Python. It is an HTTP client and needs only pyyaml |

## How the parity was checked

Everything is in [`tools/parity/compare.py`](../tools/parity/compare.py), with hassil 3.13.1 and rapidfuzz 3.14.7 as
the reference (`tools/parity/requirements.txt`).

1. **Catalog** (`compare.py catalog`). Builds the catalog exactly as `catalog.py` in 0.2 did, with hassil, and
   compares it with the Rust binary's `--dump-catalog`: every sentence in order with its intent and slot values,
   the slot surface forms in order, required and possible slots per intent, and the hash.
   * `examples/sentences/sv`: **identical**, 1 193 sentences, 15 surface forms.
   * `tests/fixtures/sentences/stress`: **identical**, 579 sentences, 47 surface forms. Two files that exercise
     permutations, nested optionals, global and local expansion rules, lists with template values and nested
     lists, plain values with punctuation, `{list:slot}`, captures, number ranges, wildcards, fixed slots,
     `requires_context`, escapes, the same text in several intents, and the same text from two list values.
   * The first run found one difference, which led to the list-value order above: hassil tries plain-text values
     before template values, so `billigast → annat` beat `(billigast|lägst) → min`.
2. **Slot scores** (`cargo test`, `fuzz::same_as_rapidfuzz`). 24 974 pairs (surface forms against test questions,
   damaged sentences and short random strings) scored by rapidfuzz, compared with `==` on the floats: **all equal**.
3. **The running services** (`compare.py service`). The 0.2 container and the 0.3 container side by side, with
   the same sentence files and model, were asked the 31 test questions, 300 catalog sentences with
   speech-to-text-like damage, and a few nonsense questions:
   * HTTP: **333 of 333** gave the same intent, slot values, decision, `slot_unsure` and canonical sentence. The
     largest score or margin difference was below 0.0001.
   * Wyoming: **334 of 334** transcripts gave the same events (`intent`, the `intents-start` … `intents-stop`
     label sequence, `not-recognized` with its phrase).
   * `tools/eval.py` gave the same outcome table for both: 23 sure right, 0 sure wrong, 3 guess right, 2 guess
     wrong, 3 ask again.
4. **Unit tests.** The Python tests (catalog, slot check, decision, cache, HTTP contract, Wyoming policy and a TCP
   round trip) were ported to Rust and pass, with the same fake trigram encoder.

CI runs 2 and 4, and the catalog check (1) on both sentence sets.

## Differences and limits

These are the places where 0.3 does not do what 0.2 did. `compare.py catalog` on your own sentence files shows
whether any of them matter for you.

* **Number ranges spelled as words.** hassil writes range lists both as digits and as words ("tjugofem"), with
  number rules per language. 0.3 writes digits only and prints a warning. Set `words: false` on the range to
  silence the warning.
* **YAML 1.1 booleans.** PyYAML reads unquoted `yes`, `no`, `on` and `off` as true and false; 0.3 reads them as
  text. Quote such values (`out: "on"`) if you need a particular type.
* **Wildcard templates in other intents.** As before, sentences with a wildcard are left out of the catalog. In
  0.2, hassil's recogniser could also let an earlier wildcard template claim the label of a sentence from another
  intent. 0.3 does not emulate that.
* **Very long slot values.** rapidfuzz switches to an approximate search when the shorter string is longer than
  64 characters; 0.3 always searches exactly. Slot surface forms are far shorter than that.
* **Models.** 0.2 accepted any sentence-transformers model. 0.3 accepts BERT models with mean or CLS pooling and a
  `tokenizer.json`, which covers both presets. A local directory can be given with `--model /path`.
* **Wyoming addresses.** Only `tcp://host:port` (0.2 also took `unix://` and `stdio://`).
* **Cache.** Embeddings are cached as `<model>-<sha>.f32` instead of `.npy`, and the model is stored under
  `/data/cache/models/`. The first start after the upgrade embeds the catalog again (a few seconds). The old
  `/data/hf` and `*.npy` files can be deleted.

## Switching a running installation

1. Build the new image and start it **beside** the old one, on other ports, with the same sentence files.
2. Compare: `python tools/parity/compare.py catalog --bin <binary> --sentences <dir>` (the binary can be copied out
   of the image with `podman cp`), then `compare.py service --old http://… --new http://… --wyoming-old … --wyoming-new …`
   with your own test set.
3. If both are identical, stop the old container, start the new one on the old ports, and delete the old
   `/data/hf` cache.
