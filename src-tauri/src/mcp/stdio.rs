//! `TrapSpoofer --mcp`: newline-delimited JSON-RPC over stdio, forwarded to the
//! HTTP MCP server of the running app. Starts the app if it isn't running.

use super::{MCP_PORT_END, MCP_PORT_START};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::Mutex;

async fn find_port(client: &reqwest::Client) -> Option<u16> {
    for port in MCP_PORT_START..=MCP_PORT_END {
        let url = format!("http://127.0.0.1:{port}/mcp-health");
        let Ok(resp) = client.get(&url).timeout(Duration::from_millis(400)).send().await else {
            continue;
        };
        if let Ok(body) = resp.json::<Value>().await {
            if body.get("app").and_then(Value::as_str) == Some("TrapSpoofer") {
                return Some(port);
            }
        }
    }
    None
}

async fn ensure_app(client: &reqwest::Client) -> Option<u16> {
    if let Some(port) = find_port(client).await {
        return Some(port);
    }
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe).spawn();
    }
    for _ in 0..60 {
        tokio::time::sleep(Duration::from_millis(500)).await;
        if let Some(port) = find_port(client).await {
            return Some(port);
        }
    }
    None
}

fn error_reply(message: &Value, text: &str) -> Option<Value> {
    let id = message.get("id")?.clone();
    Some(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": text } }))
}

pub fn run() {
    let Ok(runtime) = tokio::runtime::Builder::new_multi_thread().enable_all().build() else {
        return;
    };
    runtime.block_on(async {
        let client = reqwest::Client::builder().no_proxy().build().unwrap_or_default();
        let port: Arc<Mutex<Option<u16>>> = Arc::default();
        let stdout = Arc::new(Mutex::new(tokio::io::stdout()));
        let mut lines = BufReader::new(tokio::io::stdin()).lines();

        // Each request runs on its own task so a long call (replace_ids) never blocks
        // get_status or cancel_studio_operation.
        while let Ok(Some(line)) = lines.next_line().await {
            let line = line.trim().to_string();
            let Ok(message) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let (client, port, stdout) = (client.clone(), Arc::clone(&port), Arc::clone(&stdout));
            tokio::spawn(async move {
                let current = {
                    let mut port = port.lock().await;
                    if port.is_none() {
                        *port = ensure_app(&client).await;
                    }
                    *port
                };
                let Some(p) = current else {
                    write(
                        &stdout,
                        error_reply(
                            &message,
                            "TrapSpoofer is not running and could not be started.",
                        ),
                    )
                    .await;
                    return;
                };
                let response = client
                    .post(format!("http://127.0.0.1:{p}/mcp"))
                    .header("content-type", "application/json")
                    .header("accept", "application/json, text/event-stream")
                    .body(line)
                    .timeout(Duration::from_secs(3700))
                    .send()
                    .await;
                match response {
                    Ok(resp) if resp.status() == reqwest::StatusCode::ACCEPTED => {}
                    Ok(mut resp) if resp.status().is_success() => {
                        let sse = resp
                            .headers()
                            .get("content-type")
                            .and_then(|value| value.to_str().ok())
                            .is_some_and(|value| value.starts_with("text/event-stream"));
                        if !sse {
                            write(&stdout, resp.json::<Value>().await.ok()).await;
                            return;
                        }
                        let mut buffer = String::new();
                        while let Ok(Some(chunk)) = resp.chunk().await {
                            buffer.push_str(&String::from_utf8_lossy(&chunk));
                            while let Some(end) = buffer.find('\n') {
                                let event_line: String = buffer.drain(..=end).collect();
                                if let Some(data) = event_line.trim_end().strip_prefix("data:") {
                                    write(&stdout, serde_json::from_str(data.trim()).ok()).await;
                                }
                            }
                        }
                    }
                    Ok(resp) => {
                        let status = resp.status();
                        let text = resp.text().await.unwrap_or_default();
                        write(
                            &stdout,
                            error_reply(
                                &message,
                                &format!("TrapSpoofer returned {status}: {text}"),
                            ),
                        )
                        .await;
                    }
                    Err(err) => {
                        *port.lock().await = None;
                        write(
                            &stdout,
                            error_reply(
                                &message,
                                &format!("Lost connection to TrapSpoofer: {err}"),
                            ),
                        )
                        .await;
                    }
                }
            });
        }
    });
}

async fn write(stdout: &Mutex<tokio::io::Stdout>, reply: Option<Value>) {
    let Some(reply) = reply else { return };
    let mut out = serde_json::to_string(&reply).unwrap_or_default();
    out.push('\n');
    let mut stdout = stdout.lock().await;
    let _ = stdout.write_all(out.as_bytes()).await;
    let _ = stdout.flush().await;
}
