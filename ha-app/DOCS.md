# ha-intent-matcher

Home Assistant only understands a spoken question if every word matches a sentence template. This app takes the
questions Home Assistant did not understand and finds which of **your own custom sentences** they most likely
mean. Home Assistant then answers with your own `intent_script`. It knows nothing beyond your custom sentences,
and it runs entirely on this machine.

## Before you start

* **Custom sentences** in `/config/custom_sentences/<language>/`, one intent per question, and an
  **`intent_script`** answer for each intent. The project's
  [examples](https://github.com/Mikael-Gustavsson/ha-intent-matcher/tree/main/examples) have both for a few energy
  questions, in English and Swedish.
* **Memory:** about 600 MiB while running, about 1 GiB briefly at start, on top of Home Assistant. A machine with
  2 GB in total is too small.

## Set it up

1. Set **Language** to the folder under `custom_sentences` that holds your sentences (`en`, `sv`, …) and start
   the app. It reads the same files as Home Assistant and picks up changes within a few seconds. The first start
   embeds every sentence once, which takes from seconds to a few minutes (about 4 minutes for 2 000 sentences on
   one slow core); later starts use the cache and take seconds.
2. Home Assistant shows the matcher under **Settings → Devices & services → Discovered**. Add it.
3. **Settings → Voice assistants**: add an assistant, choose ha-intent-matcher as the conversation agent and turn
   on **Prefer handling commands locally**, so that Home Assistant answers everything it understands by itself
   and passes only the rest on.
4. Optional: add the label intent to `intent_script` and set **Guess intent** to its exact name. It is spoken
   before an unsure answer. A name Home Assistant does not know makes every unsure answer fail with "Unknown
   intent":

   ```yaml
   intent_script:
     IntentMatcherGuess:
       speech:
         text: "I understood that as: {{ sentence }}."
   ```

## What you will hear

| Match | Heard |
|---|---|
| sure | the answer |
| unsure | "I understood that as: …" and the answer (with Guess intent set) |
| a name or room was guessed | "Please say it again" |
| nothing close | "Please ask another way" |

The phrases follow the language of the sentence files (Swedish or English).

## Options

| Option | |
|---|---|
| Language | the folder under `custom_sentences` to read |
| Guess intent | the `intent_script` intent spoken before an unsure answer; empty to leave it out |

The model (multilingual-e5-small) is part of the app, so it starts without internet access. The log shows the
catalog it built and one line per question it received (never the question's text).

More: [how it works](https://github.com/Mikael-Gustavsson/ha-intent-matcher/blob/main/docs/architecture.md) and
[measurements](https://github.com/Mikael-Gustavsson/ha-intent-matcher/blob/main/docs/evaluation.md).
