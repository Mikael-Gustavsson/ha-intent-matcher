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

## Get started

From nothing to a misheard question answered, in five steps. Steps 1, 3, 4 and 5 are the same however you run
it; step 2 depends on your Home Assistant:

| Your Home Assistant | Run the matcher as | Step |
|---|---|---|
| **Home Assistant OS** (Green, Yellow, a Raspberry Pi or a VM image; Settings has an **Apps** menu, formerly Add-ons) | the app, installed from this repository | 2a |
| **Container or Core** (you run Docker or Python yourself) | a container next to it | 2b |

The matcher needs about 600 MiB of memory while running and about 1 GiB briefly at start, on top of Home
Assistant ([where to run it](#where-to-run-it)).

### 1. A question Home Assistant answers exactly

[`examples/getting-started/`](examples/getting-started/) has two questions that every Home Assistant can answer:
when the sun sets and rises (the `sun` integration is part of the default configuration).

1. Copy `custom_sentences/en/sun.yaml` to `/config/custom_sentences/en/` in Home Assistant (Swedish:
   `custom_sentences/sv/sol.yaml` to `/config/custom_sentences/sv/`). The folder name is the language and must be
   your assistant's language.
2. Add the contents of `intent_script.en.yaml` (or `.sv.yaml`) to `configuration.yaml`. If you already have an
   `intent_script:`, add the intents under it. Besides the two answers it holds `IntentMatcherGuess`, the
   label "I understood that as: …" that the matcher puts before an unsure answer (set up in step 2).
3. Restart Home Assistant. Later changes load without a restart: **Developer tools → Actions →
   Conversation: Reload** for the sentences, **Developer tools → YAML**, reload **Intent Script**, for the answers.
4. Open Assist (the speech bubble at the top of the dashboard) and type `when does the sun set`. Home Assistant
   answers "The sun sets at 16:42." Then type `when is sun down`: "Sorry, I couldn't understand that". That
   is the gap the matcher fills.

### 2a. Home Assistant OS: install the app

1. **Settings → Apps → App store → ⋮ (top right) → Repositories**, add
   `https://github.com/Mikael-Gustavsson/ha-intent-matcher` and close. Reload the page; ha-intent-matcher is
   listed under its own heading. Open it and **Install** (about 500 MB, the model is included).
2. On the **Configuration** tab, set **Language** to the folder of your sentences (`en`, `sv`, …). Then turn
   on **Show unused optional configuration options** and set **Guess intent** to `IntentMatcherGuess`. That is
   the name of the intent under `intent_script:` that you added in step 1, the one that says "I understood that
   as: …" before an unsure answer. If you wrote your own such intent, give its name instead, spelled exactly as
   under `intent_script:`. If you have none, leave the field empty. Save and start the app.
3. On the **Log** tab, wait for `Wyoming on tcp://0.0.0.0:10500` and `announced to Home Assistant`. The first
   start embeds every sentence once: seconds for the example, a few minutes for thousands of sentences on a slow
   CPU. Later starts take seconds.
4. **Settings → Devices & services**: ha-intent-matcher is under **Discovered**. **Add** it.

The app's own documentation (its **Documentation** tab, [`ha-app/DOCS.md`](ha-app/DOCS.md)) has the options.

### 2b. Container or Core: run the container

Run it on a machine that can read Home Assistant's `custom_sentences/<language>` folder: mount it if Home
Assistant runs on the same host, or copy the files there when you change them. With Compose, download
[`compose.yaml`](compose.yaml), set the path to your sentences, and run `docker compose up -d` (or
`podman compose up -d`). Or directly:

```bash
docker run -d --name ha-intent-matcher --restart unless-stopped \
    -v /path/to/config/custom_sentences/en:/sentences:ro -v hims-data:/data -p 10500:10500 \
    ghcr.io/mikael-gustavsson/ha-intent-matcher:0.5 --sentences /sentences --wyoming tcp://0.0.0.0:10500 \
    --guess-intent IntentMatcherGuess
```

`IntentMatcherGuess` is the intent from step 1's `intent_script` that says "I understood that as: …" before an
unsure answer; use your own intent's name if you wrote one, or leave the option out if you have none.

Wait for `Wyoming on tcp://0.0.0.0:10500` in `docker logs ha-intent-matcher`. The first start downloads the
model (about 0.5 GB) and embeds the catalog; later starts use the cache in `/data` and take under a second.

Then **Settings → Devices & services → Add integration → Wyoming Protocol**, with the matcher's host and port
10500. Or let Home Assistant find it: with `--zeroconf ha-intent-matcher` (`HIM_ZEROCONF`) the matcher announces
itself over mDNS and shows up under **Discovered**. That needs host networking (`network_mode: host` in
`compose.yaml`), since multicast does not leave a container's own network.

Without internet access, use the image with the model in it: the same tags with `-e5-small` appended (such as
`:0.5-e5-small`, about 0.5 GB). Or fetch the model on a connected machine with `--download --cache-dir DIR` and
copy `DIR` to the cache directory, or pass a directory with the model files (`config.json`, `tokenizer.json`,
`model.safetensors` and `1_Pooling/config.json` from the Hugging Face repository) with `--model /path`.

### 3. An assistant that uses it

**Settings → Voice assistants → Add assistant**: the language of your sentences, **Conversation agent**
ha-intent-matcher, and **Prefer handling commands locally** on, so that Home Assistant answers everything it
understands by itself (timers, lights, your exact sentences) and passes only the rest on. Speech-to-text and
text-to-speech can be anything, or none for typing.

### 4. Check it

Open Assist, choose the new assistant at the top and type `when is sun down` (Swedish: `när går sålen ner`).
The answer is the time of sunset. The matcher's log shows one line per question it received, such as
`wyoming sure SunSet 0.983` (never the question's text). A question Home Assistant understands by itself, such
as `what time is it`, is answered without reaching the matcher.

If it does not work, see [Troubleshooting](#troubleshooting).

### 5. Your own questions

Write each question as [custom sentences](https://www.home-assistant.io/voice_control/custom_sentences_yaml/)
in `custom_sentences/<language>/`, one intent per question with lists for names and rooms, and its answer as an
[`intent_script`](https://www.home-assistant.io/integrations/intent_script/) template that reads your entities.
Reload them in Home Assistant as in step 1; the matcher picks up changed files within a few seconds by itself
(its log says `sentences changed`), without a restart. A file with an error is reported in the log and the
previous sentences stay in use.

[`examples/sentences/`](examples/sentences/) has larger examples about energy, in English and Swedish, with
answers for two of the intents as patterns (`examples/intent_script*.yaml`); the entity ids are examples.

**The label for unsure answers.** A probable but not certain match can be answered with what was understood
first ("I understood that as: …"). Add the `IntentMatcherGuess` intent from the getting-started
`intent_script` to Home Assistant, then set the app's **Guess intent** option (shown after **Show unused
optional configuration options**), or `--guess-intent IntentMatcherGuess` (`HIM_GUESS_INTENT` in
`compose.yaml`) for the container, to the same name: the key under `intent_script:`. Without it,
unsure matches are answered without the label. Set it only after the intent exists in Home Assistant, or unsure
answers fail.

**Experimental free-text slots (fork branch).** A sentence can contain one wildcard list bounded by fixed
words on both sides. For example:

```yaml
language: es
intents:
  CompraPrueba:
    data:
      - sentences:
          - "(añade|añadir) {producto} a (la compra|la lista de la compra)"
        lists:
          producto:
            wildcard: true
```

The matcher compares the fixed words on each side and copies the intervening words from the *transcript* into
`producto`. It does not correct a misheard product: `papaderas` remains `papaderas`. Templates with an unbounded
edge, more than one wildcard, or `requires_context` are not used by this feature. Test with an `intent_script`
that only speaks back the captured product; **do not connect it directly to a list-writing action**. An existing
local Assist shopping intent can intercept the request before this matcher sees it, so use a separate test phrase
that cannot trigger that automation.

**A test set.** Keep a few real questions as they were heard, with the intent they meant, and run them with
`--eval` when you add sentences: it shows how each one is answered and which thresholds fit
([evaluation](docs/evaluation.md#reproduce), also inside the running container). The getting-started folder has
a small one, `testset.en.yaml`.

## Troubleshooting

| What you see | Why, and what to do |
|---|---|
| The app does not show up under **Discovered** | Check its log for `announced to Home Assistant`. If it says `not announced`, add it by hand: **Add integration → Wyoming Protocol**, host = the app's hostname (on its **Info** tab), port 10500. |
| The matcher stops at once with `Error: no sentence files in …` or an error naming the folder | It reads the wrong folder: **Language** (app) or the mounted folder (container) must be the folder that holds your `.yaml` files. |
| Every answer is "Please ask another way" | The questions are far from every sentence: check the `catalog` line in the log (number of sentences and intents, and the language), and that the assistant's language is the sentences' language. |
| Home Assistant says "Unknown intent" or "Unexpected error" | The matched intent has no `intent_script`, or **Guess intent** names an intent Home Assistant does not have. Every intent in your sentences needs an answer. |
| The question never reaches the matcher (no `wyoming` line in its log) | Home Assistant understood it by itself, so it answers; or the assistant in Assist is not the one with ha-intent-matcher. A built-in sentence can take a question meant for yours when an exposed entity has the same name (for example a sensor named "battery"). |
| `sorry, I couldn't understand that` in the new assistant | The assistant's language differs from the sentence folder, or the Wyoming entry is not loaded (**Settings → Devices & services → Wyoming Protocol**). |
| The app stops or restarts during the first start | Too little memory: it needs about 1 GiB at start on top of Home Assistant. A machine with 2 GB in total is too small. |

## Updating

* **App**: Home Assistant shows the new version under **Settings → Updates** (or on the app's page); update there.
  The cache is kept.
* **Container**: the tag `0.5` follows the patch releases of 0.5: `docker compose pull && docker compose up -d`.
  A new minor version (`0.6`) may change options; read the [changelog](CHANGELOG.md) and change the tag.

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

Tested on a Debian 13 LXC on Proxmox with Podman, and as an app in Home Assistant OS (Supervisor 2026.12) on
one vCPU with 4 GB. It fits well on the same machine as Wyoming Whisper and Piper, if you run those yourself.

## What Home Assistant receives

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
examples/           getting-started/: two sun questions that work in any Home Assistant (en, sv);
                    sentences/sv/energi.yaml, intent_script.yaml, testset.yaml (synthetic, Swedish);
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
