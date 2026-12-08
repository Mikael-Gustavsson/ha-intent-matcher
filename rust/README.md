# Rust spike: the model in a `FROM scratch` image

Question: can multilingual-e5-small run in Rust, as one statically linked binary in an empty image, with the
same results as the Python service?

`hims-embed` loads the model with [candle](https://github.com/huggingface/candle) (BERT) and HF
[tokenizers](https://github.com/huggingface/tokenizers) (XLM-R Unigram, pure-Rust regex). It downloads
`config.json`, `tokenizer.json` and `model.safetensors` from Hugging Face on first start, over rustls with bundled
roots, because the image has no CA store. It reads sentences on stdin and writes normalised embeddings (mean
pooling) on stdout.

```bash
docker build -f rust/Containerfile -t hims-embed rust/
docker run --rm -i -v hims-data:/data hims-embed --threads 2 --bench 50 < sentences.txt > embeddings.jsonl
```

## Result (2026-12-08, Docker Desktop/WSL2, `--cpus 2`, 2 threads)

The input was the 1 193 catalog sentences from `examples/sentences/sv` and the 31 questions in
`examples/testset.yaml`, normalised as in `matcher.py`.

| | Python (`Containerfile`) | Rust (`rust/Containerfile`) |
|---|---|---|
| Image | 1.53 GB | **9.1 MB** (one static musl binary, nothing else) |
| Model load | 15.5 s | 0.5 s |
| One question (median) | 13.7 ms | 10.6–12.8 ms |
| 1 224 sentences, batches of 64 | 3.9 s | 6.7 s |
| Memory while running | ~1.0 GB peak | 768 MB (1.2 GB peak while loading) |
| Embeddings vs Python | | max abs diff 1.9e-7, cos ≥ 0.9999999 |
| Nearest catalog sentence, 31 questions | | 31/31 identical, score diff ≤ 3.6e-7 |

The model part is solved: the numbers are the same as Python's, so the thresholds in `docs/evaluation.md` still
apply. Batch embedding is slower, but the catalog is embedded only once and cached.

The binary is not pure Rust, but it is fully static. `mimalloc`, `aws-lc-sys`/`ring` (TLS) and the `cc`-built parts
are linked into it.

## What a full port still needs

| Part | Python today | In Rust | Risk |
|---|---|---|---|
| Template expansion | `hassil.sample_intents` + `recognize` | Own parser and expander for the template syntax: `(a\|b)`, `[opt]`, `{list}`, `<rule>`, `in`/`out` values, permutations. Slot values can be recorded during expansion, so `recognize` is not needed | **Highest.** Must give the same catalog as hassil. Test: compare the expanded catalogs (text, intent, slots) |
| Slot check | `rapidfuzz.fuzz.partial_ratio` | The `rapidfuzz` crate (0.5) has `ratio` but not `partial_ratio`. Port the alignment from rapidfuzz on top of `ratio` | Medium. Thresholds 85/55/12 are calibrated on rapidfuzz's exact scores. Test: same scores on surface forms × test set |
| Matcher, decision | numpy | Plain loops over 1 193 × 384 floats | Low |
| HTTP API | aiohttp | axum/hyper, same `openapi.json` | Low |
| Wyoming | `wyoming` package | JSON line + optional data/payload over TCP; describe/info, transcript → intent/not-recognized | Low |
| Embedding cache | `.npy` per model + catalog sha | Raw f32 file, or no cache (embedding takes a few seconds) | Low |
| Memory | | Loading copies the mmapped weights. Can be lowered, for example F16 weights or freeing the mmap earlier | Optional |
