//! M2 acceptance, desktop half: a watched folder on a real file system,
//! the real bridge, and a fake plug-in. A copied image must reach the
//! plug-in as `sync_folder` `import_only` within 2 s.

use lighterroom_lib::ipc::{Bridge, BridgeConfig};
use lighterroom_lib::watcher::session::{SessionStatus, WatchManager};
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

async fn post(port: u16, path: &str, token: &str, body: &Value) -> u16 {
    let body = serde_json::to_string(body).unwrap();
    let req = format!(
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nX-LighterRoom-Token: {token}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    s.write_all(req.as_bytes()).await.unwrap();
    let mut resp = String::new();
    s.read_to_string(&mut resp).await.unwrap();
    resp[9..12].parse().unwrap()
}

fn envelope(kind: &str, payload: Value, reply_to: Option<&str>) -> Value {
    let mut v = json!({ "v": 1, "id": ulid::Ulid::generate().to_string(), "type": kind, "ts": 0, "payload": payload });
    if let Some(r) = reply_to {
        v["reply_to"] = json!(r);
    }
    v
}

struct FakePlugin {
    http_port: u16,
    token: String,
    commands: mpsc::UnboundedReceiver<Value>,
}

impl FakePlugin {
    async fn ack(&self, cmd: &Value) {
        let n = cmd["payload"]["files"].as_array().map(Vec::len).unwrap_or(0);
        let ack = envelope(
            "ack",
            json!({ "status": "ok", "elapsed_ms": 5, "imported": n, "skipped_existing": 0,
                    "metadata_written": 0, "failed": {}, "folder_locked": false, "module": null }),
            cmd["id"].as_str(),
        );
        assert_eq!(post(self.http_port, "/v1/ack", &self.token, &ack).await, 200);
    }

    async fn next(&mut self, within: Duration) -> Option<Value> {
        tokio::time::timeout(within, self.commands.recv()).await.ok().flatten()
    }
}

/// Bridge online with a fake plug-in that forwards every command line.
async fn start() -> (Bridge, FakePlugin, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let bridge = Bridge::start(BridgeConfig::new(dir.path().to_path_buf())).await.unwrap();
    let rt: Value = serde_json::from_slice(&std::fs::read(dir.path().join("runtime.json")).unwrap()).unwrap();
    let http_port = rt["desktop_http_port"].as_u64().unwrap() as u16;
    let token = rt["auth_token"].as_str().unwrap().to_string();

    let socket = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let socket_port = socket.local_addr().unwrap().port();
    let (tx, commands) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = socket.accept().await else { return };
            let tx = tx.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stream).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let _ = tx.send(serde_json::from_str::<Value>(&line).unwrap());
                }
            });
        }
    });
    let hb = envelope(
        "heartbeat",
        json!({ "plugin_version": "0.1.0", "lrc_version": "15.2.1", "sdk_version": 15,
                "catalog_name": "Test.lrcat", "socket_port": socket_port, "socket_state": "listening",
                "platform": "mac", "ui_language": "zh_cn", "uptime_s": 1 }),
        None,
    );
    assert_eq!(post(http_port, "/v1/heartbeat", &token, &hb).await, 200);
    assert!(bridge.status().online);
    (bridge, FakePlugin { http_port, token, commands }, dir)
}

fn files_of(cmd: &Value) -> Vec<String> {
    cmd["payload"]["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| std::path::Path::new(f.as_str().unwrap()).file_name().unwrap().to_string_lossy().into_owned())
        .collect()
}

async fn wait_watching(watch: &WatchManager) {
    for _ in 0..50 {
        if watch.list().first().map(|s| s.status) == Some(SessionStatus::Watching) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("session never started watching: {:?}", watch.list());
}

#[tokio::test(flavor = "multi_thread")]
async fn copied_image_reaches_the_plugin_as_import_only_within_two_seconds() {
    let (bridge, mut plugin, state_dir) = start().await;
    let shoot = tempfile::tempdir().unwrap();
    std::fs::write(shoot.path().join("A.jpg"), b"existing").unwrap();
    std::fs::write(shoot.path().join(".DS_Store"), b"x").unwrap();

    let watch = WatchManager::start(bridge.clone(), state_dir.path());
    let session = watch.add(shoot.path()).unwrap();
    let folder = session.folder.clone();
    wait_watching(&watch).await;

    // Catch-up: the file that was already there.
    let first = plugin.next(Duration::from_secs(3)).await.expect("catch-up sync");
    assert_eq!(first["type"], "sync_folder");
    assert_eq!(first["payload"]["mode"], "import_only");
    assert_eq!(first["payload"]["only_if_active_source_is"], folder.as_str());
    assert_eq!(first["payload"]["folder_path"], folder.as_str());
    assert!(first["payload"].get("switch_to").is_none(), "watch syncs never switch module");
    assert_eq!(files_of(&first), vec!["A.jpg"]);
    plugin.ack(&first).await;

    // The acceptance case: copy a new image in.
    let copied_at = Instant::now();
    std::fs::write(shoot.path().join("B.ARW"), vec![7u8; 256 * 1024]).unwrap();
    std::fs::write(shoot.path().join("B.ARW.part"), b"ignored").unwrap();
    let cmd = plugin.next(Duration::from_secs(3)).await.expect("sync for the new file");
    let took = copied_at.elapsed();
    assert_eq!(files_of(&cmd), vec!["B.ARW"]);
    assert_eq!(cmd["payload"]["mode"], "import_only");
    assert!(took < Duration::from_secs(2), "took {took:?}");
    plugin.ack(&cmd).await;

    // Files sent once are not sent again just because they were touched.
    std::fs::write(shoot.path().join("B.ARW"), vec![7u8; 256 * 1024]).unwrap();
    // A paused session sends nothing.
    watch.set_enabled(&session.id, false).unwrap();
    std::fs::write(shoot.path().join("C.jpg"), b"new").unwrap();
    assert!(plugin.next(Duration::from_millis(2500)).await.is_none(), "nothing while paused / unchanged");

    // Re-enabling catches up with what was missed.
    watch.set_enabled(&session.id, true).unwrap();
    let cmd = plugin.next(Duration::from_secs(3)).await.expect("catch-up after resume");
    let mut names = files_of(&cmd);
    names.sort();
    assert!(names.contains(&"C.jpg".to_string()), "{names:?}");

    // The session list is persisted.
    let saved: Value = serde_json::from_slice(&std::fs::read(state_dir.path().join("sessions.json")).unwrap()).unwrap();
    assert_eq!(saved[0]["folder"], folder.as_str());
    assert_eq!(saved[0]["enabled"], true);
    watch.shutdown();
}
