"""HTTP API: POST /v1/match, GET /v1/health, GET /v1/openapi.json. The contract is openapi.json."""
from __future__ import annotations

import json
from pathlib import Path

from aiohttp import web

from .matcher import Matcher

OPENAPI = Path(__file__).with_name("openapi.json")
MAX_TEXT = 1000
MATCHER = web.AppKey("matcher", Matcher)


async def h_match(req: web.Request) -> web.Response:
    try:
        body = await req.json()
    except json.JSONDecodeError:
        return web.json_response({"error": "body must be JSON"}, status=400)
    text = body.get("text") if isinstance(body, dict) else None
    if not isinstance(text, str) or not text.strip() or len(text) > MAX_TEXT:
        return web.json_response({"error": f"text must be a non-empty string of at most {MAX_TEXT} characters"},
                                 status=400)
    return web.json_response(req.app[MATCHER].match(text))


async def h_health(req: web.Request) -> web.Response:
    m: Matcher = req.app[MATCHER]
    c = m.catalog
    return web.json_response({
        "status": "ok",
        "model": m.encoder.name,
        "thresholds": vars(m.thresholds),
        "catalog": {"sha": c.sha, "language": c.language, "files": c.files, "sentences": len(c.rows),
                    "intents": sorted(c.intent_slots)},
    })


async def h_openapi(_: web.Request) -> web.Response:
    return web.json_response(json.loads(OPENAPI.read_text(encoding="utf-8")))


def make_app(matcher: Matcher) -> web.Application:
    app = web.Application(client_max_size=64 * 1024)
    app[MATCHER] = matcher
    app.router.add_post("/v1/match", h_match)
    app.router.add_get("/v1/health", h_health)
    app.router.add_get("/v1/openapi.json", h_openapi)
    return app
