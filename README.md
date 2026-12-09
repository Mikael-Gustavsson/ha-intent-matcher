# ha-intent-matcher

[![tests](https://github.com/Mikael-Gustavsson/ha-intent-matcher/actions/workflows/tests.yml/badge.svg)](https://github.com/Mikael-Gustavsson/ha-intent-matcher/actions/workflows/tests.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

> **Status: beta (0.5).** Used daily in one Swedish household, with local speech-to-text on an Intel N305
> mini PC (no GPU). Options and the API may change before 1.0; see the [changelog](CHANGELOG.md).

Home Assistant's local voice assistant only understands a question if every word matches a sentence template. A
misheard letter or a rephrasing is enough for "Sorry, I couldn't understand that". ha-intent-matcher is a
small local service that lets Home Assistant understand **your own custom sentences** by meaning instead. When
Home Assistant does not recognise a question, the matcher finds the custom intent it most likely means, and Home
Assistant answers with your own `intent_script`. It is not a language model: it never writes an answer, and it
calls no cloud service.

[![Signal flow: a satellite sends audio to Home Assistant's Assist pipeline. Home Assistant tries its own sentences first and sends the rest to ha-intent-matcher over Wyoming, then runs the returned intents and speaks the reply.](docs/signal-flow.svg)](docs/signal-flow.svg)

## What you get

* A **conversation agent** for Home Assistant's Assist pipeline, over the Wyoming protocol. Home Assistant still
  answers everything it understands by itself (built-in sentences such as timers, lights and the time, and your
  own exact sentences). Only what it does not understand goes to the matcher.
* Tolerance for misheard and rephrased questions within your own sentences. In one household's test set,
  Home Assistant's exact matching understood 11 of 72 spoken questions. With the matcher, 58 were answered
  directly, all correctly, and 9 more as a correct labelled guess ([evaluation](docs/evaluation.md)).
* Careful answers when unsure. A probable match is answered with what was understood first ("I understood that
  as: …"). A guessed name or room, or no match at all, asks the user to say it again. It never asks "Did you
  mean …?", because nothing can handle the "yes" that follows.
* An HTTP API for your own clients, and an evaluation mode (`--eval`) that runs a test set of real questions and
  shows how each one is answered.

## What it does not do

* **It knows only your custom sentences.** No questions or answers are included. If there is no custom sentence
  about the dishwasher, it cannot answer about the dishwasher. The examples are for energy, in Swedish and English.
* It does not make Home Assistant's built-in intents (lights, covers, timers) more tolerant; those still need an
  exact match.
* It cannot reason, chat or combine two questions. "Tell me a joke" is answered with "please ask another way",
  or with a labelled guess if something in the catalog is close.
* It is not meant for commands that change things unless the match is `sure`. Only questions have been tested.

## What you need to do yourself

1. **Write the questions** as [custom sentences](https://www.home-assistant.io/voice_control/custom_sentences_yaml/)
   in `config/custom_sentences/<language>/`, one intent per question, with lists for names and rooms.
2. **Write the answers** as [`intent_script`](https://www.home-assistant.io/integrations/intent_script/)
   templates that read your entities. [`examples/`](examples/) has both parts for a few energy questions.
3. **Run the container** on a machine that can read those sentence files (see below).
4. **Connect it to Home Assistant**: add a Wyoming integration and an assistant (see below).
5. Optionally, keep a small test set of real questions and run it with `--eval` when you add sentences
   ([evaluation](docs/evaluation.md#reproduce) shows how, also inside the running container).

## Where to run it

The matcher is one statically linked Rust binary in an otherwise empty container image (`FROM scratch`), plus a
118 M-parameter model.

| | |
|---|---|
| Memory | about 600 MiB while running (the model and its tokenizer); about 1 GiB briefly while loading |
| Disk | 11 MB image, plus about 0.5 GB model, downloaded from Hugging Face on first start (or an image with the model in it) |
| CPU | 10–30 ms per question on a small x86 CPU (2 threads). No GPU needed. Starts in under a second. |
| Architecture | amd64 and arm64 images. Measured on x86-64; arm64 is smoke-tested in CI, but its speed on a Raspberry Pi has not been measured yet. |

Version 0.2 was written in Python with PyTorch (1.5 GB image). 0.3 gives the same answers; see
[rust-port](docs/rust-port.md) for how that was checked.

| Where | |
|---|---|
| **A Linux machine, VM or LXC with Docker or Podman** next to Home Assistant | Tested (Debian 13 LXC on Proxmox, Podman). The matcher needs the same sentence files as Home Assistant: mount them if Home Assistant runs on the same host, or copy them to the matcher's host when you change them (they are picked up without a restart). |
| **Home Assistant OS app** | Experimental. Add this repository under **Settings → Apps → App store → ⋮ → Repositories** and install ha-intent-matcher. It reads the sentence files directly and appears under **Discovered**; setup is on the app's Documentation tab ([`ha-app/DOCS.md`](ha-app/DOCS.md)). Needs the memory above on top of Home Assistant. |

It fits well on the same machine as Wyoming Whisper and Piper, if you run those yourself.

## Set it up

**1. Start the container** with your sentence files mounted read-only. With Compose, download
[`compose.yaml`](compose.yaml), set the path to your sentences, and run `docker compose up -d` (or
`podman compose up -d`). Or directly:

```bash
docker run -d --name ha-intent-matcher --restart unless-stopped \
    -v /path/to/config/custom_sentences/en:/sentences:ro -v hims-data:/data -p 10500:10500 \
    ghcr.io/mikael-gustavsson/ha-intent-matcher:0.5 --sentences /sentences --wyoming tcp://0.0.0.0:10500
```

The first start downloads the model and embeds the catalog (seconds); later starts use the cache in `/data`.
Without internet access, use the image with the model in it: the same tags with `-e5-small` appended (such as
`:0.5-e5-small`, about 0.5 GB). Or fetch the model on a connected machine with `--download --cache-dir DIR` and
copy `DIR` to the cache directory, or pass a directory with the model files (`config.json`, `tokenizer.json`,
`model.safetensors` and `1_Pooling/config.json` from the Hugging Face repository) with `--model /path`.
Changes to the sentence files are picked up within a few seconds, without a restart (mount the directory, not
single files). A file with an error is reported in the log and the previous sentences stay in use.

**2. Add the label intent** to `intent_script` in Home Assistant, in your language. It is spoken before an unsure
answer and gets the matched sentence as `sentence`:

```yaml
intent_script:
  IntentMatcherGuess:
    speech:
      text: "I understood that as: {{ sentence }}."
```

Then add `--guess-intent IntentMatcherGuess` to the container's options (in `compose.yaml`: uncomment
`HIM_GUESS_INTENT`) and restart it. Without the option, unsure matches are answered without the label. Do not
set it before the intent exists in Home Assistant, or unsure answers fail.

**3. Connect Home Assistant:**

1. **Settings → Devices & services → Add integration → Wyoming Protocol**, with the matcher's host and port 10500.
   It appears as the conversation agent "ha-intent-matcher". Or let Home Assistant find it: with
   `--zeroconf ha-intent-matcher` the matcher announces itself on the network (mDNS) and shows up under
   **Discovered**. That needs host networking (`network_mode: host` in `compose.yaml`), since multicast does not
   leave a container's own network.
2. **Settings → Voice assistants**: add an assistant, choose ha-intent-matcher as the conversation agent and turn
   on **Prefer handling commands locally**. Choose any speech-to-text and text-to-speech.
3. Try it in the Assist dialog in the app (choose the assistant at the top), or connect a voice satellite.

What Home Assistant receives:

| Match | Wyoming reply | Heard |
|---|---|---|
| `sure` | `intent` with slot values | the answer |
| `unsure` | the label intent, then the `intent` | "I understood that as: …" and the answer |
| `unsure`, name or room guessed | `not-recognized` | "Please say it again" (`--say-again`) |
| `none` | `not-recognized` | "Please ask another way" (`--rephrase`) |

The phrases have Swedish and English defaults, chosen by the language in the sentence files.

The Wyoming port has no authentication. It only returns intent names and slot values, and Home Assistant decides
what runs, but keep it on a trusted network.

## How it works

1. **Catalog.** The sentence files are expanded into every sentence they can express (about 2 000 for 15
   intents), each labelled with its intent and slot values. The expansion is a port of
   [hassil](https://github.com/OHF-Voice/hassil), the library Home Assistant uses, and gives the same catalog.
2. **Embedding.** A multilingual sentence model (multilingual-e5-small) embeds the catalog once and each
   question when it arrives. The nearest sentence gives the intent and a similarity score.
3. **Slots.** Embeddings barely tell names, rooms and days apart, so slot values are read from the question's
   text with fuzzy matching. A required slot that is not clearly there counts as guessed.
4. **Decision.** The score and the slot check give `sure`, `unsure` or `none`. The thresholds are calibrated
   with the evaluation tool.

Details: [architecture](docs/architecture.md). Measurements: [evaluation](docs/evaluation.md).

## Development

Rust (stable) for the service. Python with hassil and rapidfuzz only for the parity check, which compares the
catalog and the fuzzy scores with the Python libraries.

```bash
podman build -t ha-intent-matcher .            # the image from source (or docker build); a few minutes
cargo run --release -- --sentences examples/sentences/sv --wyoming tcp://127.0.0.1:10500
curl -s http://127.0.0.1:8090/v1/match -H 'Content-Type: application/json' -d '{"text": "laddar bil en"}'
cargo run --release -- --sentences examples/sentences/sv --eval examples/testset.yaml --details
cargo run --release -- --sentences examples/sentences/en --eval examples/testset.en.yaml --details

cargo test                                     # fake encoder, no model download
pip install -r tools/parity/requirements.txt   # compare the catalog with hassil's, for any sentence files
python tools/parity/compare.py catalog --bin target/release/ha-intent-matcher --sentences examples/sentences/sv
```

The HTTP API (`POST /v1/match`, `GET /v1/health`, `GET /v1/openapi.json`) listens on 127.0.0.1:8090 and is
meant for your own clients. The contract is [`openapi.json`](openapi.json).

Options: `--model` (`e5-small` default, `kb-sbert`, another Hugging Face BERT sentence-transformers model with
`--prefix`, or a local model directory), `--sure`, `--margin`, `--unsure`, `--threads` (default 2; more threads
make one short sentence slower), `--cache-dir`, `--host`, `--port`, `--wyoming`, `--zeroconf NAME` (announce the
Wyoming service over mDNS for Home Assistant to discover), `--guess-intent`, `--say-again`, `--rephrase`,
`--dump-catalog` (print the expanded catalog as JSON), `--download` (fetch the model into the cache directory and
exit), `--eval FILE` and `--details` (run a test
set and exit; `-` reads standard input), `--healthcheck` (exit 0 if the HTTP API answers; the image uses it as its
`HEALTHCHECK`).

Every option with a value can also be set as an environment variable: `HIM_` and the name in capitals, for example
`HIM_GUESS_INTENT=IntentMatcherGuess` or `HIM_SENTENCES=/a:/b`. The command line wins over the environment. The
image sets `HIM_HOST=0.0.0.0` and `HIM_CACHE_DIR=/data/cache`, and runs as the unprivileged user 65532.

```text
src/                main.rs, catalog.rs, template.rs (hassil port), fuzz.rs, encoder.rs, bert.rs,
                    matcher.rs, http.rs, wyoming.rs, eval.rs
openapi.json        the HTTP contract
ha-app/             the Home Assistant OS app (config.yaml, DOCS.md); repository.yaml makes this repo its store
examples/           sentences/sv/energi.yaml, intent_script.yaml, testset.yaml (synthetic, Swedish);
                    sentences/en/energy.yaml, intent_script.en.yaml, testset.en.yaml (English)
tests/fixtures/     template stress test and rapidfuzz scores for the parity checks
tools/parity/       compare the catalog and fuzzy scores with hassil and rapidfuzz (Python)
docs/               architecture.md and .svg, evaluation.md, ha-app.md, model-size.md, rust-port.md, signal-flow.svg
compose.yaml        the container with Docker Compose or Podman Compose
```

Releases: set the version in `Cargo.toml`, `Cargo.lock`, `openapi.json` and `ha-app/config.yaml`, rename `[Unreleased]` in
`CHANGELOG.md` to the version and date, update the image tag in this README and `compose.yaml`, and push a
`v<version>` tag. The release workflow builds and publishes the images (without the model, with it, and the app) and creates
the GitHub Release.

## License

[MIT](LICENSE) © 2026 Mikael Gustavsson. `src/template.rs` is ported from hassil
([Apache 2.0](licenses/hassil-Apache-2.0.txt)), `src/bert.rs` is adapted from candle-transformers
([Apache 2.0](licenses/candle-Apache-2.0.txt)) and `src/fuzz.rs` follows rapidfuzz (MIT). The model is downloaded
from Hugging Face under its own licence (multilingual-e5-small: MIT).
