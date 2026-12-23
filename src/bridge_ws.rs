use crate::rpc_events::{BridgeEvent, PresenceState};
use crate::updater::UpdateInfo;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use std::net::SocketAddr;
use std::sync::{Arc, RwLock};
use std::time::Duration;
use subtle::ConstantTimeEq;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, mpsc};
use tokio::time::timeout;
use tokio_tungstenite::accept_hdr_async;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::Message;

pub enum WorkerCommand {
    Configure {
        client_id: String,
        client_secret: Option<String>,
        redirect_uri: Option<String>,
    },
    Authorize,
    ResetCredentials,
    Disconnect,
    SetVoiceSettings {
        mute: Option<bool>,
        deaf: Option<bool>,
    },
    SetPresence(PresenceState),
    UpdateRequired,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ClientMessage {
    Pair {
        code: String,
    },
    Configure {
        #[serde(rename = "clientId")]
        client_id: String,
        #[serde(rename = "clientSecret")]
        client_secret: Option<String>,
        #[serde(rename = "redirectUri")]
        redirect_uri: Option<String>,
    },
    Authorize,
    Disconnect,
    ResetCredentials,
    Ping,
    SetVoiceSettings {
        mute: Option<bool>,
        deaf: Option<bool>,
    },
    SetPresence {
        connected: bool,
        #[serde(default)]
        mode: String,
        #[serde(default)]
        position: Option<String>,
        #[serde(default)]
        freq: Option<String>,
        #[serde(default)]
        fir: Option<String>,
        #[serde(default, rename = "firAircraftCount")]
        fir_aircraft_count: usize,
        #[serde(default, rename = "totalAircraftCount")]
        total_aircraft_count: usize,
    },
}

#[derive(Clone)]
pub struct SharedState {
    pub pairing_code: Arc<RwLock<String>>,
    pub last_status: Arc<RwLock<BridgeEvent>>,
    pub last_snapshot: Arc<RwLock<BridgeEvent>>,
    pub last_voice_settings: Arc<RwLock<BridgeEvent>>,
    pub last_presence: Arc<RwLock<PresenceState>>,
    pub update_required: Arc<RwLock<Option<UpdateInfo>>>,
}

pub fn is_origin_allowed(origin: &str) -> bool {
    let trimmed = origin.trim();
    if trimmed.is_empty() {
        return false;
    }
    let Ok(parsed) = url::Url::parse(trimmed) else {
        return false;
    };
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let scheme = parsed.scheme();
    if scheme == "https" && (host == "flighteye.org" || host == "www.flighteye.org" || host.ends_with(".flighteye.org")) {
        return true;
    }
    if (scheme == "http" || scheme == "https")
        && (host == "localhost" || host == "127.0.0.1" || host == "[::1]")
    {
        return true;
    }
    false
}

pub fn verify_pairing_code(expected: &str, provided: &str) -> bool {
    let e = expected.trim().as_bytes();
    let p = provided.trim().as_bytes();
    if e.len() != 6 || p.len() != 6 {
        return false;
    }
    e.ct_eq(p).into()
}

pub async fn run_bridge_server(
    port: u16,
    shared: SharedState,
    event_tx: broadcast::Sender<BridgeEvent>,
    cmd_tx: mpsc::Sender<WorkerCommand>,
) -> Result<(), String> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = TcpListener::bind(addr)
        .await
        .map_err(|e| format!("Failed to bind {addr}: {e}"))?;

    loop {
        let Ok((stream, _peer)) = listener.accept().await else {
            continue;
        };
        let shared_c = shared.clone();
        let event_rx = event_tx.subscribe();
        let cmd_tx_c = cmd_tx.clone();
        tokio::spawn(async move {
            handle_client(stream, shared_c, event_rx, cmd_tx_c).await;
        });
    }
}

async fn handle_client(
    stream: TcpStream,
    shared: SharedState,
    mut event_rx: broadcast::Receiver<BridgeEvent>,
    cmd_tx: mpsc::Sender<WorkerCommand>,
) {
    let _ = stream.set_nodelay(true);
    let ws_stream = match timeout(
        Duration::from_secs(5),
        accept_hdr_async(stream, |req: &Request, resp: Response| {
            let origin = req
                .headers()
                .get("Origin")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            if is_origin_allowed(origin) {
                Ok(resp)
            } else {
                let mut err = ErrorResponse::new(Some("Forbidden origin".to_string()));
                *err.status_mut() = StatusCode::FORBIDDEN;
                Err(err)
            }
        }),
    )
    .await
    {
        Ok(Ok(ws)) => ws,
        _ => return,
    };

    let (mut sink, mut source) = ws_stream.split();

    let paired = timeout(Duration::from_secs(5), source.next()).await;
    let code_ok = match paired {
        Ok(Some(Ok(Message::Text(txt)))) => match serde_json::from_str::<ClientMessage>(&txt) {
            Ok(ClientMessage::Pair { code }) => {
                let expected = shared.pairing_code.read().unwrap().clone();
                verify_pairing_code(&expected, &code)
            }
            _ => false,
        },
        _ => false,
    };

    if !code_ok {
        let _ = sink
            .send(Message::Close(Some(CloseFrame {
                code: CloseCode::Policy,
                reason: "Invalid pairing code".into(),
            })))
            .await;
        return;
    }

    let initial_status = shared.last_status.read().unwrap().clone();
    let initial_snap = shared.last_snapshot.read().unwrap().clone();
    let initial_settings = shared.last_voice_settings.read().unwrap().clone();
    let initial_update = shared.update_required.read().unwrap().clone();
    if let Ok(json) = serde_json::to_string(&serde_json::json!({ "type": "paired" })) {
        let _ = sink.send(Message::Text(json.into())).await;
    }
    if let Ok(json) = serde_json::to_string(&initial_status) {
        let _ = sink.send(Message::Text(json.into())).await;
    }
    if let Some(info) = initial_update {
        let evt = BridgeEvent::UpdateRequired {
            current_version: info.current_version,
            latest_version: info.latest_version,
            latest_sha: info.latest_sha,
            release_url: info.release_url,
        };
        if let Ok(json) = serde_json::to_string(&evt) {
            let _ = sink.send(Message::Text(json.into())).await;
        }
    }
    if let Ok(json) = serde_json::to_string(&initial_snap) {
        let _ = sink.send(Message::Text(json.into())).await;
    }
    if let Ok(json) = serde_json::to_string(&initial_settings) {
        let _ = sink.send(Message::Text(json.into())).await;
    }

    loop {
        tokio::select! {
            evt = event_rx.recv() => {
                match evt {
                    Ok(payload) => {
                        if let Ok(json) = serde_json::to_string(&payload) {
                            if sink.send(Message::Text(json.into())).await.is_err() {
                                break;
                            }
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        let snap = shared.last_snapshot.read().unwrap().clone();
                        if let Ok(json) = serde_json::to_string(&snap) {
                            if sink.send(Message::Text(json.into())).await.is_err() {
                                break;
                            }
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            incoming = source.next() => {
                match incoming {
                    Some(Ok(Message::Text(txt))) => {
                        let Ok(cmd) = serde_json::from_str::<ClientMessage>(&txt) else {
                            continue;
                        };
                        let is_update_blocked = shared.update_required.read().unwrap().is_some();
                        if is_update_blocked {
                            if matches!(cmd, ClientMessage::Ping) {
                                let _ = sink.send(Message::Text(r#"{"type":"pong"}"#.into())).await;
                            }
                            continue;
                        }
                        match cmd {
                            ClientMessage::Configure { client_id, client_secret, redirect_uri } => {
                                let clean_id = client_id.trim().to_string();
                                if !clean_id.is_empty() && clean_id.chars().all(|c| c.is_ascii_digit()) {
                                    let _ = cmd_tx.send(WorkerCommand::Configure {
                                        client_id: clean_id,
                                        client_secret,
                                        redirect_uri,
                                    }).await;
                                }
                            }
                            ClientMessage::Authorize => {
                                let _ = cmd_tx.send(WorkerCommand::Authorize).await;
                            }
                            ClientMessage::Disconnect => {
                                let _ = cmd_tx.send(WorkerCommand::Disconnect).await;
                            }
                            ClientMessage::ResetCredentials => {
                                let _ = cmd_tx.send(WorkerCommand::ResetCredentials).await;
                            }
                            ClientMessage::Ping => {
                                let _ = sink.send(Message::Text(r#"{"type":"pong"}"#.into())).await;
                            }
                            ClientMessage::SetVoiceSettings { mute, deaf } => {
                                let _ = cmd_tx.send(WorkerCommand::SetVoiceSettings { mute, deaf }).await;
                            }
                            ClientMessage::SetPresence {
                                connected,
                                mode,
                                position,
                                freq,
                                fir,
                                fir_aircraft_count,
                                total_aircraft_count,
                            } => {
                                let clean_opt = |v: Option<String>| {
                                    v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
                                };
                                let presence = PresenceState {
                                    connected,
                                    mode: mode.trim().to_string(),
                                    position: clean_opt(position),
                                    freq: clean_opt(freq),
                                    fir: clean_opt(fir),
                                    fir_aircraft_count,
                                    total_aircraft_count,
                                    started_at: 0,
                                };
                                let _ = cmd_tx.send(WorkerCommand::SetPresence(presence)).await;
                            }
                            ClientMessage::Pair { .. } => {}
                        }
                    }
                    Some(Ok(Message::Ping(data))) => {
                        if sink.send(Message::Pong(data)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                    _ => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_origin_allowlist() {
        assert!(is_origin_allowed("https://flighteye.org"));
        assert!(is_origin_allowed("https://www.flighteye.org"));
        assert!(is_origin_allowed("https://beta.flighteye.org"));
        assert!(is_origin_allowed("http://localhost:5173"));
        assert!(is_origin_allowed("http://localhost:5174"));
        assert!(is_origin_allowed("http://127.0.0.1:5174"));
        assert!(!is_origin_allowed("https://evil.example"));
        assert!(!is_origin_allowed("https://flighteye.org.evil.example"));
        assert!(!is_origin_allowed("http://localhost.evil.example:5174"));
        assert!(!is_origin_allowed(""));
    }

    #[test]
    fn validates_pairing_code_constant_time() {
        assert!(verify_pairing_code("482910", "482910"));
        assert!(verify_pairing_code("482910", " 482910 "));
        assert!(!verify_pairing_code("482910", "482911"));
        assert!(!verify_pairing_code("482910", "48291"));
        assert!(!verify_pairing_code("482910", "4829100"));
    }
}
