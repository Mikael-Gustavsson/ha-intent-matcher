"""Wyoming intent service: the reply policy, and a round trip over TCP as Home Assistant does it."""
import asyncio
import unittest

from wyoming.asr import Transcript
from wyoming.client import AsyncTcpClient
from wyoming.info import Describe, Info
from wyoming.intent import Intent, IntentsStart, IntentsStop, NotRecognized

from ha_intent_matcher.wyoming_server import GUESS_SLOT, phrases_for, respond, serve
from test_matcher import matcher

SV = phrases_for("sv")


def result(decision, slot_unsure=False):
    return {"intent": "Element", "slots": {"rum": "kontor"}, "canonical": "är elementet i kontoret på",
            "decision": decision, "slot_unsure": slot_unsure, "score": 0.9}


class PolicyTests(unittest.TestCase):
    def test_sure_is_one_intent_with_slots(self):
        [e] = respond(result("sure"), SV, "Guess")
        i = Intent.from_event(e)
        self.assertEqual((i.name, i.entities[0].name, i.entities[0].value), ("Element", "rum", "kontor"))

    def test_unsure_is_label_then_answer(self):
        events = respond(result("unsure"), SV, "Guess")
        self.assertTrue(IntentsStart.is_type(events[0].type))
        self.assertTrue(IntentsStop.is_type(events[-1].type))
        label, answer = (Intent.from_event(e) for e in events[1:3])
        self.assertEqual((label.name, label.entities[0].name), ("Guess", GUESS_SLOT))
        self.assertEqual(label.entities[0].value, "är elementet i kontoret på")
        self.assertEqual(answer.name, "Element")

    def test_unsure_without_guess_intent_is_the_answer(self):
        [e] = respond(result("unsure"), SV)
        self.assertEqual(Intent.from_event(e).name, "Element")

    def test_guessed_slot_and_none_are_not_recognized(self):
        [again] = respond(result("unsure", slot_unsure=True), SV, "Guess")
        [none] = respond(result("none"), SV, "Guess")
        self.assertEqual(NotRecognized.from_event(again).text, SV["again"])
        self.assertEqual(NotRecognized.from_event(none).text, SV["rephrase"])

    def test_phrases_fall_back_to_english(self):
        self.assertEqual(phrases_for("sv-SE"), SV)
        self.assertEqual(phrases_for("xx"), phrases_for("en"))


class TcpTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        self.server = await serve(matcher(), "tcp://127.0.0.1:0", SV, "Guess")
        self.port = self.server._server.sockets[0].getsockname()[1]

    async def asyncTearDown(self):
        await self.server.stop()

    async def ask(self, event):
        async with AsyncTcpClient("127.0.0.1", self.port) as c:
            await c.write_event(event)
            return await asyncio.wait_for(c.read_event(), 5)

    async def test_describe(self):
        info = Info.from_event(await self.ask(Describe().event()))
        self.assertEqual(info.intent[0].models[0].languages, ["sv"])

    async def test_transcript(self):
        e = await self.ask(Transcript(text="är elementet i kontoret på", language="sv").event())
        i = Intent.from_event(e)
        self.assertEqual((i.name, i.entities[0].value), ("Element", "kontor"))

    async def test_empty_transcript(self):
        e = await self.ask(Transcript(text=" ").event())
        self.assertEqual(NotRecognized.from_event(e).text, SV["rephrase"])
