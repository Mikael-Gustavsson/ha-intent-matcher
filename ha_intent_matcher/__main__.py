"""python -m ha_intent_matcher --sentences custom_sentences/sv [--model e5-small] [--port 8090] [--wyoming tcp://0.0.0.0:10500]"""
from __future__ import annotations

import argparse
import asyncio
import logging
from pathlib import Path

from aiohttp import web

from .catalog import Catalog
from .matcher import PRESETS, Matcher, SentenceTransformerEncoder, Thresholds
from .server import make_app


async def run(matcher: Matcher, a: argparse.Namespace) -> None:
    runner = web.AppRunner(make_app(matcher))
    await runner.setup()
    await web.TCPSite(runner, a.host, a.port).start()
    print(f"HTTP on http://{a.host}:{a.port}", flush=True)
    if a.wyoming:
        from .wyoming_server import phrases_for, serve   # needs the wyoming package

        phrases = dict(phrases_for(matcher.catalog.language))
        phrases.update({k: v for k, v in (("again", a.say_again), ("rephrase", a.rephrase)) if v})
        await serve(matcher, a.wyoming, phrases, a.guess_intent)
        print(f"Wyoming on {a.wyoming}" + (f", guess intent {a.guess_intent}" if a.guess_intent else ""), flush=True)
    try:
        await asyncio.Event().wait()
    finally:
        await runner.cleanup()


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
    p.add_argument("--host", default="127.0.0.1", help="HTTP API address (default 127.0.0.1)")
    p.add_argument("--port", type=int, default=8090, help="HTTP API port (default 8090)")
    p.add_argument("--wyoming", metavar="URI", help="also serve Wyoming intents, e.g. tcp://0.0.0.0:10500")
    p.add_argument("--guess-intent", metavar="NAME",
                   help="intent that speaks 'I understood that as: {sentence}' before an unsure answer (Wyoming)")
    p.add_argument("--say-again", metavar="TEXT", help="reply when a name or room was guessed (Wyoming)")
    p.add_argument("--rephrase", metavar="TEXT", help="reply when nothing matched (Wyoming)")
    a = p.parse_args()
    logging.basicConfig(level=logging.INFO, format="%(name)s %(message)s")

    hf, prefix, th = PRESETS.get(a.model, (a.model, "", {"sure": 0.9, "margin": 0.0, "unsure": 0.8}))
    th = {k: v if getattr(a, k) is None else getattr(a, k) for k, v in th.items()}
    catalog = Catalog(a.sentences)
    print(f"catalog {catalog.sha}: {len(catalog.rows)} sentences, {len(catalog.intent_slots)} intents "
          f"({catalog.language}), model {hf}", flush=True)
    encoder = SentenceTransformerEncoder(hf, a.prefix if a.prefix is not None else prefix, a.threads)
    matcher = Matcher(catalog, encoder, Thresholds(**th), a.cache_dir)
    try:
        asyncio.run(run(matcher, a))
    except KeyboardInterrupt:
        pass


if __name__ == "__main__":
    main()
