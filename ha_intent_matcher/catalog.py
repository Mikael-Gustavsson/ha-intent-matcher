"""The catalog: every sentence that a set of Home Assistant custom sentence files can express.

Each sentence is expanded with hassil and labelled with its intent and slot values, so a nearest neighbour gives
both. The surface forms of each slot value ("gästrummet", "i morgon") are collected for the lexical slot check.
"""
from __future__ import annotations

import hashlib
import re
from dataclasses import dataclass
from pathlib import Path

import yaml
from hassil import Intents, recognize
from hassil.sample import sample_intents


def norm(text: str) -> str:
    """Lower case, punctuation removed, single spaces. Used for matching and for the slot check."""
    return re.sub(r"\s+", " ", re.sub(r"[^\w\s-]", " ", text.lower())).strip()


def sentence_files(paths: list[Path]) -> list[Path]:
    """Expand directories to the YAML files below them, in a stable order."""
    out: list[Path] = []
    for p in paths:
        p = Path(p)
        out.extend(sorted(p.rglob("*.yaml")) if p.is_dir() else [p])
    if not out:
        raise FileNotFoundError(f"no sentence files in {', '.join(map(str, paths))}")
    return out


def merge(docs: list[dict]) -> dict:
    """Merge custom sentence files the way Home Assistant does: intents' data lists are concatenated."""
    merged: dict = {"language": None, "intents": {}, "lists": {}, "expansion_rules": {}}
    for d in docs:
        merged["language"] = merged["language"] or d.get("language")
        for name, intent in (d.get("intents") or {}).items():
            merged["intents"].setdefault(name, {"data": []})["data"].extend(intent.get("data", []))
        merged["lists"].update(d.get("lists") or {})
        merged["expansion_rules"].update(d.get("expansion_rules") or {})
    return merged


@dataclass(frozen=True)
class Row:
    text: str
    intent: str
    slots: dict


class Catalog:
    def __init__(self, paths: list[Path]):
        files = sentence_files(paths)
        raw = b"".join(f.read_bytes() for f in files)
        self.sha = hashlib.sha256(raw).hexdigest()[:12]
        self.files = [str(f) for f in files]
        doc = merge([yaml.safe_load(f.read_text(encoding="utf-8")) or {} for f in files])
        self.language = doc["language"]
        intents = Intents.from_dict(doc)
        self.rows: list[Row] = []
        self.surface: dict[str, dict[str, str]] = {}   # slot -> {surface form: value}
        for intent, text in sample_intents(intents):
            r = recognize(text, intents)
            entities = list(r.entities.values()) if r else []
            for e in entities:
                self.surface.setdefault(e.name, {})[norm(e.text)] = e.value
            self.rows.append(Row(text.strip(), intent, {e.name: e.value for e in entities}))
        # Slots an intent can have, and the slots every one of its sentences has (required).
        self.intent_slots: dict[str, set[str]] = {}
        self.required: dict[str, set[str]] = {}
        for row in self.rows:
            self.intent_slots.setdefault(row.intent, set()).update(row.slots)
            self.required[row.intent] = self.required.get(row.intent, set(row.slots)) & set(row.slots)
