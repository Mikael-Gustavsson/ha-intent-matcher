"""Catalog, slot check, decision policy and HTTP contract, with a fake encoder (no model, no torch)."""
import json
import tempfile
import unittest
import zlib
from pathlib import Path

import numpy as np
from aiohttp.test_utils import AioHTTPTestCase

from ha_intent_matcher.catalog import Catalog, merge, norm
from ha_intent_matcher.matcher import Matcher, Thresholds
from ha_intent_matcher.server import make_app

EXAMPLE = Path(__file__).resolve().parent.parent / "examples" / "sentences" / "sv"


class TrigramEncoder:
    """Character trigrams hashed into 512 dimensions: similar spelling gives similar vectors."""
    name = "fake/trigram"

    def encode(self, texts):
        out = np.zeros((len(texts), 512), dtype=np.float32)
        for i, t in enumerate(texts):
            t = f"  {t} "
            for j in range(len(t) - 2):
                out[i, zlib.crc32(t[j:j + 3].encode()) % 512] += 1
        return out / np.maximum(np.linalg.norm(out, axis=1, keepdims=True), 1e-9)


CATALOG = Catalog([EXAMPLE])


def matcher(**th):
    return Matcher(CATALOG, TrigramEncoder(), Thresholds(**{"sure": 0.95, "margin": 0.0, "unsure": 0.5, **th}))


class CatalogTests(unittest.TestCase):
    def test_expands_and_labels(self):
        self.assertGreater(len(CATALOG.rows), 500)
        self.assertEqual(CATALOG.language, "sv")
        row = next(r for r in CATALOG.rows if r.intent == "Element")
        self.assertIn(row.slots["rum"], {"kontor", "gastrum"})

    def test_required_and_optional_slots(self):
        self.assertEqual(CATALOG.required["Element"], {"rum"})
        self.assertEqual(CATALOG.required["ElprisExtrem"], {"extrem"})
        self.assertEqual(CATALOG.intent_slots["ElprisExtrem"], {"extrem", "dag"})

    def test_merge_concatenates_intent_data(self):
        a = {"language": "sv", "intents": {"X": {"data": [{"sentences": ["a"]}]}}}
        b = {"intents": {"X": {"data": [{"sentences": ["b"]}]}}, "lists": {"l": {"values": ["v"]}}}
        m = merge([a, b])
        self.assertEqual(len(m["intents"]["X"]["data"]), 2)
        self.assertEqual(m["language"], "sv")
        self.assertIn("l", m["lists"])

    def test_directory_and_hash_are_stable(self):
        with tempfile.TemporaryDirectory() as d:
            (Path(d) / "a.yaml").write_bytes((EXAMPLE / "energi.yaml").read_bytes())
            self.assertEqual(Catalog([Path(d)]).sha, CATALOG.sha)

    def test_norm(self):
        self.assertEqual(norm("  Laddar bilen, just NU? "), "laddar bilen just nu")


class MatchTests(unittest.TestCase):
    def test_exact_sentence_is_sure(self):
        m = matcher().match("vad kostar elen just nu")
        self.assertEqual((m["intent"], m["decision"]), ("ElprisNu", "sure"))

    def test_slot_from_text_wins_and_canonical_has_it(self):
        m = matcher().match("hur mycket drar elementet i gästrummet")
        self.assertEqual(m["slots"], {"rum": "gastrum"})
        self.assertIn("gästrummet", m["canonical"])
        self.assertFalse(m["slot_unsure"])

    def test_optional_slot_needs_a_clear_hit(self):
        m = matcher().match("när är elen billigast")
        self.assertEqual(m["slots"].get("extrem"), "min")
        self.assertNotIn("dag", matcher().slots_in("när är elen billigast", "ElprisExtrem")[0])

    def test_guessed_required_slot_is_never_sure(self):
        m = matcher(sure=0.0, unsure=0.0).match("går elementet i köket")
        self.assertEqual(m["intent"], "Element")
        self.assertTrue(m["slot_unsure"])
        self.assertEqual(m["decision"], "unsure")

    def test_unrelated_text_is_none(self):
        self.assertEqual(matcher().match("xq zv wk")["decision"], "none")

    def test_thresholds(self):
        t = Thresholds(sure=0.9, margin=0.05, unsure=0.8)
        self.assertEqual(t.decide(0.95, 0.10), "sure")
        self.assertEqual(t.decide(0.95, 0.01), "unsure")
        self.assertEqual(t.decide(0.85, 0.10), "unsure")
        self.assertEqual(t.decide(0.70, 0.10), "none")

    def test_cache(self):
        with tempfile.TemporaryDirectory() as d:
            a = Matcher(CATALOG, TrigramEncoder(), Thresholds(0.9, 0, 0.5), Path(d))
            self.assertEqual(len(list(Path(d).glob("*.npy"))), 1)
            b = Matcher(CATALOG, TrigramEncoder(), Thresholds(0.9, 0, 0.5), Path(d))
            np.testing.assert_array_equal(a.emb, b.emb)


class HttpTests(AioHTTPTestCase):
    async def get_application(self):
        return make_app(matcher())

    async def test_match(self):
        r = await self.client.post("/v1/match", json={"text": "laddar bilen nu"})
        self.assertEqual(r.status, 200)
        body = await r.json()
        schema = json.loads((Path(__file__).resolve().parent.parent / "ha_intent_matcher" / "openapi.json")
                            .read_text(encoding="utf-8"))["components"]["schemas"]["Match"]
        self.assertTrue(set(schema["required"]) <= set(body))
        self.assertEqual(body["intent"], "Laddning")

    async def test_bad_requests(self):
        for payload in ({"text": ""}, {"text": 3}, {}, ["x"]):
            r = await self.client.post("/v1/match", json=payload)
            self.assertEqual(r.status, 400, payload)
        r = await self.client.post("/v1/match", data="not json", headers={"Content-Type": "application/json"})
        self.assertEqual(r.status, 400)

    async def test_health_and_openapi(self):
        h = await (await self.client.get("/v1/health")).json()
        self.assertEqual(h["catalog"]["sha"], CATALOG.sha)
        self.assertIn("Element", h["catalog"]["intents"])
        self.assertEqual((await self.client.get("/v1/openapi.json")).status, 200)


if __name__ == "__main__":
    unittest.main()
