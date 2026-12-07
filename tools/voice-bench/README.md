# voice-bench

A phone page for measuring a local voice chain, one step at a time:

```text
browser microphone ──WebSocket, 16 kHz PCM while you speak──▶ app.py ──▶ Wyoming STT (one or more)
                                                                     ──▶ ha-intent-matcher (optional)
                                                                     ──▶ Home Assistant /api/conversation/process
browser plays the reply ◀── WAV ◀──────────────────────────────────── ──▶ Wyoming TTS
```

Tap **Talk**, speak, tap **Stop**. The page shows the transcript, the matcher's decision and canonical sentence,
what was sent to Home Assistant and its reply, and the time for each step: STT after stop, matcher, Home
Assistant, TTS first audio, and stop → reply playing. Push-to-talk on purpose: it measures the server chain without
an end-of-speech timeout.

Every recording is saved as WAV and JSON. **Replay against all engines** sends a recording to every configured
STT engine (and the matcher), which is how engines are compared on real voices.

The reply policy (sure / raw text first / labelled guess / ask again, never "Did you mean …?") is described in
[`../../docs/architecture.md`](../../docs/architecture.md#client-policy).

## Run

Dependencies: `aiohttp` and `wyoming` (Debian 13: `apt install python3-aiohttp python3-wyoming`).

```bash
VB_STT="Whisper base=127.0.0.1:10301,Whisper tiny=127.0.0.1:10300" \
VB_TTS=127.0.0.1:10200 VB_HA_URL=http://homeassistant.local:8123 VB_HA_TOKEN_FILE=~/.ha-token \
VB_INTENT_URL=http://127.0.0.1:8090 VB_LANGUAGE=sv python3 tools/voice-bench/app.py
```

| Variable | Default | |
|---|---|---|
| `VB_STT` | `Whisper=127.0.0.1:10300` | `label=host:port`, comma separated; Wyoming ASR servers |
| `VB_TTS` | `127.0.0.1:10200` | Wyoming TTS server |
| `VB_HA_URL` | `http://homeassistant.local:8123` | |
| `VB_HA_TOKEN_FILE` | `$CREDENTIALS_DIRECTORY/ha-token` | long-lived access token (systemd `LoadCredential=`) |
| `VB_INTENT_URL` | empty (off) | ha-intent-matcher |
| `VB_LANGUAGE` | `sv` | sent to STT and Home Assistant; `sv` or `en` for the reply phrases |
| `VB_RECORDINGS` | `recordings` | WAV and JSON per recording |
| `VB_HOST`, `VB_PORT` | `127.0.0.1`, `8080` | |

**Browsers only give microphone access to secure pages.** Put a reverse proxy with TLS in front, for example
Caddy with its internal CA (`tls internal`) on the LAN; accept the certificate warning once on the phone. The
WebSocket must be proxied too (Caddy does this by default).

The page has no authentication and its "Send to Home Assistant" option executes what is said. Keep it on a
trusted network.

## Notes from use

* Streaming the microphone while speaking means the STT server already has the audio at "stop"; with
  `faster-whisper` the transcription still starts at the end, so "STT after stop" is the real cost.
* An AudioWorklet node must be stopped explicitly. Otherwise each new recording leaves the previous node running,
  and the server receives silence interleaved with speech (Whisper then hallucinates).
