"""Evaluate a running service against a labelled test set, and search thresholds.

  python tools/eval.py --testset examples/testset.yaml [--url http://127.0.0.1:8090] [--details]

Needs only pyyaml (Debian: python3-yaml).

Test set: a YAML list of {text, intent, slots?}; intent null means outside the catalog. Outcomes, following the
recommended client policy (docs/architecture.md):
  sure right   right intent and slot values, decision "sure": answered directly
  sure wrong   wrong answer with "sure", or an out-of-catalog question with "sure": the worst outcome
  guess right  "unsure": the most likely reading is answered (with "I understood it as ..."), and it was right
  guess wrong  as above but wrong, or an out-of-catalog question (the client's fallback to Home Assistant's
               own sentences, e.g. the time, happens before the guess and is not visible here)
  ask again    "none", or "unsure" with a guessed required slot
"""
from __future__ import annotations

import argparse
import json
import urllib.request

import yaml


def post(url: str, text: str) -> dict:
    r = urllib.request.Request(f"{url}/v1/match", json.dumps({"text": text}).encode(),
                               {"Content-Type": "application/json"})
    return json.load(urllib.request.urlopen(r))


def correct(case: dict, m: dict) -> bool:
    return (case["intent"] is not None and m["intent"] == case["intent"]
            and all(m["slots"].get(k) == v for k, v in (case.get("slots") or {}).items()))


def outcome(case: dict, m: dict, th: dict) -> str:
    d = "sure" if m["score"] >= th["sure"] and m["margin"] >= th["margin"] else \
        "unsure" if m["score"] >= th["unsure"] else "none"
    if d == "sure" and m["slot_unsure"]:
        d = "unsure"
    if d == "none" or (d == "unsure" and m["slot_unsure"]):
        return "ask again"
    ok = correct(case, m)
    return ("sure " if d == "sure" else "guess ") + ("right" if ok else "wrong")


def tally(res, th) -> dict:
    t = dict.fromkeys(["sure right", "sure wrong", "guess right", "guess wrong", "ask again"], 0)
    for case, m in res:
        t[outcome(case, m, th)] += 1
    return t


def main() -> None:
    p = argparse.ArgumentParser(prog="ha_intent_matcher.eval")
    p.add_argument("--testset", required=True)
    p.add_argument("--url", default="http://127.0.0.1:8090")
    p.add_argument("--details", action="store_true")
    a = p.parse_args()

    cases = yaml.safe_load(open(a.testset, encoding="utf-8"))
    health = json.load(urllib.request.urlopen(f"{a.url}/v1/health"))
    th = health["thresholds"]
    res = [(c, post(a.url, c["text"])) for c in cases]
    inside = sum(1 for c in cases if c["intent"])
    top1 = sum(correct(c, m) for c, m in res if c["intent"])
    ms = sorted(m["ms"] for _, m in res)
    print(f"{health['model']}: {len(cases)} cases ({inside} in catalog), catalog {health['catalog']['sentences']} "
          f"sentences\n  top-1 {top1}/{inside}, median {ms[len(ms) // 2]} ms, thresholds {th}\n  {tally(res, th)}")
    if a.details:
        for c, m in res:
            o = outcome(c, m, th)
            flag = "✘" if o in ("sure wrong", "guess wrong") else "✔"
            print(f"  {flag} {o:11} {m['score']:.3f} {m['margin']:+.3f} {c['text']!r} -> {m['intent']} "
                  f"{m['slots'] or ''}{'' if correct(c, m) or not c['intent'] else '  (expected ' + c['intent'] + ')'}")
    grid = []
    for s in sorted({round(m["score"], 2) for _, m in res}):
        for mg in (0.0, 0.02, 0.04):
            t = tally(res, {"sure": s, "margin": mg, "unsure": th["unsure"]})
            grid.append((t["sure wrong"], -t["sure right"], s, mg, t))
    print("  best 'sure' thresholds (fewest sure wrong, then most sure right):")
    for wrong, _, s, mg, t in sorted(grid)[:5]:
        print(f"    sure>={s:.2f} margin>={mg:.2f}: sure right {t['sure right']}, sure wrong {wrong}")


if __name__ == "__main__":
    main()
