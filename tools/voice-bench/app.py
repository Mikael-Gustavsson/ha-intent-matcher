#!/usr/bin/env python3
"""voice-bench: a phone page that measures a local voice chain step by step.

  browser mic --(WebSocket, 16 kHz PCM while you speak)--> Wyoming STT --> ha-intent-matcher (optional)
    --> Home Assistant conversation API --> Wyoming TTS --> played back in the browser

Every recording is saved (WAV + JSON) and can be replayed against all STT engines. Configuration via environment
variables, see README.md. Runtime dependencies: aiohttp and wyoming (Debian: python3-aiohttp python3-wyoming).
"""
import asyncio, io, json, os, time, wave
from datetime import datetime
from pathlib import Path

import aiohttp
from aiohttp import web
from wyoming.asr import Transcribe, Transcript
from wyoming.audio import AudioChunk, AudioStart, AudioStop
from wyoming.client import AsyncTcpClient
from wyoming.tts import Synthesize


def hostport(s):
    host, port = s.rsplit(":", 1)
    return host, int(port)


ENV = os.environ.get
STT = {label.strip(): hostport(addr) for label, addr in
       (item.split("=", 1) for item in ENV("VB_STT", "Whisper=127.0.0.1:10300").split(","))}
TTS = hostport(ENV("VB_TTS", "127.0.0.1:10200"))
HA_URL = ENV("VB_HA_URL", "http://homeassistant.local:8123").rstrip("/")
HA_TOKEN = Path(ENV("VB_HA_TOKEN_FILE") or Path(ENV("CREDENTIALS_DIRECTORY", ".")) / "ha-token")
INTENT_URL = ENV("VB_INTENT_URL", "").rstrip("/")
LANG = ENV("VB_LANGUAGE", "sv")
REC = Path(ENV("VB_RECORDINGS", "recordings"))
STATIC = Path(__file__).parent / "static"
RATE, WIDTH, CH = 16000, 2, 1
CHUNK = 3200  # 100 ms, for replays

# What the chain says when it guesses or gives up. No questions: replies to follow-up questions are not supported,
# and a question invites a yes/no.
PHRASES = {
    "sv": {"guess": "Jag uppfattade det som: {}. ", "again": "Det uppfattade jag inte, eller så kan jag inte svara "
           "på det. Försök gärna säga det på ett annat sätt.", "slot": "Jag uppfattade inte riktigt vem eller vad "
           "frågan gällde. Säg den gärna igen."},
    "en": {"guess": "I understood that as: {}. ", "again": "I did not catch that, or I cannot answer it. Please try "
           "saying it another way.", "slot": "I did not catch who or what the question was about. Please say it again."},
}[LANG]


def ms(t0):
    return round((time.perf_counter() - t0) * 1000)


class Stt:
    """One transcription: opened at start, fed while the user speaks."""

    def __init__(self, engine):
        self.addr = STT[engine]

    async def open(self):
        self.c = AsyncTcpClient(*self.addr)
        await self.c.connect()
        await self.c.write_event(Transcribe(language=LANG).event())
        await self.c.write_event(AudioStart(rate=RATE, width=WIDTH, channels=CH).event())

    async def feed(self, pcm):
        await self.c.write_event(AudioChunk(rate=RATE, width=WIDTH, channels=CH, audio=pcm).event())

    async def finish(self):
        """End the audio and wait for the text. Returns (text, ms after stop, number of partial transcripts)."""
        t0 = time.perf_counter()
        await self.c.write_event(AudioStop().event())
        partial = 0
        try:
            while True:
                ev = await asyncio.wait_for(self.c.read_event(), timeout=60)
                if ev is None:
                    raise RuntimeError("STT closed the connection")
                if Transcript.is_type(ev.type):
                    return Transcript.from_event(ev).text.strip(), ms(t0), partial
                if ev.type == "transcript-chunk":
                    partial += 1
        finally:
            await self.c.disconnect()


async def ha_process(session, text):
    t0 = time.perf_counter()
    async with session.post(f"{HA_URL}/api/conversation/process", json={"text": text, "language": LANG},
                            headers={"Authorization": f"Bearer {HA_TOKEN.read_text().strip()}"}) as r:
        r.raise_for_status()
        d = await r.json()
    resp = d.get("response", {})
    return resp.get("speech", {}).get("plain", {}).get("speech", ""), resp.get("response_type", ""), ms(t0)


async def intent_match(session, text):
    async with session.post(f"{INTENT_URL}/v1/match", json={"text": text}) as r:
        r.raise_for_status()
        return await r.json()


async def decide(session, text, m, res):
    """What is sent to Home Assistant. Returns (reply, route, text sent).

    sure   -> the canonical sentence, which Home Assistant's own template recognises exactly
    unsure -> the raw text first (Home Assistant's built-in sentences, e.g. the time); if not understood, the most
              likely reading, and the reply says what was understood. If a required slot was guessed, ask again
              instead: a wrong name is worse than a new question. Only for questions; commands need "sure".
    none   -> the raw text; if not understood, ask for a rephrase
    no matcher -> the raw text
    """
    if m and m["decision"] == "sure":
        say, res["ha_type"], res["t_ha"] = await ha_process(session, m["canonical"])
        return say, "sure", m["canonical"]
    say, res["ha_type"], res["t_ha"] = await ha_process(session, text)
    if not m or res["ha_type"] != "error":
        return say, "raw" if m else "no matcher", text
    if m["decision"] == "unsure" and m["slot_unsure"]:
        return PHRASES["slot"], "slot guessed", text
    if m["decision"] == "unsure":
        say, res["ha_type"], t_ha = await ha_process(session, m["canonical"])
        res["t_ha"] += t_ha
        return PHRASES["guess"].format(m["canonical"]) + say, "guess", m["canonical"]
    return PHRASES["again"], "none", text


async def tts(text):
    t0 = time.perf_counter()
    c = AsyncTcpClient(*TTS)
    await c.connect()
    await c.write_event(Synthesize(text=text).event())
    buf, first, fmt = io.BytesIO(), None, None
    try:
        while True:
            ev = await asyncio.wait_for(c.read_event(), timeout=60)
            if ev is None or AudioStop.is_type(ev.type):
                break
            if AudioChunk.is_type(ev.type):
                ch = AudioChunk.from_event(ev)
                fmt = (ch.rate, ch.width, ch.channels)
                if first is None:
                    first = ms(t0)
                buf.write(ch.audio)
    finally:
        await c.disconnect()
    out = io.BytesIO()
    with wave.open(out, "wb") as w:
        w.setframerate(fmt[0]); w.setsampwidth(fmt[1]); w.setnchannels(fmt[2])
        w.writeframes(buf.getvalue())
    return out.getvalue(), first, ms(t0)


def save_wav(path, pcm):
    with wave.open(str(path), "wb") as w:
        w.setframerate(RATE); w.setsampwidth(WIDTH); w.setnchannels(CH)
        w.writeframes(pcm)


async def ws_handler(req):
    """Protocol: {"type":"start","engine":..,"intent":bool,"ha":bool} -> binary PCM frames -> {"type":"stop"}."""
    ws = web.WebSocketResponse(max_msg_size=0)
    await ws.prepare(req)
    stt, pcm, opts = None, bytearray(), {}
    async for msg in ws:
        try:
            if msg.type == aiohttp.WSMsgType.BINARY and stt:
                pcm += msg.data
                await stt.feed(msg.data)
            elif msg.type == aiohttp.WSMsgType.TEXT:
                m = json.loads(msg.data)
                if m["type"] == "start":
                    opts, pcm = m, bytearray()
                    stt = Stt(m["engine"])
                    await stt.open()
                    await ws.send_json({"type": "ready"})
                elif m["type"] == "stop" and stt:
                    res = await run_chain(req.app, stt, bytes(pcm), opts)
                    stt = None
                    await ws.send_json({"type": "result", **res})
        except Exception as e:  # a bench tool: show the error on the page
            stt = None
            await ws.send_json({"type": "error", "error": f"{type(e).__name__}: {e}"})
    return ws


async def run_chain(app, stt, pcm, opts):
    text, t_stt, partial = await stt.finish()
    rid = datetime.now().strftime("%Y%m%d-%H%M%S")
    res = {"id": rid, "engine": opts["engine"], "text": text, "audio_s": round(len(pcm) / (RATE * WIDTH), 2),
           "t_stt": t_stt, "partials": partial}
    say = text
    if text and INTENT_URL and opts.get("intent"):
        t0 = time.perf_counter()
        res["intent"] = await intent_match(app["http"], text)
        res["t_intent"] = ms(t0)
    if opts.get("ha") and text:
        say, res["route"], res["sent"] = await decide(app["http"], text, res.get("intent"), res)
        res["speech"] = say
    if say:
        wav, res["t_tts_first"], res["t_tts"] = await tts(say)
        (REC / f"{rid}-reply.wav").write_bytes(wav)
        res["reply_url"] = f"/rec/{rid}-reply.wav"
    save_wav(REC / f"{rid}.wav", pcm)
    (REC / f"{rid}.json").write_text(json.dumps(res, ensure_ascii=False), encoding="utf-8")
    return res


async def replay(req):
    """Run a saved recording against every STT engine (audio sent as fast as possible), and the matcher."""
    rid = req.match_info["rid"]
    if not rid.replace("-", "").isalnum():
        raise web.HTTPBadRequest()
    with wave.open(str(REC / f"{rid}.wav"), "rb") as w:
        pcm = w.readframes(w.getnframes())
    out = []
    for name in STT:
        try:
            s = Stt(name)
            await s.open()
            for i in range(0, len(pcm), CHUNK):
                await s.feed(pcm[i:i + CHUNK])
            text, t, _ = await s.finish()
            row = {"engine": name, "text": text, "t_stt": t}
            if text and INTENT_URL:
                m = await intent_match(req.app["http"], text)
                row["intent"] = {k: m[k] for k in ("intent", "decision", "score", "canonical")}
            out.append(row)
        except Exception as e:
            out.append({"engine": name, "error": str(e)})
    (REC / f"{rid}-replay.json").write_text(json.dumps(out, ensure_ascii=False), encoding="utf-8")
    return web.json_response(out)


async def config(_):
    return web.json_response({"stt": list(STT), "intent": bool(INTENT_URL), "language": LANG})


async def index(_):
    return web.FileResponse(STATIC / "index.html")


async def on_startup(app):
    app["http"] = aiohttp.ClientSession(timeout=aiohttp.ClientTimeout(total=30))


async def on_cleanup(app):
    await app["http"].close()


def main():
    REC.mkdir(parents=True, exist_ok=True)
    app = web.Application()
    app.on_startup.append(on_startup)
    app.on_cleanup.append(on_cleanup)
    app.router.add_get("/", index)
    app.router.add_get("/ws", ws_handler)
    app.router.add_get("/api/config", config)
    app.router.add_post("/api/replay/{rid}", replay)
    app.router.add_static("/rec/", REC)
    web.run_app(app, host=ENV("VB_HOST", "127.0.0.1"), port=int(ENV("VB_PORT", "8080")))


if __name__ == "__main__":
    main()
