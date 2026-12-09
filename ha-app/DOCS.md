# ha-intent-matcher

Home Assistant only understands a spoken question if every word matches a sentence template. This app takes the
questions Home Assistant did not understand and finds which of **your own custom sentences** they most likely
mean. Home Assistant then answers with your own `intent_script`. It knows nothing beyond your custom sentences,
and it runs entirely on this machine.

## Before you start

* **Custom sentences** in `/config/custom_sentences/<language>/`, one intent per question, and an
  **`intent_script`** answer for each intent. New to them? The
  [getting-started example](https://github.com/Mikael-Gustavsson/ha-intent-matcher/tree/main/examples/getting-started)
  has two questions every Home Assistant can answer (when the sun sets and rises), in English and Swedish: copy
  `custom_sentences/en/sun.yaml` to `/config/custom_sentences/en/`, add `intent_script.en.yaml` to
  `configuration.yaml` and restart Home Assistant. In Assist, `when does the sun set` is then answered by Home
  Assistant, and `when is sun down` is not, until this app is set up.
* **Memory:** about 600 MiB while running, about 1 GiB briefly at start, on top of Home Assistant. A machine with
  2 GB in total is too small.

## Set it up

1. On the **Configuration** tab, set **Language** to the folder under `custom_sentences` that holds your
   sentences (`en`, `sv`, …). The app reads the same files as Home Assistant. Then turn on **Show unused
   optional configuration options** and set **Guess intent** (see [Guess intent](#guess-intent)), or leave it
   empty for now. Save and start the app.
2. Wait for `Wyoming on tcp://0.0.0.0:10500` and `announced to Home Assistant` on the **Log** tab. The first
   start embeds every sentence once, which takes from seconds to a few minutes (about 4 minutes for 2 000
   sentences on one slow core); later starts use the cache and take seconds.
3. Home Assistant shows the matcher under **Settings → Devices & services → Discovered**. Add it.
4. **Settings → Voice assistants**: add an assistant in the language of your sentences, choose ha-intent-matcher
   as the conversation agent and turn on **Prefer handling commands locally**, so that Home Assistant answers
   everything it understands by itself and passes only the rest on.
5. Check it: in Assist, choose the new assistant and ask something your sentences do not say word for word (with
   the example: `when is sun down`). The log shows one line per question the app received, such as
   `wyoming sure SunSet 0.983` (never the question's text).

## Guess intent

When the app is fairly but not fully sure, it can say what it understood before the answer ("I understood that
as: when does the sun set. The sun sets at 16:42."). Home Assistant speaks that label from an intent in your
`intent_script`, and **Guess intent** is that intent's name: the key under `intent_script:`, spelled exactly.

* Followed the getting-started example? Its `intent_script` already has it: set **Guess intent** to
  `IntentMatcherGuess`.
* Otherwise add it to `intent_script` in `configuration.yaml` first (the name is yours to choose; translate the
  text to your language), reload **Intent Script** under **Developer tools → YAML**, and then set **Guess
  intent** to the same name:

  ```yaml
  intent_script:
    IntentMatcherGuess:
      speech:
        text: "I understood that as: {{ sentence }}."
  ```

* Empty: unsure matches are answered without the label. A name Home Assistant does not know makes every unsure
  answer fail with "Unknown intent".

The field is optional, so the **Configuration** tab hides it until you turn on **Show unused optional
configuration options**.

## After a change

Changes to the sentence files are picked up within a few seconds (the log says `sentences changed`), without
restarting the app. Home Assistant itself needs **Developer tools → Actions → Conversation: Reload** for changed
sentences, and **Developer tools → YAML**, **Intent Script**, for changed answers.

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

The model (multilingual-e5-small) is part of the app, so it starts without internet access.

## Troubleshooting

| What you see | What to do |
|---|---|
| Not under **Discovered** | The log should say `announced to Home Assistant`. Otherwise add it by hand: **Add integration → Wyoming Protocol**, host = the app's hostname (on the **Info** tab), port 10500. |
| The app stops at once with `Error: no sentence files in …` | **Language** is not the folder that holds your `.yaml` files. |
| Every answer is "Please ask another way" | Check the `catalog` line in the log (sentences, intents, language) and that the assistant has the same language. |
| "Unknown intent" or "Unexpected error" | An intent in your sentences has no `intent_script`, or **Guess intent** names one that does not exist. |
| No `wyoming` line in the log | Home Assistant understood the question by itself, or Assist is using another assistant. |
| The app stops during the first start | Too little memory; see Before you start. |

Updates appear under **Settings → Updates**; the cache is kept.

More: [the project page](https://github.com/Mikael-Gustavsson/ha-intent-matcher#get-started),
[how it works](https://github.com/Mikael-Gustavsson/ha-intent-matcher/blob/main/docs/architecture.md) and
[measurements](https://github.com/Mikael-Gustavsson/ha-intent-matcher/blob/main/docs/evaluation.md).
