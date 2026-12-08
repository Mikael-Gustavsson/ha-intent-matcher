//! HTTP API: POST /v1/match, GET /v1/health, GET /v1/openapi.json. The contract is openapi.json.
use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde_json::{Value, json};

use crate::matcher::{Current, Matcher};

pub const OPENAPI: &str = include_str!("../openapi.json");
pub const MAX_TEXT: usize = 1000;

fn reply(status: StatusCode, body: Value) -> Response {
    (status, axum::Json(body)).into_response()
}

fn bad_request(msg: &str) -> Response {
    reply(StatusCode::BAD_REQUEST, json!({"error": msg}))
}

async fn h_match(State(current): State<Arc<Current>>, body: Bytes) -> Response {
    let Ok(body) = serde_json::from_slice::<Value>(&body) else {
        return bad_request("body must be JSON");
    };
    let text = match body.get("text") {
        Some(Value::String(t)) if !t.trim().is_empty() && t.chars().count() <= MAX_TEXT => t.clone(),
        _ => {
            return bad_request(&format!(
                "text must be a non-empty string of at most {MAX_TEXT} characters"
            ));
        }
    };
    let m = current.get();
    match tokio::task::spawn_blocking(move || m.match_text(&text)).await {
        Ok(Ok(result)) => reply(StatusCode::OK, result),
        Ok(Err(e)) => reply(StatusCode::INTERNAL_SERVER_ERROR, json!({"error": e.to_string()})),
        Err(e) => reply(StatusCode::INTERNAL_SERVER_ERROR, json!({"error": e.to_string()})),
    }
}

pub fn health(m: &Matcher) -> Value {
    let c = &m.catalog;
    json!({
        "status": "ok",
        "model": m.encoder.name(),
        "thresholds": m.thresholds,
        "catalog": {"sha": c.sha, "language": c.language, "files": c.files, "sentences": c.rows.len(),
                    "intents": c.intent_slots.keys().collect::<Vec<_>>()},
    })
}

async fn h_health(State(current): State<Arc<Current>>) -> Response {
    reply(StatusCode::OK, health(&current.get()))
}

async fn h_openapi() -> Response {
    ([(header::CONTENT_TYPE, "application/json; charset=utf-8")], OPENAPI).into_response()
}

pub fn app(current: Arc<Current>) -> Router {
    Router::new()
        .route("/v1/match", post(h_match))
        .route("/v1/health", get(h_health))
        .route("/v1/openapi.json", get(h_openapi))
        .layer(DefaultBodyLimit::max(64 * 1024))
        .with_state(current)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::matcher::tests::matcher;
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    async fn call(method: &str, uri: &str, body: &str) -> (StatusCode, Value) {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json");
        let resp = app(Arc::new(Current::new(matcher())))
            .oneshot(req.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    #[tokio::test]
    async fn match_follows_the_contract() {
        let (status, body) = call("POST", "/v1/match", r#"{"text": "laddar bilen nu"}"#).await;
        assert_eq!(status, StatusCode::OK);
        let spec: Value = serde_json::from_str(OPENAPI).unwrap();
        for key in spec["components"]["schemas"]["Match"]["required"].as_array().unwrap() {
            assert!(body.get(key.as_str().unwrap()).is_some(), "missing {key}");
        }
        assert_eq!(body["intent"], "Laddning");
    }

    #[tokio::test]
    async fn bad_requests() {
        for payload in [r#"{"text": ""}"#, r#"{"text": 3}"#, "{}", r#"["x"]"#, "not json"] {
            assert_eq!(
                call("POST", "/v1/match", payload).await.0,
                StatusCode::BAD_REQUEST,
                "{payload}"
            );
        }
    }

    #[tokio::test]
    async fn health_and_openapi() {
        let (_, h) = call("GET", "/v1/health", "").await;
        assert_eq!(h["catalog"]["sha"], matcher().catalog.sha);
        assert!(
            h["catalog"]["intents"]
                .as_array()
                .unwrap()
                .iter()
                .any(|i| i == "Element")
        );
        assert_eq!(call("GET", "/v1/openapi.json", "").await.0, StatusCode::OK);
    }
}
