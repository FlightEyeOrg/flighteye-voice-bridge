use crate::rpc_events::{BridgeEvent, PresenceState};
use crate::updater::UpdateInfo;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, mpsc, watch, Notify, Semaphore};
use tokio::time::timeout;
use tokio_tungstenite::accept_hdr_async_with_config;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, WebSocketConfig};
use tokio_tungstenite::tungstenite::Message;

const MAX_CONCURRENT_CONNECTIONS: usize = 12;
const MAX_PRE_AUTH_CONNECTIONS: usize = 4;
const MAX_WS_PAYLOAD_BYTES: usize = 16 * 1024;
const MAX_PAIR_FAILURES: u32 = 5;
const PAIR_BASE_LOCKOUT_SECS: u64 = 30;
const PAIR_MAX_LOCKOUT_SECS: u64 = 300;
const MAX_PRESENCE_FIELD_CHARS: usize = 128;

#[derive(Default)]
struct PairingLimiter {
    consecutive_failures: u32,
    locked_until: Option<Instant>,
}

impl PairingLimiter {
    fn is_locked(&self) -> bool {
        self.locked_until.map(|t| Instant::now() < t).unwrap_or(false)
    }

    fn record_failure(&mut self) {
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        if self.consecutive_failures >= MAX_PAIR_FAILURES {
            let exp = (self.consecutive_failures - MAX_PAIR_FAILURES).min(4);
            let secs = PAIR_BASE_LOCKOUT_SECS
                .saturating_mul(1u64 << exp)
                .min(PAIR_MAX_LOCKOUT_SECS);
            self.locked_until = Some(Instant::now() + Duration::from_secs(secs));
        }
    }

    fn record_success(&mut self) {
        self.consecutive_failures = 0;
        self.locked_until = None;
    }
}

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
    pub pairing_gen_tx: watch::Sender<u64>,
    pub last_status: Arc<RwLock<BridgeEvent>>,
    pub last_snapshot: Arc<RwLock<BridgeEvent>>,
    pub last_voice_settings: Arc<RwLock<BridgeEvent>>,
    pub last_presence: Arc<RwLock<PresenceState>>,
    pub update_required: Arc<RwLock<Option<UpdateInfo>>>,
    pub update_notify: Arc<Notify>,
}

pub fn is_origin_allowed(origin: &str) -> bool {
    let trimmed = origin.trim();
    if trimmed.is_empty() {
        return false;
    }
    let Ok(parsed) = url::Url::parse(trimmed) else {
        return false;
    };
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    if trimmed != parsed.origin().ascii_serialization() {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let scheme = parsed.scheme();
    if scheme == "https" && (host == "flighteye.org" || host == "www.flighteye.org") {
        return true;
    }
    if (scheme == "http" || scheme == "https")
        && (host == "localhost" || host == "127.0.0.1" || host == "[::1]")
    {
        return true;
    }
    false
}

fn is_valid_client_id(id: &str) -> bool {
    (17..=20).contains(&id.len()) && id.chars().all(|c| c.is_ascii_digit())
}

fn is_valid_redirect_uri(uri: &str) -> bool {
    let Ok(parsed) = url::Url::parse(uri) else {
        return false;
    };
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    match parsed.scheme() {
        "https" => parsed.host_str().is_some(),
        "http" => parsed.host_str() == Some("127.0.0.1") && parsed.port().is_some(),
        _ => false,
    }
}

fn sanitize_presence_str(raw: &str, max_chars: usize) -> String {
    raw.chars()
        .filter(|c| !c.is_control())
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_string()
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
    let total_sem = Arc::new(Semaphore::new(MAX_CONCURRENT_CONNECTIONS));
    let pre_auth_sem = Arc::new(Semaphore::new(MAX_PRE_AUTH_CONNECTIONS));
    let limiter = Arc::new(Mutex::new(PairingLimiter::default()));

    loop {
        let Ok((stream, _peer)) = listener.accept().await else {
            continue;
        };
        let Ok(conn_permit) = total_sem.clone().try_acquire_owned() else {
            drop(stream);
            continue;
        };
        let Ok(pre_auth_permit) = pre_auth_sem.clone().try_acquire_owned() else {
            drop(stream);
            continue;
        };
        let shared_c = shared.clone();
        let event_rx = event_tx.subscribe();
        let cmd_tx_c = cmd_tx.clone();
        let limiter_c = limiter.clone();
        tokio::spawn(async move {
            let _conn_permit = conn_permit;
            handle_client(stream, shared_c, event_rx, cmd_tx_c, limiter_c, pre_auth_permit).await;
        });
    }
}

async fn handle_client(
    stream: TcpStream,
    shared: SharedState,
    mut event_rx: broadcast::Receiver<BridgeEvent>,
    cmd_tx: mpsc::Sender<WorkerCommand>,
    limiter: Arc<Mutex<PairingLimiter>>,
    pre_auth_permit: tokio::sync::OwnedSemaphorePermit,
) {
    let _ = stream.set_nodelay(true);
    let mut ws_config = WebSocketConfig::default();
    ws_config.max_message_size = Some(MAX_WS_PAYLOAD_BYTES);
    ws_config.max_frame_size = Some(MAX_WS_PAYLOAD_BYTES);
    let ws_stream = match timeout(
        Duration::from_secs(5),
        accept_hdr_async_with_config(
            stream,
            |req: &Request, resp: Response| {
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
            },
            Some(ws_config),
        ),
    )
    .await
    {
        Ok(Ok(ws)) => ws,
        _ => return,
    };

    let (mut sink, mut source) = ws_stream.split();

    if limiter.lock().unwrap().is_locked() {
        let _ = sink
            .send(Message::Close(Some(CloseFrame {
                code: CloseCode::Policy,
                reason: "Too many failed pairing attempts".into(),
            })))
            .await;
        return;
    }

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut code_ok = false;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        match timeout(remaining, source.next()).await {
            Ok(Some(Ok(Message::Ping(data)))) => {
                if sink.send(Message::Pong(data)).await.is_err() {
                    return;
                }
            }
            Ok(Some(Ok(Message::Pong(_)))) => continue,
            Ok(Some(Ok(Message::Text(txt)))) => {
                if let Ok(ClientMessage::Pair { code }) = serde_json::from_str::<ClientMessage>(&txt) {
                    let expected = shared.pairing_code.read().unwrap().clone();
                    code_ok = verify_pairing_code(&expected, &code);
                }
                break;
            }
            _ => break,
        }
    }

    if !code_ok {
        limiter.lock().unwrap().record_failure();
        let _ = sink
            .send(Message::Close(Some(CloseFrame {
                code: CloseCode::Policy,
                reason: "Invalid pairing code".into(),
            })))
            .await;
        return;
    }

    limiter.lock().unwrap().record_success();
    drop(pre_auth_permit);

    let mut pairing_gen_rx = shared.pairing_gen_tx.subscribe();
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
            changed = pairing_gen_rx.changed() => {
                if changed.is_ok() {
                    let _ = sink
                        .send(Message::Close(Some(CloseFrame {
                            code: CloseCode::Policy,
                            reason: "Pairing code rotated".into(),
                        })))
                        .await;
                }
                break;
            }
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
                                let clean_redirect = redirect_uri
                                    .map(|u| u.trim().to_string())
                                    .filter(|u| !u.is_empty());
                                if !is_valid_client_id(&clean_id) {
                                    continue;
                                }
                                if let Some(ref uri) = clean_redirect {
                                    if !is_valid_redirect_uri(uri) {
                                        continue;
                                    }
                                }
                                let _ = cmd_tx.send(WorkerCommand::Configure {
                                    client_id: clean_id,
                                    client_secret,
                                    redirect_uri: clean_redirect,
                                }).await;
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
                                    v.map(|s| sanitize_presence_str(&s, MAX_PRESENCE_FIELD_CHARS))
                                        .filter(|s| !s.is_empty())
                                };
                                let presence = PresenceState {
                                    connected,
                                    mode: sanitize_presence_str(&mode, MAX_PRESENCE_FIELD_CHARS),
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
        assert!(!is_origin_allowed("https://beta.flighteye.org"));
        assert!(is_origin_allowed("http://localhost:5173"));
        assert!(is_origin_allowed("http://localhost:5174"));
        assert!(is_origin_allowed("http://127.0.0.1:5174"));
        assert!(is_origin_allowed("http://[::1]:5174"));
        assert!(!is_origin_allowed("https://flighteye.org/path"));
        assert!(!is_origin_allowed("https://flighteye.org?a=1"));
        assert!(!is_origin_allowed("https://user@flighteye.org"));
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
