"""python -m ha_intent_matcher --sentences custom_sentences/sv [--model e5-small] [--port 8090]"""
from __future__ import annotations

import argparse
from pathlib import Path

from aiohttp import web

from .catalog import Catalog
from .matcher import PRESETS, Matcher, SentenceTransformerEncoder, Thresholds
from .server import make_app


def main() -> None:
    p = argparse.ArgumentParser(prog="ha_intent_matcher", description=__doc__)
    p.add_argument("--sentences", type=Path, action="append", required=True,
                   help="custom sentence file or directory (repeatable), e.g. /config/custom_sentences/sv")
    p.add_argument("--model", default="e5-small",
                   help=f"preset ({', '.join(PRESETS)}) or a sentence-transformers model id")
    p.add_argument("--prefix", default=None, help="text prefix for the model (presets set their own)")
    p.add_argument("--sure", type=float, help="similarity for 'sure' (preset default)")
    p.add_argument("--margin", type=float, help="margin to the runner-up intent for 'sure' (preset default)")
    p.add_argument("--unsure", type=float, help="similarity for 'unsure'; below is 'none' (preset default)")
    p.add_argument("--cache-dir", type=Path, default=Path.home() / ".cache" / "ha-intent-matcher")
    p.add_argument("--threads", type=int, default=2,
                   help="CPU threads for the model; a short sentence gains nothing from more (default 2)")
    p.add_argument("--host", default="127.0.0.1")
    p.add_argument("--port", type=int, default=8090)
    a = p.parse_args()

    hf, prefix, th = PRESETS.get(a.model, (a.model, "", {"sure": 0.9, "margin": 0.0, "unsure": 0.8}))
    th = {k: v if getattr(a, k) is None else getattr(a, k) for k, v in th.items()}
    catalog = Catalog(a.sentences)
    print(f"catalog {catalog.sha}: {len(catalog.rows)} sentences, {len(catalog.intent_slots)} intents "
          f"({catalog.language}), model {hf}", flush=True)
    encoder = SentenceTransformerEncoder(hf, a.prefix if a.prefix is not None else prefix, a.threads)
    matcher = Matcher(catalog, encoder,
                      Thresholds(**th), a.cache_dir)
    web.run_app(make_app(matcher), host=a.host, port=a.port)


if __name__ == "__main__":
    main()
