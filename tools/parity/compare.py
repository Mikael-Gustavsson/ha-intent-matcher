"""Compare the Rust catalog and slot scoring with the Python reference (hassil and rapidfuzz).

  python tools/parity/compare.py catalog --bin target/release/ha-intent-matcher --sentences DIR [--sentences DIR]
  python tools/parity/compare.py fixture --sentences examples/sentences/sv --testset examples/testset.yaml \
      --out tests/fixtures/partial_ratio.json

`catalog` builds the catalog the way the Python implementation (0.2) did: hassil.sample_intents expands every
template and hassil.recognize labels each sentence. It then compares it with `--dump-catalog` from the Rust
binary: every sentence in order, its intent and slot values, the slot surface forms, and the required slots.
Run it on your own sentence files before switching. Needs: pip install hassil rapidfuzz pyyaml.

`service` asks two running services (for example the Python 0.2 container and the Rust one) the same questions:
the test set, plus catalog sentences with speech-to-text-like damage. It compares intent, slot values, decision,
canonical sentence and score over HTTP, and optionally the events over Wyoming.

`fixture` writes partial_ratio scores from rapidfuzz for the Rust unit test.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import random
import re
import subprocess
import sys
from pathlib import Path

import yaml


def norm(text: str) -> str:
    return re.sub(r"\s+", " ", re.sub(r"[^\w\s-]", " ", text.lower())).strip()


def python_catalog(paths: list[Path]) -> dict:
    """The catalog of ha_intent_matcher 0.2 (catalog.py), as plain data."""
    from hassil import Intents, recognize
    from hassil.sample import sample_intents

    files: list[Path] = []
    for p in paths:
        files.extend(sorted(p.rglob("*.yaml")) if p.is_dir() else [p])
    raw = b"".join(f.read_bytes() for f in files)
    merged: dict = {"language": None, "intents": {}, "lists": {}, "expansion_rules": {}}
    for f in files:
        d = yaml.safe_load(f.read_text(encoding="utf-8")) or {}
        merged["language"] = merged["language"] or d.get("language")
        for name, intent in (d.get("intents") or {}).items():
            merged["intents"].setdefault(name, {"data": []})["data"].extend(intent.get("data", []))
        merged["lists"].update(d.get("lists") or {})
        merged["expansion_rules"].update(d.get("expansion_rules") or {})
    intents = Intents.from_dict(merged)
    rows, surface = [], {}
    for intent, text in sample_intents(intents):
        r = recognize(text, intents)
        entities = list(r.entities.values()) if r else []
        for e in entities:
            surface.setdefault(e.name, {})[norm(e.text)] = e.value
        rows.append({"text": text.strip(), "intent": intent, "slots": {e.name: e.value for e in entities}})
    intent_slots, required = {}, {}
    for row in rows:
        intent_slots.setdefault(row["intent"], set()).update(row["slots"])
        required[row["intent"]] = required.get(row["intent"], set(row["slots"])) & set(row["slots"])
    return {
        "sha": hashlib.sha256(raw).hexdigest()[:12],
        "language": merged["language"],
        "rows": rows,
        "surface": {k: [[s, v] for s, v in d.items()] for k, d in sorted(surface.items())},
        "intent_slots": {k: sorted(v) for k, v in sorted(intent_slots.items())},
        "required": {k: sorted(v) for k, v in sorted(required.items())},
    }


def compare_catalog(a: argparse.Namespace) -> int:
    py = python_catalog(a.sentences)
    args = [a.bin, "--dump-catalog"] + [x for p in a.sentences for x in ("--sentences", str(p))]
    rs = json.loads(subprocess.run(args, check=True, capture_output=True, text=True, encoding="utf-8").stdout)
    problems = []
    for key in ("sha", "language", "intent_slots", "required"):
        if py[key] != rs[key]:
            problems.append(f"{key}: python {py[key]!r} rust {rs[key]!r}")
    if py["surface"] != rs["surface"]:
        for slot in sorted(set(py["surface"]) | set(rs["surface"])):
            if py["surface"].get(slot) != rs["surface"].get(slot):
                problems.append(f"surface {slot}: python {py['surface'].get(slot)} rust {rs['surface'].get(slot)}")
    if len(py["rows"]) != len(rs["rows"]):
        problems.append(f"rows: python {len(py['rows'])} rust {len(rs['rows'])}")
    diffs = [(i, p, r) for i, (p, r) in enumerate(zip(py["rows"], rs["rows"])) if p != r]
    problems += [f"row {i}: python {p} rust {r}" for i, p, r in diffs[:20]]
    if len(diffs) > 20:
        problems.append(f"... {len(diffs) - 20} more rows differ")
    names = ", ".join(map(str, a.sentences))
    if problems:
        print(f"DIFFERENT {names}: {len(diffs)} of {len(py['rows'])} rows differ")
        print("\n".join("  " + p for p in problems))
        return 1
    n_slots = sum(len(v) for v in py["surface"].values())
    print(f"identical {names}: {len(py['rows'])} sentences, {len(py['intent_slots'])} intents, "
          f"{n_slots} slot surface forms, sha {py['sha']}")
    return 0


def mutate(text: str, rng: random.Random) -> str:
    """Speech-to-text-like damage: drop, double, swap or replace letters, split or merge words."""
    chars = list(text)
    for _ in range(rng.randint(0, 3)):
        if not chars:
            break
        i = rng.randrange(len(chars))
        op = rng.choice("drsxm")
        if op == "d":
            del chars[i]
        elif op == "r":
            chars[i] = rng.choice("aeiouyåäöbdgklmnrst ")
        elif op == "s" and i + 1 < len(chars):
            chars[i], chars[i + 1] = chars[i + 1], chars[i]
        elif op == "x":
            chars.insert(i, chars[i])
        elif op == "m" and chars[i] == " ":
            del chars[i]
    return "".join(chars)


def write_fixture(a: argparse.Namespace) -> int:
    from rapidfuzz import fuzz

    rng = random.Random(42)
    cat = python_catalog(a.sentences)
    forms = sorted({s for v in cat["surface"].values() for s, _ in v})
    texts = [norm(c["text"]) for c in yaml.safe_load(open(a.testset, encoding="utf-8"))]
    texts += [norm(r["text"]) for r in rng.sample(cat["rows"], min(300, len(cat["rows"])))]
    pairs = set()
    for t in texts:
        for f in forms:
            pairs.add((f, t))
            pairs.add((f, mutate(t, rng)))
        pairs.add((mutate(t, rng), t))
    alphabet = "abcdeåäö "
    for _ in range(3000):   # short random strings hit the equal-length and edge cases
        s1 = "".join(rng.choice(alphabet) for _ in range(rng.randint(0, 10)))
        s2 = "".join(rng.choice(alphabet) for _ in range(rng.randint(0, 14)))
        pairs.add((s1, s2))
    cases = [[s1, s2, fuzz.partial_ratio(s1, s2)] for s1, s2 in sorted(pairs)]
    Path(a.out).write_text(json.dumps(cases, ensure_ascii=False), encoding="utf-8")
    print(f"{len(cases)} cases -> {a.out}")
    return 0


def post(url: str, text: str) -> dict:
    import urllib.request

    r = urllib.request.Request(f"{url}/v1/match", json.dumps({"text": text}).encode(),
                               {"Content-Type": "application/json"})
    return json.load(urllib.request.urlopen(r))


# A reply ends with one of these; an intent ends it only outside intents-start ... intents-stop.
LAST = {"info", "not-recognized", "intents-stop"}


def wyoming(address: str, event_type: str, data: dict) -> list:
    """Send one event and read the reply events up to the last one of the reply."""
    import socket

    host, port = address.removeprefix("tcp://").rsplit(":", 1)
    with socket.create_connection((host, int(port)), timeout=10) as sock:
        body = json.dumps(data).encode()
        sock.sendall(json.dumps({"type": event_type, "data_length": len(body)}).encode() + b"\n" + body)
        f = sock.makefile("rb")
        events, multi = [], False
        while True:
            line = f.readline()
            if not line:
                break
            header = json.loads(line)
            ev = dict(header.get("data") or {})
            if header.get("data_length"):
                ev.update(json.loads(f.read(header["data_length"])))
            if header.get("payload_length"):
                f.read(header["payload_length"])
            events.append((header["type"], ev))
            multi = multi or header["type"] == "intents-start"
            if header["type"] in LAST or (header["type"] == "intent" and not multi):
                break
    return events


def compare_service(a: argparse.Namespace) -> int:
    rng = random.Random(7)
    cat = python_catalog(a.sentences)
    texts = [c["text"] for c in yaml.safe_load(open(a.testset, encoding="utf-8"))] if a.testset else []
    rows = rng.sample(cat["rows"], min(a.samples, len(cat["rows"])))
    texts += [mutate(r["text"], rng) for r in rows] + ["", "xq zv wk", "berätta ett skämt"]
    texts = [t for t in texts if t.strip()]
    keys = ("intent", "slots", "decision", "slot_unsure", "canonical")
    diffs, max_score = [], 0.0
    for t in texts:
        o, n = post(a.old, t), post(a.new, t)
        max_score = max(max_score, abs(o["score"] - n["score"]), abs(o["margin"] - n["margin"]))
        if any(o[k] != n[k] for k in keys):
            diffs.append((t, {k: o[k] for k in keys + ("score",)}, {k: n[k] for k in keys + ("score",)}))
    print(f"HTTP: {len(texts) - len(diffs)} of {len(texts)} questions give the same result, "
          f"largest score/margin difference {max_score:.4f}")
    for t, o, n in diffs[:20]:
        print(f"  {t!r}\n    old {o}\n    new {n}")
    bad = bool(diffs)
    if a.wyoming_old and a.wyoming_new:
        w_diffs = 0
        info = [wyoming(x, "describe", {}) for x in (a.wyoming_old, a.wyoming_new)]
        if [e[0] for e in info[0]] != [e[0] for e in info[1]]:
            print(f"  describe: old {info[0]} new {info[1]}")
            w_diffs += 1
        for t in texts + [" "]:
            o, n = (wyoming(x, "transcript", {"text": t, "language": cat["language"]}) for x in (a.wyoming_old, a.wyoming_new))
            if o != n:
                w_diffs += 1
                if w_diffs <= 10:
                    print(f"  {t!r}\n    old {o}\n    new {n}")
        print(f"Wyoming: {len(texts) + 1 - w_diffs} of {len(texts) + 1} transcripts give the same events")
        bad = bad or w_diffs > 0
    return 1 if bad else 0


def main() -> int:
    p = argparse.ArgumentParser(prog="compare.py")
    sub = p.add_subparsers(dest="cmd", required=True)
    c = sub.add_parser("catalog")
    c.add_argument("--bin", required=True)
    c.add_argument("--sentences", type=Path, action="append", required=True)
    s = sub.add_parser("service")
    s.add_argument("--old", required=True)
    s.add_argument("--new", required=True)
    s.add_argument("--sentences", type=Path, action="append", required=True)
    s.add_argument("--testset")
    s.add_argument("--samples", type=int, default=300, help="damaged catalog sentences to ask (default 300)")
    s.add_argument("--wyoming-old")
    s.add_argument("--wyoming-new")
    f = sub.add_parser("fixture")
    f.add_argument("--sentences", type=Path, action="append", required=True)
    f.add_argument("--testset", required=True)
    f.add_argument("--out", required=True)
    a = p.parse_args()
    return {"catalog": compare_catalog, "service": compare_service, "fixture": write_fixture}[a.cmd](a)


if __name__ == "__main__":
    sys.exit(main())
