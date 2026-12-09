# Architecture

```text
 custom_sentences/<lang>/*.yaml  ──(HA's files, read every 5 s)────┐
                                                                   ▼
 catalog.rs   merge files → template.rs (hassil's expansion) → every sentence with (intent, slots)
              slot surface forms per value; required slots per intent (present in all its sentences)
                                                                   │
 matcher.rs   encoder.rs embeds the catalog once → cache <model>-<catalog sha>.f32
              per request: embed(question) · catalog → best sentence per intent → score, margin
              slot check on the raw text (fuzz.rs, rapidfuzz's partial_ratio) → canonical sentence → decision
                                                                   │
 http.rs      POST /v1/match · GET /v1/health · GET /v1/openapi.json  (loopback by default)
 wyoming.rs   describe → info · transcript → intent(s) or not-recognized  (optional, --wyoming)
              announced over mDNS as _wyoming._tcp  (optional, --zeroconf)
```

The modules, what each does, and what they read and who calls them:

[![The modules of the binary with their inputs (sentence files, Hugging Face, the cache volume) and clients (Home Assistant over Wyoming, your own clients and the parity tool over HTTP).](architecture.svg)](architecture.svg)

The whole voice chain with Home Assistant as the client: [signal-flow.svg](signal-flow.svg).

## Catalog

Home Assistant merges every file under `custom_sentences/<language>/`; the catalog does the same (intent data
lists are concatenated; lists and expansion rules are merged). Each template is expanded into all its
sentences, and each sentence is labelled with its intent and slot values.

The expansion is a port of [hassil](https://github.com/OHF-Voice/hassil) 3.13, the library Home Assistant uses:
the same template syntax, the same sentences in the same order. The labels are the ones hassil's recogniser gives
the sentence: the first reading in the order hassil tries templates and list values, plus the block's fixed
`slots`. So every catalog sentence is one Home Assistant recognises, which is what makes the canonical sentence
safe to send. [`tools/parity`](../tools/parity/compare.py) compares the catalog with hassil's for any sentence
files, and CI runs it on the examples and on a file with every template feature. Not ported: number ranges
spelled out in words (ranges give digits only, with a warning), and wildcard lists (as before, sentences with a
wildcard are left out).

Size grows with alternatives and optional words; 15 intents with lists and an optional "just now" rule gave
about 2 000 sentences, embedded in a few seconds on a CPU and cached by a hash of the files.

The service reads the files every 5 seconds. When their content has changed, it builds a new catalog and
matcher with the same model in a thread of its own and swaps it in; requests meanwhile use the old one. A file
that does not parse leaves the old catalog in use, with one line in the log until the error changes. The
Wyoming phrases' language is chosen at start, so changing `language:` in the files needs a restart.

## Matching

The question and the catalog are normalised (lower case, punctuation removed) and embedded with a bi-encoder.
`multilingual-e5-small` needs the prefix `query: ` on both sides for symmetric similarity. A bi-encoder suits
this better than a cross-encoder: the catalog is embedded once, so a question costs one forward pass of a short
sentence plus a 2 000 × 384 dot product.

* `score`: cosine similarity of the best catalog sentence.
* `margin`: `score` minus the best sentence of any **other** intent. Near-identical phrasings within one intent
  do not reduce the margin.

## Slot values

Embeddings place "är elementet i kontoret på" and "är elementet i gästrummet på" almost on top of each other,
and "i dag" close to "i morgon". So the nearest neighbour decides the intent, and slot values are read from the
raw text:

* For each slot of the chosen intent, each value gets the best `partial_ratio` of its surface forms (from the
  catalog) against the text. `fuzz.rs` follows rapidfuzz exactly; a test compares it with rapidfuzz's scores.
* **Clear hit**: ≥ 85. Used, and counts as clear.
* **Required slots** (in every sentence of the intent, e.g. a room or "cheapest/most expensive"): a weaker hit
  (≥ 55) that leads the runner-up value by ≥ 12 is used, but does not count as clear.
* **Optional slots** (e.g. a day) need a clear hit, so they are not added by chance.
* If a required slot is not clear, `slot_unsure` is true and the decision is at most `unsure`. A wrong name is
  worse than asking again; misheard names ("turnas" for a name ending in -vas) cannot be recovered from spelling.

The canonical sentence is the best-scoring catalog sentence with the chosen intent **and** exactly these slots,
so Home Assistant receives a sentence whose slot values match what was said.

## Decision

| Decision | Condition | Meaning |
|---|---|---|
| `sure` | `score ≥ sure` and `margin ≥ margin`, and no guessed required slot | send the canonical sentence |
| `unsure` | `score ≥ unsure` | plausible, but not safe to act on blindly |
| `none` | below | nothing in the catalog is close |

Thresholds are per model (presets in `matcher.rs`) and calibrated with `--eval`, which
prints the outcome counts and the thresholds with the fewest wrong `sure` answers. With e5-small the margin
turned out not to add safety on top of the score (see [evaluation](evaluation.md)), so it is 0 by default.

## Client policy

The matcher classifies; what to do with `unsure` is a product decision. This policy came from testing with a
household. The Wyoming interface implements it together with Home Assistant (next section). An HTTP client
implements it itself:

1. `sure` → send `canonical` to `/api/conversation/process`.
2. Otherwise send the **raw text** first, so Home Assistant's built-in sentences (time, timers) still work.
3. If Home Assistant does not understand it:
   * `unsure` with `slot_unsure` → ask the user to say it again.
   * `unsure` → answer the canonical sentence, prefixed with what was understood ("I understood that as: …").
   * `none` → ask the user to rephrase.

**No follow-up questions** such as "Did you mean …?". A question invites "yes" or "no", which a single-turn
pipeline cannot handle. Stating the interpretation lets the listener notice a wrong guess without inviting a
reply. Rule 3 is only for questions; anything that changes state should require `sure`.

## Wyoming

Home Assistant's Wyoming integration accepts two kinds of conversation service: *intent* (text in, intent out;
Home Assistant runs the intent) and *handle* (text in, finished reply out). The matcher is an intent service:

* The reply comes from your own `intent_script`, so the matcher never needs a token or calls Home Assistant, and
  Home Assistant's permissions and exposure rules apply as usual.
* Rule 2 of the policy is built in. With **Prefer handling commands locally**, the pipeline runs Home Assistant's
  own sentence matching first and passes only what it did not understand to the agent.
* `sure` returns one `intent` with the slot values from the catalog (list output values such as `kontor`, the same
  values hassil would give).
* `unsure` returns two intents between `intents-start` and `intents-stop`: the guess intent with the slot
  `sentence` (the canonical sentence) and then the answer. Home Assistant runs them in order and joins their
  replies, so the label is spoken first. The guess intent is an ordinary `intent_script` in Home Assistant, so
  its wording is yours. Without `--guess-intent`, the answer is returned alone.
* `unsure` with a guessed required slot, and `none`, return `not-recognized` with a phrase. Home Assistant speaks
  it as the error message.

Home Assistant finds the service in one of two ways: you enter host and port, or, with `--zeroconf NAME`, the
matcher announces `_wyoming._tcp` over mDNS and it appears under **Discovered**. Home Assistant's Wyoming config
flow is the same for every Wyoming service; it asks for `describe` and names the entry after the program.
Multicast does not leave a container's own network, so the announcement needs host networking.

A *handle* service could compose the label itself, but it would have to call Home Assistant's conversation API to
get the answer, with a token and a round trip back. Two intents keep the matcher a pure classifier.

Each request opens a new TCP connection. Matching runs on a blocking thread beside the event loop (10–30 ms),
which is fine for a household with one or a few satellites.

## Security and privacy

* HTTP binds `127.0.0.1` by default; neither HTTP nor Wyoming has authentication. Wyoming must be reachable from
  Home Assistant, so bind it on a trusted network. It only returns intent names and slot values; Home Assistant
  decides what runs.
* Reads only the sentence files. Stores the embedding cache and the model download, never request text.
* No cloud service at run time; the model is downloaded once from Hugging Face. For a machine without internet
  access, use the image with the model in it (`-e5-small` tags, model in `/models`), fetch it elsewhere with
  `--download`, or give a local directory with `--model /path`.
* `--zeroconf` announces the Wyoming host and port to the local network. It is off by default.
* The image holds one statically linked binary and nothing else: no shell, no package manager, no interpreter.
  It runs as an unprivileged user, except as a Home Assistant OS app, where Supervisor's files require root
  ([ha-app](ha-app.md)); there it reads Home Assistant's configuration read-only and talks only to Supervisor's
  discovery API.
