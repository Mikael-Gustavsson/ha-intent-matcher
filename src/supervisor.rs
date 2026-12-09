//! Running as a Home Assistant OS app: options from Supervisor's `/data/options.json`, and the Wyoming service
//! announced to Home Assistant through Supervisor's discovery API (docs/ha-app.md).

use anyhow::{Context, Result, bail};
use serde_json::Value;

/// Where Supervisor writes the app's options.
pub const OPTIONS: &str = "/data/options.json";
/// Where Supervisor mounts Home Assistant's configuration (`map: homeassistant_config`).
const HA_CONFIG: &str = "/homeassistant";

/// The app's options as `HIM_*` settings. `language` chooses the sentence directory Home Assistant reads.
pub fn options_env(json: &str) -> Result<Vec<(String, String)>> {
    let options: Value = serde_json::from_str(json).context(OPTIONS)?;
    let mut env = Vec::new();
    if let Some(language) = text(&options, "language") {
        env.push((
            "HIM_SENTENCES".into(),
            format!("{HA_CONFIG}/custom_sentences/{language}"),
        ));
    }
    if let Some(intent) = text(&options, "guess_intent") {
        env.push(("HIM_GUESS_INTENT".into(), intent));
    }
    Ok(env)
}

fn text(options: &Value, key: &str) -> Option<String> {
    options
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// The discovery message for Home Assistant's Wyoming integration: the app's own host name, which Supervisor's DNS
/// resolves for Home Assistant, and the Wyoming port.
pub fn discovery_body(host: &str, port: u16) -> String {
    serde_json::json!({"service": "wyoming", "config": {"uri": format!("tcp://{host}:{port}")}}).to_string()
}

/// POST the discovery message on Supervisor's socket for this app. The socket identifies the app; no token.
#[cfg(unix)]
pub async fn announce(socket: &str, host: &str, port: u16) -> Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let body = discovery_body(host, port);
    let mut stream = tokio::net::UnixStream::connect(socket)
        .await
        .with_context(|| format!("Supervisor socket {socket}"))?;
    let request = format!(
        "POST /discovery HTTP/1.1\r\nHost: supervisor\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await?;
    let mut reply = String::new();
    stream.read_to_string(&mut reply).await?;
    let status = reply.lines().next().unwrap_or_default();
    if status.split_whitespace().nth(1) != Some("200") {
        bail!("Supervisor discovery: {}", reply.trim());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_become_settings() {
        let env = options_env(r#"{"language": "sv", "guess_intent": "IntentMatcherGuess"}"#).unwrap();
        assert_eq!(
            env,
            [
                ("HIM_SENTENCES".into(), "/homeassistant/custom_sentences/sv".into()),
                ("HIM_GUESS_INTENT".into(), "IntentMatcherGuess".into())
            ]
        );
        assert!(options_env(r#"{"language": "en", "guess_intent": " "}"#).unwrap().len() == 1);
        assert!(options_env("not json").is_err());
    }

    #[test]
    fn discovery_message() {
        let body: Value = serde_json::from_str(&discovery_body("abcd1234-ha-intent-matcher", 10500)).unwrap();
        assert_eq!(body["service"], "wyoming");
        assert_eq!(body["config"]["uri"], "tcp://abcd1234-ha-intent-matcher:10500");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn announce_posts_on_the_socket() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let path = std::env::temp_dir().join(format!("him-sup-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let server = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut buf = vec![0; 4096];
            let n = s.read(&mut buf).await.unwrap();
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}")
                .await
                .unwrap();
            String::from_utf8_lossy(&buf[..n]).to_string()
        });
        announce(path.to_str().unwrap(), "h", 10500).await.unwrap();
        let request = server.await.unwrap();
        assert!(request.starts_with("POST /discovery HTTP/1.1\r\n"), "{request}");
        assert!(request.ends_with(&discovery_body("h", 10500)), "{request}");
        std::fs::remove_file(&path).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn announce_reports_a_refusal() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let path = std::env::temp_dir().join(format!("him-sup-403-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut buf = vec![0; 4096];
            let _ = s.read(&mut buf).await.unwrap();
            s.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
                .await
                .unwrap();
        });
        let e = announce(path.to_str().unwrap(), "h", 10500).await.unwrap_err();
        assert!(e.to_string().contains("403"), "{e}");
        std::fs::remove_file(&path).unwrap();
    }
}
