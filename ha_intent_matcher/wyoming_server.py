"""Wyoming intent service, so Home Assistant's Assist pipeline can use the matcher as a conversation agent.

Home Assistant sends `transcript` (the text) and handles the answer itself:

* `intent` (name and slot values): Home Assistant runs the intent, for example your `intent_script`, and speaks
  its reply. The matcher never sees a token and never calls Home Assistant.
* `intents-start`, `intent`, `intent`, `intents-stop` for an unsure match when a guess intent is configured: the
  first intent speaks "I understood that as: <sentence>", the second answers. Home Assistant reads both replies.
* `not-recognized` with a phrase to speak: ask the user to say it again, or to rephrase.

With "Prefer handling commands locally" on in the pipeline, Home Assistant first tries its own sentences and only
sends what it did not understand. See docs/architecture.md#wyoming.
"""
from __future__ import annotations

import logging
from functools import partial

from wyoming.asr import Transcript
from wyoming.event import Event
from wyoming.info import Attribution, Describe, Info, IntentModel, IntentProgram
from wyoming.intent import Entity, Intent, IntentsStart, IntentsStop, NotRecognized
from wyoming.server import AsyncEventHandler, AsyncServer

from . import __version__
from .matcher import Matcher
from .server import MAX_TEXT

_LOG = logging.getLogger("ha_intent_matcher.wyoming")
URL = "https://github.com/Mikael-Gustavsson/ha-intent-matcher"
GUESS_SLOT = "sentence"
PHRASES = {
    "sv": {"again": "Jag uppfattade inte det. Säg det igen.", "rephrase": "Det förstod jag inte. Fråga på ett annat sätt."},
    "en": {"again": "I didn't catch that. Please say it again.", "rephrase": "I didn't understand. Please ask another way."},
}


def phrases_for(language: str) -> dict:
    return PHRASES.get(language.split("-")[0].lower(), PHRASES["en"])


def respond(result: dict, phrases: dict, guess_intent: str | None = None) -> list[Event]:
    """The events that answer one match, following the client policy in docs/architecture.md."""
    decision = result["decision"]
    answer = Intent(name=result["intent"], entities=[Entity(name=k, value=v) for k, v in result["slots"].items()])
    if decision == "sure":
        return [answer.event()]
    if decision == "unsure" and not result["slot_unsure"]:
        if not guess_intent:
            return [answer.event()]
        label = Intent(name=guess_intent, entities=[Entity(name=GUESS_SLOT, value=result["canonical"])])
        return [IntentsStart().event(), label.event(), answer.event(), IntentsStop().event()]
    return [NotRecognized(text=phrases["again" if decision == "unsure" else "rephrase"]).event()]


def info_event(matcher: Matcher) -> Event:
    model = matcher.encoder.name
    return Info(intent=[IntentProgram(
        name="ha-intent-matcher", attribution=Attribution(name="ha-intent-matcher", url=URL), installed=True,
        description="Meaning-based matching against Home Assistant custom sentences", version=__version__,
        models=[IntentModel(name=model, attribution=Attribution(name=model, url=f"https://huggingface.co/{model}"),
                            installed=True, description=None, version=None, languages=[matcher.catalog.language])],
    )]).event()


class Handler(AsyncEventHandler):
    def __init__(self, matcher: Matcher, phrases: dict, guess_intent: str | None, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self.matcher, self.phrases, self.guess_intent = matcher, phrases, guess_intent

    async def handle_event(self, event: Event) -> bool:
        if Describe.is_type(event.type):
            await self.write_event(info_event(self.matcher))
        elif Transcript.is_type(event.type):
            text = (Transcript.from_event(event).text or "").strip()[:MAX_TEXT]
            if not text:
                await self.write_event(NotRecognized(text=self.phrases["rephrase"]).event())
                return True
            result = self.matcher.match(text)
            _LOG.info("%s %s %.3f%s", result["decision"], result["intent"], result["score"],
                      " (slot guessed)" if result["slot_unsure"] else "")
            for e in respond(result, self.phrases, self.guess_intent):
                await self.write_event(e)
        return True


async def serve(matcher: Matcher, uri: str, phrases: dict, guess_intent: str | None = None) -> AsyncServer:
    """Start listening on a Wyoming URI such as tcp://0.0.0.0:10500; returns the running server."""
    server = AsyncServer.from_uri(uri)
    await server.start(partial(Handler, matcher, phrases, guess_intent))
    return server
