"""Matching a free, often misheard, question against the catalog.

1. A bi-encoder embeds the catalog once (cached on disk) and the question per request; cosine similarity.
2. The intent comes from the nearest neighbour; the best sentence per intent gives the margin to the runner-up.
3. Slot values are checked against the raw text (fuzzy), because embeddings barely separate names and days.
4. Decision: sure (answer), unsure (answer the most likely reading, or ask again if a required slot is guessed),
   none (ask again). See docs/architecture.md.
"""
from __future__ import annotations

import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Protocol

import numpy as np
from rapidfuzz import fuzz

from .catalog import Catalog, norm

# Presets: name -> (Hugging Face id, prefix, thresholds). Thresholds are calibrated with eval.py; see
# docs/evaluation.md. Any other sentence-transformers model can be given with --model and --prefix.
PRESETS = {
    "e5-small": ("intfloat/multilingual-e5-small", "query: ", {"sure": 0.91, "margin": 0.0, "unsure": 0.86}),
    "kb-sbert": ("KBLab/sentence-bert-swedish-cased", "", {"sure": 0.87, "margin": 0.0, "unsure": 0.60}),
}
SLOT_SURE = 85          # fuzzy score for a slot value that is clearly in the text
SLOT_WEAK = 55          # required slots: weaker hit accepted when it leads the runner-up value ...
SLOT_LEAD = 12          # ... by at least this much


class Encoder(Protocol):
    name: str

    def encode(self, texts: list[str]) -> np.ndarray:
        """L2-normalised embeddings, one row per text."""


class SentenceTransformerEncoder:
    def __init__(self, model: str, prefix: str = "", threads: int | None = None):
        import torch
        from sentence_transformers import SentenceTransformer   # heavy; imported only when used

        if threads:
            # One short sentence per request: more threads only add synchronisation. Measured on an 8-core
            # N305: 2 threads 29 ms, 6 threads 160 ms (and worse next to other CPU work).
            torch.set_num_threads(threads)
        self.name, self.prefix = model, prefix
        self.model = SentenceTransformer(model, device="cpu")

    def encode(self, texts: list[str]) -> np.ndarray:
        return self.model.encode([self.prefix + t for t in texts], normalize_embeddings=True,
                                 batch_size=64, convert_to_numpy=True)


@dataclass
class Thresholds:
    sure: float
    margin: float
    unsure: float

    def decide(self, score: float, margin: float) -> str:
        if score >= self.sure and margin >= self.margin:
            return "sure"
        return "unsure" if score >= self.unsure else "none"


@dataclass
class Matcher:
    catalog: Catalog
    encoder: Encoder
    thresholds: Thresholds
    cache_dir: Path | None = None
    emb: np.ndarray = field(init=False)
    by_intent: dict = field(init=False)

    def __post_init__(self):
        texts = [norm(r.text) for r in self.catalog.rows]
        cache = None
        if self.cache_dir:
            safe = self.encoder.name.replace("/", "--")
            cache = Path(self.cache_dir) / f"{safe}-{self.catalog.sha}.npy"
        if cache and cache.exists():
            self.emb = np.load(cache)
        else:
            self.emb = self.encoder.encode(texts)
            if cache:
                cache.parent.mkdir(parents=True, exist_ok=True)
                np.save(cache, self.emb)
        self.by_intent = {}   # intent -> row indices, for a vectorised best-per-intent
        for i, r in enumerate(self.catalog.rows):
            self.by_intent.setdefault(r.intent, []).append(i)
        self.by_intent = {k: np.array(v) for k, v in self.by_intent.items()}

    def slots_in(self, text: str, intent: str) -> tuple[dict, set]:
        """Slot values visible in the raw text, and the names of those found with a clear hit.

        A clear hit is fuzzy >= SLOT_SURE. For required slots (names, rooms) a weaker hit that clearly leads the
        runner-up value is also used, but it does not count as clear. Optional slots (a day) need a clear hit, so
        they are not added by chance.
        """
        found, clear, t = {}, set(), norm(text)
        for name in self.catalog.intent_slots.get(intent, ()):
            per: dict[str, float] = {}
            for surface, value in self.catalog.surface.get(name, {}).items():
                per[value] = max(per.get(value, 0), fuzz.partial_ratio(surface, t))
            ranked = sorted(per.items(), key=lambda kv: -kv[1]) + [(None, 0)]
            (v1, s1), (_, s2) = ranked[0], ranked[1]
            required = name in self.catalog.required[intent]
            if s1 >= SLOT_SURE or (required and s1 >= SLOT_WEAK and s1 - s2 >= SLOT_LEAD):
                found[name] = v1
            if s1 >= SLOT_SURE:
                clear.add(name)
        return found, clear

    def match(self, text: str) -> dict:
        t0 = time.perf_counter()
        rows = self.catalog.rows
        sims = self.emb @ self.encoder.encode([norm(text)])[0]
        best = {}   # intent -> (similarity, row)
        for it, idx_ in self.by_intent.items():
            j = int(idx_[np.argmax(sims[idx_])])
            best[it] = (float(sims[j]), j)
        ranked = sorted(best.items(), key=lambda kv: -kv[1][0])
        intent, (score, idx) = ranked[0]
        margin = score - ranked[1][1][0] if len(ranked) > 1 else score

        found, clear = self.slots_in(text, intent)
        slots = {**rows[idx].slots, **found}
        # A required slot value (a name, a room) that is not clearly in the text is a guess: never "sure".
        slot_unsure = bool(self.catalog.required.get(intent, set()) - clear)
        candidates = [i for i, r in enumerate(rows) if r.intent == intent and r.slots == slots]
        canonical = max(candidates, key=lambda i: sims[i]) if candidates else idx

        decision = self.thresholds.decide(score, margin)
        if slot_unsure and decision == "sure":
            decision = "unsure"
        return {
            "intent": intent, "slots": slots, "canonical": rows[canonical].text,
            "score": round(score, 3), "margin": round(margin, 3),
            "decision": decision, "slot_unsure": slot_unsure,
            "alternatives": [{"intent": it, "score": round(s, 3), "text": rows[i].text} for it, (s, i) in ranked[1:4]],
            "ms": round((time.perf_counter() - t0) * 1000, 1),
        }
