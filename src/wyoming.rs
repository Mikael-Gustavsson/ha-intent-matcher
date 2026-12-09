//! Wyoming intent service, so Home Assistant's Assist pipeline can use the matcher as a conversation agent.
//!
//! Home Assistant sends `transcript` (the text) and handles the answer itself:
//!
//! * `intent` (name and slot values): Home Assistant runs the intent, for example your `intent_script`, and
//!   speaks its reply. The matcher never sees a token and never calls Home Assistant.
//! * `intents-start`, `intent`, `intent`, `intents-stop` for an unsure match when a guess intent is configured:
//!   the first intent speaks "I understood that as: <sentence>", the second answers.
//! * `not-recognized` with a phrase to speak: ask the user to say it again, or to rephrase.
//!
//! Events are a JSON line, then `data_length` bytes of JSON data, then `payload_length` bytes of payload.
use std::sync::Arc;

use anyhow::{Result, anyhow};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

use crate::http::MAX_TEXT;
use crate::matcher::{Current, Matcher};

const URL: &str = "https://github.com/Mikael-Gustavsson/ha-intent-matcher";
const PROTOCOL_VERSION: &str = "1.12.0";
pub const GUESS_SLOT: &str = "sentence";

#[derive(Debug, Clone, PartialEq)]
pub struct Phrases {
    pub again: String,
    pub rephrase: String,
}

pub fn phrases_for(language: Option<&str>) -> Phrases {
    let lang = language.unwrap_or("en").split('-').next().unwrap_or("").to_lowercase();
    let (again, rephrase) = match lang.as_str() {
        "sv" => (
            "Jag uppfattade inte det. Säg det igen.",
            "Det förstod jag inte. Fråga på ett annat sätt.",
        ),
        _ => (
            "I didn't catch that. Please say it again.",
            "I didn't understand. Please ask another way.",
        ),
    };
    Phrases {
        again: again.into(),
        rephrase: rephrase.into(),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub kind: String,
    pub data: Map<String, Value>,
}

impl Event {
    fn new(kind: &str, data: Value) -> Self {
        Self {
            kind: kind.into(),
            data: data.as_object().cloned().unwrap_or_default(),
        }
    }
}

fn intent(name: &str, slots: &Map<String, Value>) -> Event {
    let mut data = json!({"name": name});
    if !slots.is_empty() {
        data["entities"] = slots.iter().map(|(k, v)| json!({"name": k, "value": v})).collect();
    }
    Event::new("intent", data)
}

/// The events that answer one match, following the client policy in docs/architecture.md.
pub fn respond(result: &Value, phrases: &Phrases, guess_intent: Option<&str>) -> Vec<Event> {
    let decision = result["decision"].as_str().unwrap_or("none");
    let empty = Map::new();
    let answer = intent(
        result["intent"].as_str().unwrap_or(""),
        result["slots"].as_object().unwrap_or(&empty),
    );
    if decision == "sure" {
        return vec![answer];
    }
    if decision == "unsure" && result["slot_unsure"] != true {
        let Some(guess) = guess_intent else {
            return vec![answer];
        };
        let mut slot = Map::new();
        slot.insert(GUESS_SLOT.into(), result["canonical"].clone());
        return vec![
            Event::new("intents-start", json!({})),
            intent(guess, &slot),
            answer,
            Event::new("intents-stop", json!({})),
        ];
    }
    let text = if decision == "unsure" {
        &phrases.again
    } else {
        &phrases.rephrase
    };
    vec![Event::new("not-recognized", json!({"text": text}))]
}

pub fn info(m: &Matcher) -> Event {
    let model = m.encoder.name();
    Event::new(
        "info",
        json!({
            "asr": [], "tts": [], "handle": [], "wake": [], "mic": [], "snd": [],
            "intent": [{
                "name": "ha-intent-matcher", "attribution": {"name": "ha-intent-matcher", "url": URL}, "installed": true,
                "description": "Meaning-based matching against Home Assistant custom sentences",
                "version": env!("CARGO_PKG_VERSION"),
                "models": [{
                    "name": model, "attribution": {"name": model, "url": format!("https://huggingface.co/{model}")},
                    "installed": true, "description": null, "version": null,
                    "languages": m.catalog.language.iter().collect::<Vec<_>>(),
                }],
            }],
        }),
    )
}

pub async fn read_event<R: tokio::io::AsyncBufRead + Unpin>(r: &mut R) -> Result<Option<Event>> {
    let mut line = String::new();
    if r.read_line(&mut line).await? == 0 {
        return Ok(None);
    }
    let mut header: Map<String, Value> = serde_json::from_str(&line).map_err(|e| anyhow!("bad event header: {e}"))?;
    let mut data = match header.remove("data") {
        Some(Value::Object(d)) => d,
        _ => Map::new(),
    };
    if let Some(n) = header.get("data_length").and_then(Value::as_u64).filter(|&n| n > 0) {
        let mut buf = vec![0; n as usize];
        r.read_exact(&mut buf).await?;
        if let Value::Object(extra) = serde_json::from_slice(&buf)? {
            data.extend(extra);
        }
    }
    if let Some(n) = header.get("payload_length").and_then(Value::as_u64).filter(|&n| n > 0) {
        tokio::io::copy(&mut r.take(n), &mut tokio::io::sink()).await?;
    }
    let kind = header
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("event without type"))?;
    Ok(Some(Event {
        kind: kind.into(),
        data,
    }))
}

pub async fn write_event<W: tokio::io::AsyncWrite + Unpin>(w: &mut W, e: &Event) -> Result<()> {
    let mut header = json!({"type": e.kind, "version": PROTOCOL_VERSION});
    let data = if e.data.is_empty() {
        None
    } else {
        Some(serde_json::to_vec(&e.data)?)
    };
    if let Some(d) = &data {
        header["data_length"] = d.len().into();
    }
    let mut buf = serde_json::to_vec(&header)?;
    buf.push(b'\n');
    buf.extend(data.unwrap_or_default());
    w.write_all(&buf).await?;
    w.flush().await?;
    Ok(())
}

#[derive(Clone)]
pub struct Service {
    pub matcher: Arc<Current>,
    pub phrases: Phrases,
    pub guess_intent: Option<String>,
}

impl Service {
    async fn handle(&self, stream: TcpStream) -> Result<()> {
        let (r, mut w) = stream.into_split();
        let mut r = BufReader::new(r);
        while let Some(event) = read_event(&mut r).await? {
            match event.kind.as_str() {
                "describe" => write_event(&mut w, &info(&self.matcher.get())).await?,
                "transcript" => {
                    let text: String = event
                        .data
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .chars()
                        .take(MAX_TEXT)
                        .collect();
                    if text.is_empty() {
                        write_event(
                            &mut w,
                            &Event::new("not-recognized", json!({"text": self.phrases.rephrase})),
                        )
                        .await?;
                        continue;
                    }
                    let m = self.matcher.get();
                    let result = tokio::task::spawn_blocking(move || m.match_text(&text)).await??;
                    println!(
                        "wyoming {} {} {:.3}{}",
                        result["decision"].as_str().unwrap_or(""),
                        result["intent"].as_str().unwrap_or(""),
                        result["score"].as_f64().unwrap_or(0.0),
                        if result["slot_unsure"] == true {
                            " (slot guessed)"
                        } else {
                            ""
                        }
                    );
                    for e in respond(&result, &self.phrases, self.guess_intent.as_deref()) {
                        write_event(&mut w, &e).await?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Accept connections until the listener fails.
    pub async fn serve(self, listener: TcpListener) -> Result<()> {
        loop {
            let (stream, _) = listener.accept().await?;
            let svc = self.clone();
            tokio::spawn(async move {
                if let Err(e) = svc.handle(stream).await {
                    eprintln!("wyoming: {e}");
                }
            });
        }
    }
}

const ZEROCONF_TYPE: &str = "_wyoming._tcp.local.";

/// Announce the Wyoming service over mDNS as `_wyoming._tcp`, which Home Assistant's Wyoming integration discovers
/// and offers to add. With a wildcard address each interface announces its own addresses. Keep the daemon while
/// serving; shutting it down tells the network that the service is gone.
pub fn announce(name: &str, address: &str) -> Result<mdns_sd::ServiceDaemon> {
    let addr: std::net::SocketAddr = address
        .parse()
        .map_err(|_| anyhow!("--zeroconf needs an IP address in --wyoming, not {address}"))?;
    let host = host_name();
    let ips: Vec<std::net::IpAddr> = if addr.ip().is_unspecified() {
        vec![]
    } else {
        vec![addr.ip()]
    };
    let no_txt: &[(&str, &str)] = &[];
    let mut info = mdns_sd::ServiceInfo::new(
        ZEROCONF_TYPE,
        name,
        &format!("{host}.local."),
        &ips[..],
        addr.port(),
        no_txt,
    )?;
    if ips.is_empty() {
        info = info.enable_addr_auto();
    }
    let daemon = mdns_sd::ServiceDaemon::new()?;
    daemon.register(info)?;
    Ok(daemon)
}

/// This machine's or container's host name.
pub fn host_name() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .map(|h| h.trim().to_string())
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "ha-intent-matcher".into())
}

/// `tcp://host:port` -> `host:port`.
pub fn tcp_address(uri: &str) -> Result<String> {
    uri.strip_prefix("tcp://")
        .map(str::to_string)
        .ok_or_else(|| anyhow!("only tcp://host:port is supported: {uri}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::matcher::tests::matcher;

    fn result(decision: &str, slot_unsure: bool) -> Value {
        json!({"intent": "Element", "slots": {"rum": "kontor"}, "canonical": "är elementet i kontoret på",
               "decision": decision, "slot_unsure": slot_unsure, "score": 0.9})
    }

    fn sv() -> Phrases {
        phrases_for(Some("sv"))
    }

    #[test]
    fn sure_is_one_intent_with_slots() {
        let events = respond(&result("sure", false), &sv(), Some("Guess"));
        assert_eq!(
            events,
            vec![Event::new(
                "intent",
                json!({"name": "Element", "entities": [{"name": "rum", "value": "kontor"}]})
            )]
        );
    }

    #[test]
    fn unsure_is_label_then_answer() {
        let events = respond(&result("unsure", false), &sv(), Some("Guess"));
        let kinds: Vec<&str> = events.iter().map(|e| e.kind.as_str()).collect();
        assert_eq!(kinds, ["intents-start", "intent", "intent", "intents-stop"]);
        assert_eq!(events[1].data["name"], "Guess");
        assert_eq!(
            events[1].data["entities"][0],
            json!({"name": GUESS_SLOT, "value": "är elementet i kontoret på"})
        );
        assert_eq!(events[2].data["name"], "Element");
    }

    #[test]
    fn unsure_without_guess_intent_is_the_answer() {
        let events = respond(&result("unsure", false), &sv(), None);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].data["name"], "Element");
    }

    #[test]
    fn guessed_slot_and_none_are_not_recognized() {
        let again = respond(&result("unsure", true), &sv(), Some("Guess"));
        let none = respond(&result("none", false), &sv(), Some("Guess"));
        assert_eq!(again[0].data["text"], sv().again);
        assert_eq!(none[0].data["text"], sv().rephrase);
    }

    #[test]
    fn phrases_fall_back_to_english() {
        assert_eq!(phrases_for(Some("sv-SE")), sv());
        assert_eq!(phrases_for(Some("xx")), phrases_for(Some("en")));
    }

    async fn ask(event: Event) -> Event {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let svc = Service {
            matcher: Arc::new(Current::new(matcher())),
            phrases: sv(),
            guess_intent: Some("Guess".into()),
        };
        tokio::spawn(svc.serve(listener));
        let stream = TcpStream::connect(addr).await.unwrap();
        let (r, mut w) = stream.into_split();
        write_event(&mut w, &event).await.unwrap();
        let mut r = BufReader::new(r);
        tokio::time::timeout(std::time::Duration::from_secs(5), read_event(&mut r))
            .await
            .unwrap()
            .unwrap()
            .unwrap()
    }

    #[test]
    fn announce_needs_an_ip_address() {
        let Err(e) = announce("x", "localhost:10500") else {
            panic!("accepted a host name")
        };
        assert!(e.to_string().contains("IP address"), "{e}");
    }

    /// Needs multicast on the host's interfaces (not in a container without host networking), hence ignored.
    #[test]
    #[ignore]
    fn announce_is_discovered() {
        let daemon = announce("him-test", "0.0.0.0:10599").unwrap();
        let browser = mdns_sd::ServiceDaemon::new().unwrap();
        let events = browser.browse(ZEROCONF_TYPE).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let found = loop {
            match events.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now())) {
                Ok(mdns_sd::ServiceEvent::ServiceResolved(s)) if s.get_fullname().starts_with("him-test.") => break s,
                Ok(_) => continue,
                Err(e) => panic!("not discovered: {e}"),
            }
        };
        assert_eq!(found.get_port(), 10599);
        assert!(!found.get_addresses().is_empty());
        let _ = (browser.shutdown(), daemon.shutdown());
    }

    #[tokio::test]
    async fn describe() {
        let info = ask(Event::new("describe", json!({}))).await;
        assert_eq!(info.kind, "info");
        assert_eq!(info.data["intent"][0]["models"][0]["languages"], json!(["sv"]));
    }

    #[tokio::test]
    async fn transcript() {
        let e = ask(Event::new(
            "transcript",
            json!({"text": "är elementet i kontoret på", "language": "sv"}),
        ))
        .await;
        assert_eq!(e.kind, "intent");
        assert_eq!(
            (e.data["name"].as_str(), e.data["entities"][0]["value"].as_str()),
            (Some("Element"), Some("kontor"))
        );
    }

    #[tokio::test]
    async fn empty_transcript() {
        let e = ask(Event::new("transcript", json!({"text": " "}))).await;
        assert_eq!(
            (e.kind.as_str(), e.data["text"].as_str()),
            ("not-recognized", Some(sv().rephrase.as_str()))
        );
    }
}
