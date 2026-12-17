//! End-to-end test of both IPC channels against a fake plug-in that behaves
//! like LighterRoom.lrplugin: it listens on a TCP port (LrSocket receive
//! mode), reads NDJSON commands, and answers over HTTP like LrHttp.post.

use lighterroom_lib::ipc::protocol::{Command, Module, SelectPolicy, SyncFolder, SyncMode};
use lighterroom_lib::ipc::{Bridge, BridgeConfig, CommandOutcome};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

struct Runtime {
    port: u16,
    token: String,
}

fn read_runtime(dir: &std::path::Path) -> Runtime {
    let v: Value = serde_json::from_slice(&std::fs::read(dir.join("runtime.json")).unwrap()).unwrap();
    Runtime {
        port: v["desktop_http_port"].as_u64().unwrap() as u16,
        token: v["auth_token"].as_str().unwrap().to_string(),
    }
}

/// Minimal HTTP/1.1 POST, like LrHttp.post. Returns (status, body).
async fn post(port: u16, path: &str, headers: &[(&str, &str)], body: &Value) -> (u16, String) {
    let body = serde_json::to_string(body).unwrap();
    let mut req = format!(
        "POST {path} HTTP/1.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    let mut has_host = false;
    for (k, v) in headers {
        has_host |= k.eq_ignore_ascii_case("host");
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if !has_host {
        req.push_str(&format!("Host: 127.0.0.1:{port}\r\n"));
    }
    req.push_str("\r\n");
    req.push_str(&body);
    let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    s.write_all(req.as_bytes()).await.unwrap();
    let mut resp = String::new();
    s.read_to_string(&mut resp).await.unwrap();
    let status = resp[9..12].parse().unwrap();
    let body = resp.split_once("\r\n\r\n").map(|(_, b)| b.to_string()).unwrap_or_default();
    (status, body)
}

fn envelope(kind: &str, payload: Value, reply_to: Option<&str>) -> Value {
    let mut v = json!({
        "v": 1, "id": ulid::Ulid::generate().to_string(), "type": kind, "ts": 0, "payload": payload
    });
    if let Some(r) = reply_to {
        v["reply_to"] = json!(r);
    }
    v
}

fn heartbeat(socket_port: u16, state: &str) -> Value {
    envelope(
        "heartbeat",
        json!({
            "plugin_version": "0.1.0", "lrc_version": "15.2.1", "sdk_version": 15,
            "catalog_name": "Test.lrcat", "socket_port": socket_port, "socket_state": state,
            "platform": "mac", "ui_language": "zh_cn", "uptime_s": 1
        }),
        None,
    )
}

async fn send_heartbeat(rt: &Runtime, socket_port: u16, state: &str) -> Value {
    let (status, body) =
        post(rt.port, "/v1/heartbeat", &[("X-LighterRoom-Token", &rt.token)], &heartbeat(socket_port, state)).await;
    assert_eq!(status, 200, "heartbeat: {body}");
    serde_json::from_str(&body).unwrap()
}

async fn send_ack(rt: &Runtime, reply_to: &str) {
    let ack = envelope(
        "ack",
        json!({ "status": "ok", "elapsed_ms": 12, "imported": 2, "skipped_existing": 0,
                "metadata_written": 0, "failed": {}, "folder_locked": true, "module": "develop" }),
        Some(reply_to),
    );
    let (status, body) = post(rt.port, "/v1/ack", &[("X-LighterRoom-Token", &rt.token)], &ack).await;
    assert_eq!(status, 200, "ack: {body}");
}

fn sync_cmd() -> Command {
    Command::SyncFolder(SyncFolder {
        folder_path: "/Photos/Shoot".into(),
        mode: SyncMode::ImportAndLock,
        files: vec!["/Photos/Shoot/A.ARW".into(), "/Photos/Shoot/B.ARW".into()],
        switch_to: Some(Module::Develop),
        select: Some(SelectPolicy::New),
        only_if_active_source_is: None,
        batch: None,
    })
}

async fn start(ack_timeout: Duration) -> (Bridge, Runtime, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = BridgeConfig::new(dir.path().to_path_buf());
    cfg.ack_timeout = ack_timeout;
    cfg.bundled_plugin_version = Some("0.1.0".into());
    let bridge = Bridge::start(cfg).await.unwrap();
    let rt = read_runtime(dir.path());
    (bridge, rt, dir)
}

#[tokio::test]
async fn command_round_trip_over_socket_and_http() {
    let (bridge, rt, _dir) = start(Duration::from_secs(20)).await;
    let plugin_socket = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let socket_port = plugin_socket.local_addr().unwrap().port();

    let hb = send_heartbeat(&rt, socket_port, "listening").await;
    assert_eq!(hb["ok"], true);
    assert_eq!(hb["plugin_update_available"], false);
    assert!(bridge.status().online);

    let (id, rx) = bridge.send(sync_cmd());

    let (stream, _) = tokio::time::timeout(Duration::from_secs(3), plugin_socket.accept()).await.unwrap().unwrap();
    let mut lines = BufReader::new(stream).lines();
    let line = tokio::time::timeout(Duration::from_secs(3), lines.next_line()).await.unwrap().unwrap().unwrap();
    let cmd: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(cmd["id"], id);
    assert_eq!(cmd["type"], "sync_folder");
    assert_eq!(cmd["auth"], rt.token, "command carries the token");
    assert_eq!(cmd["payload"]["files"].as_array().unwrap().len(), 2);

    send_ack(&rt, &id).await;
    let outcome = tokio::time::timeout(Duration::from_secs(3), rx).await.unwrap().unwrap();
    match outcome {
        CommandOutcome::Acked { ack } => {
            assert_eq!(ack.imported, Some(2));
            assert_eq!(ack.folder_locked, Some(true));
        }
        other => panic!("expected ack, got {other:?}"),
    }
    assert_eq!(bridge.status().pending_commands, 0);
}

#[tokio::test]
async fn http_guard_rejects_bad_token_origin_and_host() {
    let (_bridge, rt, _dir) = start(Duration::from_secs(20)).await;
    let hb = heartbeat(1, "listening");

    let (s, _) = post(rt.port, "/v1/heartbeat", &[], &hb).await;
    assert_eq!(s, 401, "missing token");
    let (s, _) = post(rt.port, "/v1/heartbeat", &[("X-LighterRoom-Token", "wrong")], &hb).await;
    assert_eq!(s, 401, "wrong token");
    let (s, _) =
        post(rt.port, "/v1/heartbeat", &[("X-LighterRoom-Token", &rt.token), ("Origin", "https://evil.example")], &hb)
            .await;
    assert_eq!(s, 403, "browser origin");
    let (s, _) =
        post(rt.port, "/v1/heartbeat", &[("X-LighterRoom-Token", &rt.token), ("Host", "evil.example")], &hb).await;
    assert_eq!(s, 403, "dns rebinding host");
    let bad = json!({ "v": 1, "id": "x", "type": "heartbeat", "ts": 0, "payload": { "nope": true } });
    let (s, _) = post(rt.port, "/v1/heartbeat", &[("X-LighterRoom-Token", &rt.token)], &bad).await;
    assert_eq!(s, 400, "schema violation");
}

#[tokio::test]
async fn unreachable_socket_falls_back_to_heartbeat_response() {
    let (bridge, rt, _dir) = start(Duration::from_secs(20)).await;
    // A port nobody listens on.
    let dead_port = {
        let l = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        l.local_addr().unwrap().port()
    };
    send_heartbeat(&rt, dead_port, "listening").await;
    let (id, rx) = bridge.send(sync_cmd());

    // The writer tries the socket twice, then queues the command.
    let mut carried = None;
    for _ in 0..20 {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let hb = send_heartbeat(&rt, dead_port, "listening").await;
        if let Some(cmds) = hb["fallback_commands"].as_array() {
            if !cmds.is_empty() {
                carried = Some(cmds[0].clone());
                break;
            }
        }
    }
    let carried = carried.expect("command delivered via heartbeat");
    assert_eq!(carried["id"], id);
    assert_eq!(carried["auth"], rt.token);

    send_ack(&rt, &id).await;
    let outcome = tokio::time::timeout(Duration::from_secs(3), rx).await.unwrap().unwrap();
    assert!(matches!(outcome, CommandOutcome::Acked { .. }));
}

#[tokio::test]
async fn missing_ack_resends_once_with_same_id_then_times_out() {
    let (bridge, rt, _dir) = start(Duration::from_millis(600)).await;
    let plugin_socket = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let socket_port = plugin_socket.local_addr().unwrap().port();
    send_heartbeat(&rt, socket_port, "listening").await;

    let (id, rx) = bridge.send(sync_cmd());

    // Collect every line from every connection for ~2.5 s.
    let seen = std::sync::Arc::new(tokio::sync::Mutex::new(Vec::<String>::new()));
    let seen2 = seen.clone();
    let reader = tokio::spawn(async move {
        loop {
            let (stream, _) = plugin_socket.accept().await.unwrap();
            let seen3 = seen2.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stream).lines();
                while let Ok(Some(l)) = lines.next_line().await {
                    let v: Value = serde_json::from_str(&l).unwrap();
                    seen3.lock().await.push(v["id"].as_str().unwrap().to_string());
                }
            });
        }
    });
    // Keep the plug-in "online" while waiting.
    for _ in 0..5 {
        tokio::time::sleep(Duration::from_millis(500)).await;
        send_heartbeat(&rt, socket_port, "connected").await;
    }
    let outcome = tokio::time::timeout(Duration::from_secs(3), rx).await.unwrap().unwrap();
    reader.abort();
    assert_eq!(outcome, CommandOutcome::TimedOut);
    let seen = seen.lock().await;
    assert_eq!(seen.len(), 2, "sent once, re-sent once: {seen:?}");
    assert!(seen.iter().all(|s| *s == id), "re-send keeps the same id for plug-in de-dup");
}

#[tokio::test]
async fn cancel_drops_a_waiting_command_and_progress_keeps_it_alive() {
    // Plug-in offline: the command waits in the fallback queue.
    let (bridge, rt, _dir) = start(Duration::from_millis(600)).await;
    let (id, rx) = bridge.send(sync_cmd());
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(bridge.cancel(std::slice::from_ref(&id)), 1);
    let outcome = tokio::time::timeout(Duration::from_secs(2), rx).await.unwrap().unwrap();
    assert!(matches!(outcome, CommandOutcome::Cancelled), "{outcome:?}");
    assert_eq!(bridge.status().pending_commands, 0);
    // Once online, the cancelled command is not delivered.
    let dead_port = {
        let l = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        l.local_addr().unwrap().port()
    };
    let hb = send_heartbeat(&rt, dead_port, "listening").await;
    let carried = hb["fallback_commands"].as_array().cloned().unwrap_or_default();
    assert!(carried.iter().all(|c| c["id"] != id), "{carried:?}");
    assert_eq!(bridge.cancel(std::slice::from_ref(&id)), 0, "already finished");

    // Progress refreshes the ack timer: a long import is not re-sent.
    let (id2, mut rx2) = bridge.send(sync_cmd());
    for done in [5, 10, 15, 20] {
        tokio::time::sleep(Duration::from_millis(400)).await;
        let p = envelope("progress", json!({ "done": done, "total": 40 }), Some(&id2));
        let (status, body) = post(rt.port, "/v1/progress", &[("X-LighterRoom-Token", &rt.token)], &p).await;
        assert_eq!(status, 200, "progress: {body}");
    }
    assert!(rx2.try_recv().is_err(), "still running after 1.6 s with a 0.6 s ack timeout");
    send_ack(&rt, &id2).await;
    let outcome = tokio::time::timeout(Duration::from_secs(2), rx2).await.unwrap().unwrap();
    assert!(matches!(outcome, CommandOutcome::Acked { .. }));
}
