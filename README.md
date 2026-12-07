# ha-intent-matcher

[![tests](https://github.com/Mikael-Gustavsson/ha-intent-matcher/actions/workflows/tests.yml/badge.svg)](https://github.com/Mikael-Gustavsson/ha-intent-matcher/actions/workflows/tests.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

> **Status: experiment (0.2).** Used daily in one Swedish household with local speech-to-text on an Intel N305
> mini PC (no GPU). The API may change before 1.0.

A small local service that makes Home Assistant's voice assistant tolerant of misheard and rephrased questions.
It takes the text of a spoken question and finds the intent in **your own custom sentence files** that means the
same thing. Home Assistant then runs that intent and answers with your own templates (`intent_script`). A small
bi-encoder (multilingual-e5-small, 118 M parameters) compares meaning on the CPU in about 30 ms. It never
generates text and it calls no cloud service.

[![Signal flow: a satellite sends audio to Home Assistant's Assist pipeline. Home Assistant tries its own sentences first and sends the rest to ha-intent-matcher over Wyoming, then runs the returned intents and speaks the reply.](docs/signal-flow.svg)](docs/signal-flow.svg)

There are two ways in:

* **Wyoming conversation agent** (above). Add the matcher to Home Assistant's Wyoming integration and choose it as
  the conversation agent in an Assist pipeline, with "Prefer handling commands locally" on. Home Assistant tries
  its own sentences first and sends only what it did not understand. The matcher answers with an intent and slot
  values, and Home Assistant runs it. The matcher needs no token and never calls Home Assistant.
* **HTTP API** for your own client, which then sends the matched sentence to Home Assistant:

```text
"hur mycket strand drar huset nu"        Whisper on CPU heard "strand" for "ström"
        │  POST /v1/match
        ▼
{"intent": "ElNu", "decision": "sure", "canonical": "hur mycket ström drar huset nu", "score": 0.947, ...}
        │  POST /api/conversation/process {"text": canonical}
        ▼
Home Assistant: "Huset drar 5,5 kilowatt. Vi köper 5,6 kilowatt från nätet."
```

## Why

Home Assistant's local sentence matching ([hassil](https://github.com/OHF-Voice/hassil)) requires every word to
match a template. One misheard letter, an extra "just now" or a rephrasing, and the answer is "Sorry, I couldn't
understand that". For languages other than English, local speech-to-text on a CPU mishears often. This service
puts a meaning-based layer in front of the templates, so the templates you already have become the catalog and
the answers stay in Home Assistant.

## How it works

1. **Catalog.** Your `custom_sentences/<language>/*.yaml` files are expanded with hassil into every sentence they
   can express (about 2 000 for 15 intents), each labelled with its intent and slot values.
2. **Embedding.** The catalog is embedded once (cached on disk); each question costs one embedding and a dot
   product.
3. **Slots.** Embeddings barely tell names, rooms and days apart, so slot values are read from the raw text with
   fuzzy matching. A required slot that is not clearly in the text counts as guessed.
4. **Decision.** `sure` (answer), `unsure` (answer the most likely reading, saying what was understood),
   `none` (ask the user to rephrase). A guessed required slot is never `sure`; the user is asked to say it again.
   Never "Did you mean …?", because nothing can handle the "yes" that follows. Thresholds are calibrated with
   the evaluation tool.

Details: [`docs/architecture.md`](docs/architecture.md). Measurements: [`docs/evaluation.md`](docs/evaluation.md).

## When it helps, and when not

It helps when questions are about **your own entities**, phrased freely and heard imperfectly: "laddar bil en",
"vilken fas är högs", "är värmen på i kontoret". In one household test set of 72 questions covered by the catalog,
Home Assistant's exact matching understood 11. With the matcher in front, 58 were answered as `sure` (none of
them wrong) and 9 more as a correct labelled guess ([evaluation](docs/evaluation.md)).

It does **not** understand anything outside the catalog. "Tell me a joke" or "what is the weather tomorrow" is
`unsure` or `none`, and a client that answers `unsure` with the most likely reading will sometimes give an
irrelevant (but labelled) answer. It cannot reason or combine intents, and it is not meant for commands that
change things unless they are `sure`.

## Quick start

```bash
python -m venv .venv && . .venv/bin/activate
pip install --index-url https://download.pytorch.org/whl/cpu torch
pip install -r requirements.txt
python -m ha_intent_matcher --sentences examples/sentences/sv      # HTTP on 127.0.0.1:8090

curl -s http://127.0.0.1:8090/v1/match -H 'Content-Type: application/json' \
     -d '{"text": "hur mycket strand drar huset nu"}'
python -m ha_intent_matcher.eval --testset examples/testset.yaml --details
```

Or as a container (CPU only; models download into `/data` on first start):

```bash
podman build -t ha-intent-matcher .
podman run -v /path/to/config/custom_sentences/sv:/sentences:ro -v hims-data:/data -p 10500:10500 \
    ha-intent-matcher --sentences /sentences --wyoming tcp://0.0.0.0:10500 --guess-intent IntentMatcherGuess
```

Point `--sentences` at the same files Home Assistant reads, so a new sentence is learnt by both after a restart.

## Home Assistant as the client (Wyoming)

1. Start the matcher with `--wyoming tcp://0.0.0.0:10500`.
2. **Settings → Devices & services → Add integration → Wyoming Protocol**, with the host and port 10500. It shows
   up as a conversation agent named ha-intent-matcher.
3. **Settings → Voice assistants**: create or edit an assistant. Choose ha-intent-matcher as the conversation
   agent and turn on **Prefer handling commands locally**. Speech-to-text and text-to-speech can be any engines,
   for example Wyoming Whisper and Piper.
4. Optional, for labelled guesses: start with `--guess-intent IntentMatcherGuess` and add its reply to
   `intent_script` (it gets the slot `sentence`):

   ```yaml
   intent_script:
     IntentMatcherGuess:
       speech:
         text: "Jag uppfattade det som: {{ sentence }}."
   ```

   An unsure match then returns two intents. Home Assistant runs both and reads "Jag uppfattade det som: …"
   followed by the answer. Without the option, an unsure match is answered without the label. Do not set the
   option before the intent exists in Home Assistant, or unsure answers fail.

What the matcher returns, per decision:

| Decision | Wyoming reply | Heard |
|---|---|---|
| `sure` | `intent` with slots | the answer |
| `unsure` | `intents-start`, guess intent, `intent`, `intents-stop` | "I understood that as: …" and the answer |
| `unsure`, name or room guessed | `not-recognized` | "Please say it again" (`--say-again`) |
| `none` | `not-recognized` | "Please ask another way" (`--rephrase`) |

The phrases have Swedish and English defaults, chosen by the catalog's language.

## API

| Endpoint | |
|---|---|
| `POST /v1/match` `{"text": "..."}` | `intent`, `slots`, `canonical`, `score`, `margin`, `decision` (`sure`/`unsure`/`none`), `slot_unsure`, `alternatives`, `ms` |
| `GET /v1/health` | model, thresholds, catalog (hash, files, sentences, intents) |
| `GET /v1/openapi.json` | the contract, [`ha_intent_matcher/openapi.json`](ha_intent_matcher/openapi.json) |

Options: `--model` (`e5-small` default, `kb-sbert`, or any sentence-transformers id with `--prefix`), `--sure`,
`--margin`, `--unsure`, `--threads` (default 2; more threads make a single short sentence slower), `--cache-dir`,
`--host`, `--port` (HTTP), `--wyoming`, `--guess-intent`, `--say-again`, `--rephrase` (Wyoming). Neither interface
has authentication. HTTP binds loopback by default; bind Wyoming to an address Home Assistant can reach on a
trusted network. The service only reads your sentence files.

An HTTP client calls the matcher between speech-to-text and Home Assistant's conversation API and applies the
policy itself ([`docs/architecture.md`](docs/architecture.md#client-policy)).
[`tools/voice-bench`](tools/voice-bench/README.md) does that: a phone page that streams the microphone to a Wyoming
STT, calls the matcher and Home Assistant, plays a Wyoming TTS reply and measures every step.

## Repository layout

```text
ha_intent_matcher/  catalog.py (hassil expansion), matcher.py (embedding, slots, decision), server.py (HTTP),
                    wyoming_server.py, eval.py (evaluation and threshold search), openapi.json
examples/           sentences/sv/energi.yaml, intent_script.yaml, testset.yaml (synthetic)
tools/voice-bench/  phone test page for the whole voice chain
docs/               architecture.md, evaluation.md, signal-flow.svg
tests/              unit, HTTP and Wyoming tests with a fake encoder (no model)
```

## Tests

```bash
pip install -r tests/requirements-dev.txt
python -m unittest discover -s tests -t tests
```

## License

[MIT](LICENSE) © 2026 Mikael Gustavsson. Models are downloaded from Hugging Face under their own licences
(multilingual-e5-small: MIT).
