use anyhow::{Context, Result, ensure};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{env, path::PathBuf, time::Duration};
use tokio::{net::UnixStream, time::timeout};
use tokio_tungstenite::{WebSocketStream, client_async, tungstenite::Message};

type Connection = WebSocketStream<UnixStream>;

async fn request(socket: &mut Connection, id: u32, method: &str, params: Value) -> Result<Value> {
    let packet = json!({"id":id,"method":method,"params":params});
    socket
        .send(Message::Text(packet.to_string().into()))
        .await?;
    loop {
        let msg = socket.next().await.context("Codex disconnected")??;
        if let Message::Text(text) = msg {
            let reply: Value = serde_json::from_str(&text)?;
            if reply["id"] == id && reply.get("method").is_none() {
                ensure!(
                    reply["error"].is_null(),
                    "{method} failed with {}",
                    reply["error"]["message"]
                );
                return Ok(reply["result"].clone());
            }
        }
    }
}

async fn refresh() -> Result<()> {
    let home = env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env::var_os("HOME").unwrap()).join(".codex"));
    let stream =
        UnixStream::connect(home.join("app-server-control/app-server-control.sock")).await?;
    let (mut ws, _) = client_async("ws://localhost/", stream).await?;
    request(
        &mut ws,
        1,
        "initialize",
        json!({
            "clientInfo":{"name":"brave_agent","version":env!("CARGO_PKG_VERSION")},
            "capabilities":{"experimentalApi":true}
        }),
    )
    .await?;
    ws.send(Message::Text(
        json!({"method":"initialized"}).to_string().into(),
    ))
    .await?;
    request(&mut ws, 2, "config/mcpServer/reload", Value::Null).await?;
    let status = request(
        &mut ws,
        3,
        "mcpServerStatus/list",
        json!({"serverName":"brave_browser","detail":"toolsAndAuthOnly"}),
    )
    .await?;
    let tools = status["data"][0]["tools"]
        .as_object()
        .context("No Brave tool inventory")?;
    for name in [
        "tabs",
        "open",
        "snapshot",
        "click",
        "fill",
        "press",
        "screenshot",
    ] {
        ensure!(tools.contains_key(name), "Missing {name}");
    }
    println!(
        "Codex accepted the MCP refresh and listed {} Brave tools.",
        tools.len()
    );
    ws.close(None).await?;
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    timeout(Duration::from_secs(15), refresh()).await?
}
