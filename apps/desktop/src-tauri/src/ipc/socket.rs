//! Command channel C: writes NDJSON lines to the plug-in's LrSocket
//! (RFC-0001 §3.2). When the socket cannot be reached twice in a row, the
//! command goes to the fallback queue and rides on the next heartbeat response.

use super::protocol::{Envelope, MAX_LINE_BYTES};
use super::Bridge;
use serde_json::Value;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::sync::mpsc;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(1);

struct Conn {
    port: u16,
    stream: TcpStream,
}

async fn connect(port: u16) -> std::io::Result<Conn> {
    let stream = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(("127.0.0.1", port)))
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "connect timed out"))??;
    stream.set_nodelay(true)?;
    Ok(Conn { port, stream })
}

pub(crate) async fn writer(bridge: Bridge, mut rx: mpsc::UnboundedReceiver<Envelope<Value>>) {
    let mut conn: Option<Conn> = None;
    while let Some(envelope) = rx.recv().await {
        let mut line = match serde_json::to_vec(&envelope) {
            Ok(v) => v,
            Err(e) => {
                tracing::error!("cannot serialize command: {e}");
                continue;
            }
        };
        line.push(b'\n');
        if line.len() > MAX_LINE_BYTES {
            // Callers slice large commands (MAX_FILES_PER_SLICE); this is a bug guard.
            tracing::error!(id = %envelope.id, bytes = line.len(), "command line too long, not sent");
            continue;
        }

        if bridge.take_reconnect_hint() {
            conn = None;
        }

        let Some(port) = bridge.current_socket_port() else {
            tracing::info!(id = %envelope.id, "plug-in offline, queued for heartbeat fallback");
            bridge.push_fallback(envelope);
            continue;
        };

        let mut delivered = false;
        for attempt in 0..2 {
            if conn.as_ref().map(|c| c.port) != Some(port) {
                conn = match connect(port).await {
                    Ok(c) => Some(c),
                    Err(e) => {
                        tracing::warn!(port, attempt, "socket connect failed: {e}");
                        tokio::time::sleep(Duration::from_millis(300)).await;
                        continue;
                    }
                };
            }
            let c = conn.as_mut().expect("connected above");
            let res = async {
                c.stream.write_all(&line).await?;
                c.stream.flush().await
            }
            .await;
            match res {
                Ok(()) => {
                    delivered = true;
                    break;
                }
                Err(e) => {
                    tracing::warn!(port, attempt, "socket write failed: {e}");
                    conn = None;
                }
            }
        }

        if delivered {
            bridge.sent(&envelope, "socket");
        } else {
            bridge.sent(&envelope, "heartbeat_fallback");
            bridge.push_fallback(envelope);
        }
    }
}
