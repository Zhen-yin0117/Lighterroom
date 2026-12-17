//! Return channel R: local HTTP server for LrHttp.post (RFC-0001 §1.1, §2.2).

use super::protocol::{Ack, Envelope, ErrorReport, Heartbeat, HeartbeatResponse, PROTOCOL_VERSION};
use super::Bridge;
use axum::body::Bytes;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde::de::DeserializeOwned;
use subtle::ConstantTimeEq;

pub const TOKEN_HEADER: &str = "x-lighterroom-token";

pub(crate) fn router(bridge: Bridge) -> Router {
    Router::new()
        .route("/v1/heartbeat", post(heartbeat))
        .route("/v1/ack", post(ack))
        .route("/v1/error", post(error))
        .layer(middleware::from_fn_with_state(bridge.clone(), guard))
        .with_state(bridge)
}

pub(crate) async fn serve(listener: tokio::net::TcpListener, bridge: Bridge) {
    if let Err(e) = axum::serve(listener, router(bridge)).await {
        tracing::error!("http server stopped: {e}");
    }
}

/// Local-only checks: Host must be loopback with our port (DNS rebinding),
/// no Origin header (browsers), and a matching token.
async fn guard(State(bridge): State<Bridge>, req: Request, next: Next) -> Response {
    let headers = req.headers();
    if headers.contains_key(header::ORIGIN) {
        return (StatusCode::FORBIDDEN, "origin not allowed").into_response();
    }
    let port = bridge.http_port();
    let host_ok = headers
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .map(|h| h == format!("127.0.0.1:{port}") || h == format!("localhost:{port}"))
        .unwrap_or(false);
    if !host_ok {
        return (StatusCode::FORBIDDEN, "bad host").into_response();
    }
    if !token_ok(headers, bridge.token()) {
        return (StatusCode::UNAUTHORIZED, "bad token").into_response();
    }
    next.run(req).await
}

fn token_ok(headers: &HeaderMap, expected: &str) -> bool {
    headers
        .get(TOKEN_HEADER)
        .map(|v| v.as_bytes().ct_eq(expected.as_bytes()).into())
        .unwrap_or(false)
}

fn parse<P: DeserializeOwned>(body: &Bytes, kind: &str) -> Result<Envelope<P>, Response> {
    let env: Envelope<P> = serde_json::from_slice(body).map_err(|e| {
        tracing::warn!("bad {kind} body: {e}");
        (StatusCode::BAD_REQUEST, format!("invalid {kind}: {e}")).into_response()
    })?;
    if env.v != PROTOCOL_VERSION {
        return Err((StatusCode::BAD_REQUEST, "unsupported protocol version").into_response());
    }
    if env.kind != kind {
        return Err((StatusCode::BAD_REQUEST, "type does not match route").into_response());
    }
    Ok(env)
}

async fn heartbeat(State(bridge): State<Bridge>, body: Bytes) -> Response {
    let env = match parse::<Heartbeat>(&body, "heartbeat") {
        Ok(e) => e,
        Err(r) => return r,
    };
    let update = match (bridge.bundled_plugin_version(), env.payload.plugin_version.as_str()) {
        (Some(bundled), installed) => crate::plugin_manager::version_less(installed, bundled),
        _ => false,
    };
    let fallback_commands = bridge.on_heartbeat(env.payload);
    Json(HeartbeatResponse {
        ok: true,
        desktop_version: env!("CARGO_PKG_VERSION").to_string(),
        plugin_update_available: update,
        fallback_commands,
    })
    .into_response()
}

async fn ack(State(bridge): State<Bridge>, body: Bytes) -> Response {
    let env = match parse::<Ack>(&body, "ack") {
        Ok(e) => e,
        Err(r) => return r,
    };
    let Some(reply_to) = env.reply_to.as_deref() else {
        return (StatusCode::BAD_REQUEST, "ack needs reply_to").into_response();
    };
    bridge.on_ack(reply_to, env.payload);
    Json(serde_json::json!({ "ok": true })).into_response()
}

async fn error(State(bridge): State<Bridge>, body: Bytes) -> Response {
    let env = match parse::<ErrorReport>(&body, "error") {
        Ok(e) => e,
        Err(r) => return r,
    };
    bridge.on_error(env.reply_to.as_deref(), env.payload);
    Json(serde_json::json!({ "ok": true })).into_response()
}
