//! Return channel R: local HTTP server for LrHttp.post (RFC-0001 §1.1, §2.2).

use super::protocol::{
    Ack, Envelope, ErrorReport, ExportBegin, ExportEnd, ExportTrigger, Heartbeat, HeartbeatResponse, PROTOCOL_VERSION,
};
use super::{Bridge, ExportRejection};
use axum::body::Bytes;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::de::DeserializeOwned;
use subtle::ConstantTimeEq;

pub const TOKEN_HEADER: &str = "x-lighterroom-token";

pub(crate) fn router(bridge: Bridge) -> Router {
    Router::new()
        .route("/v1/heartbeat", post(heartbeat))
        .route("/v1/ack", post(ack))
        .route("/v1/error", post(error))
        .route("/v1/progress", post(progress))
        .route("/v1/presets", get(presets))
        .route("/v1/export/begin", post(export_begin))
        .route("/v1/export/trigger", post(export_trigger))
        .route("/v1/export/end", post(export_end))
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
    headers.get(TOKEN_HEADER).map(|v| v.as_bytes().ct_eq(expected.as_bytes()).into()).unwrap_or(false)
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

async fn progress(State(bridge): State<Bridge>, body: Bytes) -> Response {
    let env = match parse::<crate::ipc::protocol::Progress>(&body, "progress") {
        Ok(e) => e,
        Err(r) => return r,
    };
    let Some(reply_to) = env.reply_to.as_deref() else {
        return (StatusCode::BAD_REQUEST, "progress needs reply_to").into_response();
    };
    bridge.on_progress(reply_to, env.payload);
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

fn rejection(r: ExportRejection) -> Response {
    let status = StatusCode::from_u16(r.status).unwrap_or(StatusCode::UNPROCESSABLE_ENTITY);
    (status, Json(serde_json::json!({ "ok": false, "message": r.message }))).into_response()
}

fn no_pipeline() -> Response {
    (StatusCode::SERVICE_UNAVAILABLE, "export pipeline not ready").into_response()
}

async fn presets(State(bridge): State<Bridge>) -> Response {
    match bridge.export_handler() {
        Some(h) => Json(h.presets()).into_response(),
        None => no_pipeline(),
    }
}

async fn export_begin(State(bridge): State<Bridge>, body: Bytes) -> Response {
    let env = match parse::<ExportBegin>(&body, "export_begin") {
        Ok(e) => e,
        Err(r) => return r,
    };
    let Some(h) = bridge.export_handler() else {
        return no_pipeline();
    };
    match h.begin(env.payload) {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(r) => rejection(r),
    }
}

async fn export_trigger(State(bridge): State<Bridge>, body: Bytes) -> Response {
    let env = match parse::<ExportTrigger>(&body, "export_pipeline_trigger") {
        Ok(e) => e,
        Err(r) => return r,
    };
    let Some(h) = bridge.export_handler() else {
        return no_pipeline();
    };
    match h.trigger(env.payload) {
        Ok(job_id) => (StatusCode::ACCEPTED, Json(serde_json::json!({ "job_id": job_id }))).into_response(),
        Err(r) => rejection(r),
    }
}

async fn export_end(State(bridge): State<Bridge>, body: Bytes) -> Response {
    let env = match parse::<ExportEnd>(&body, "export_end") {
        Ok(e) => e,
        Err(r) => return r,
    };
    let Some(h) = bridge.export_handler() else {
        return no_pipeline();
    };
    match h.end(env.payload) {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(r) => rejection(r),
    }
}
