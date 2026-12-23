use crate::auth::{
    build_authenticate_command, build_authorize_command, exchange_code, generate_pkce, now_unix,
    refresh_tokens,
};
use crate::bridge_ws::{SharedState, WorkerCommand};
use crate::config::{
    clear_all_credentials, clear_tokens, load_client_secret, load_tokens, save_client_secret,
    save_config, save_tokens, AppConfig,
};
use crate::ipc::{
    connect_discord_ipc, handshake, read_frame, write_frame, IpcStream, OP_CLOSE, OP_FRAME,
    OP_PING, OP_PONG,
};
use crate::rpc_events::{
    cmd_get_selected_voice_channel, cmd_get_voice_settings, cmd_set_activity,
    cmd_set_voice_settings, cmd_subscribe, cmd_unsubscribe, parse_voice_settings, BridgeEvent,
    PresenceState, VoiceTracker, CHANNEL_VOICE_EVENTS,
};
use reqwest::Client;
use serde_json::Value;
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tokio::sync::{broadcast, mpsc};
use tokio::time::{sleep, timeout};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayState {
    Disconnected,
    NeedsSetup,
    Connected,
    UpdateRequired,
}

fn emit_event(shared: &SharedState, tx: &broadcast::Sender<BridgeEvent>, evt: BridgeEvent) {
    match &evt {
        BridgeEvent::Status { .. } => {
            *shared.last_status.write().unwrap() = evt.clone();
        }
        BridgeEvent::VoiceSnapshot { .. } => {
            *shared.last_snapshot.write().unwrap() = evt.clone();
        }
        BridgeEvent::VoiceSettings { .. } => {
            *shared.last_voice_settings.write().unwrap() = evt.clone();
        }
        _ => {}
    }
    let _ = tx.send(evt);
}

#[allow(clippy::too_many_arguments)]
fn emit_status(
    shared: &SharedState,
    tx: &broadcast::Sender<BridgeEvent>,
    tray_tx: &tokio::sync::watch::Sender<TrayState>,
    discord_connected: bool,
    authorized: bool,
    needs_setup: bool,
    needs_client_secret: bool,
    tracker: &VoiceTracker,
    error: Option<String>,
) {
    let next_tray = if shared.update_required.read().unwrap().is_some() {
        TrayState::UpdateRequired
    } else if discord_connected && authorized {
        TrayState::Connected
    } else if needs_setup || !authorized {
        TrayState::NeedsSetup
    } else {
        TrayState::Disconnected
    };
    let _ = tray_tx.send(next_tray);
    emit_event(
        shared,
        tx,
        BridgeEvent::Status {
            discord_connected,
            authorized,
            needs_setup,
            needs_client_secret,
            self_user_id: tracker.self_user_id.clone(),
            channel_id: tracker.channel_id.clone(),
            channel_name: tracker.channel_name.clone(),
            error,
        },
    );
}

async fn read_nonce_response(stream: &mut IpcStream, expected_nonce: &str) -> Result<Value, String> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err("Timed out waiting for Discord response".to_string());
        }
        let (op, msg) = timeout(remaining, read_frame(stream))
            .await
            .map_err(|_| "Timed out waiting for Discord response".to_string())??;
        if op == OP_CLOSE {
            return Err("Discord closed IPC connection".to_string());
        }
        if op == OP_PING {
            let _ = write_frame(stream, OP_PONG, &msg).await;
            continue;
        }
        if op != OP_FRAME {
            continue;
        }
        if msg.get("nonce").and_then(Value::as_str) == Some(expected_nonce) {
            if msg.get("evt").and_then(Value::as_str) == Some("ERROR") {
                let err_msg = msg
                    .pointer("/data/message")
                    .and_then(Value::as_str)
                    .unwrap_or("Discord RPC error");
                return Err(err_msg.to_string());
            }
            return Ok(msg);
        }
    }
}

async fn subscribe_channel_events(stream: &mut IpcStream, channel_id: &str) -> Result<(), String> {
    for evt in CHANNEL_VOICE_EVENTS {
        write_frame(stream, OP_FRAME, &cmd_subscribe(evt, Some(channel_id))).await?;
    }
    Ok(())
}

async fn unsubscribe_channel_events(stream: &mut IpcStream, channel_id: &str) -> Result<(), String> {
    for evt in CHANNEL_VOICE_EVENTS {
        write_frame(stream, OP_FRAME, &cmd_unsubscribe(evt, Some(channel_id))).await?;
    }
    Ok(())
}

fn update_shared_presence(shared: &SharedState, mut next: PresenceState) -> (PresenceState, bool) {
    let mut guard = shared.last_presence.write().unwrap();
    let changed_session = guard.session_key() != next.session_key();
    let changed_any = changed_session
        || guard.freq != next.freq
        || guard.fir != next.fir
        || guard.fir_aircraft_count != next.fir_aircraft_count
        || guard.total_aircraft_count != next.total_aircraft_count;
    next.started_at = if changed_session || guard.started_at == 0 {
        now_unix()
    } else {
        guard.started_at
    };
    *guard = next.clone();
    (next, changed_any)
}

fn apply_configure_cmd(
    cfg: &Arc<RwLock<AppConfig>>,
    client_id: String,
    client_secret: Option<String>,
    redirect_uri: Option<String>,
) -> (bool, Option<String>) {
    let prev_id = {
        let mut c = cfg.write().unwrap();
        let prev = c.client_id.clone();
        c.client_id = Some(client_id.clone());
        if let Some(uri) = redirect_uri
            .map(|u| u.trim().to_string())
            .filter(|u| !u.is_empty())
        {
            c.redirect_uri = uri;
        }
        let _ = save_config(&c);
        prev
    };
    let id_changed = prev_id.as_deref() != Some(client_id.as_str());
    let cleaned_secret = client_secret
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let secret_err = if let Some(secret) = cleaned_secret {
        save_client_secret(Some(secret)).err()
    } else if id_changed {
        save_client_secret(None).err()
    } else {
        None
    };
    clear_tokens();
    (id_changed, secret_err)
}

async fn push_activity(stream: &mut IpcStream, presence: &PresenceState) {
    let (_nonce, payload) = cmd_set_activity(presence);
    let _ = write_frame(stream, OP_FRAME, &payload).await;
}

pub async fn run_worker(
    cfg: Arc<RwLock<AppConfig>>,
    shared: SharedState,
    event_tx: broadcast::Sender<BridgeEvent>,
    mut cmd_rx: mpsc::Receiver<WorkerCommand>,
    tray_tx: tokio::sync::watch::Sender<TrayState>,
) {
    let http = Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap_or_default();

    let mut tracker = VoiceTracker::default();
    let mut backoff_secs = 1u64;
    let mut auto_authorize = true;
    let mut pending_storage_error: Option<String> = None;

    loop {
        let pending_update = shared.update_required.read().unwrap().clone();
        if let Some(info) = pending_update {
            let (_, snap) = tracker.clear_channel();
            emit_event(&shared, &event_tx, snap);
            emit_event(
                &shared,
                &event_tx,
                BridgeEvent::UpdateRequired {
                    current_version: info.current_version.clone(),
                    latest_version: info.latest_version.clone(),
                    latest_sha: info.latest_sha.clone(),
                    release_url: info.release_url.clone(),
                },
            );
            let label = match info.latest_sha.as_deref() {
                Some(sha) => format!(
                    "Update required: v{} ({sha}). Please update FlightEye Voice Bridge to continue.",
                    info.latest_version
                ),
                None => format!(
                    "Update required: v{}. Please update FlightEye Voice Bridge to continue.",
                    info.latest_version
                ),
            };
            emit_status(
                &shared,
                &event_tx,
                &tray_tx,
                false,
                false,
                false,
                false,
                &tracker,
                Some(label),
            );
            match cmd_rx.recv().await {
                Some(_) => continue,
                None => return,
            }
        }

        let (client_id, redirect_uri) = {
            let c = cfg.read().unwrap();
            (c.client_id.clone(), c.redirect_uri.clone())
        };

        let Some(client_id) = client_id.filter(|s| !s.trim().is_empty()) else {
            let (_, snap) = tracker.clear_channel();
            emit_event(&shared, &event_tx, snap);
            emit_status(
                &shared,
                &event_tx,
                &tray_tx,
                false,
                false,
                true,
                false,
                &tracker,
                pending_storage_error.take(),
            );
            tokio::select! {
                _ = shared.update_notify.notified() => {
                    continue;
                }
                cmd = cmd_rx.recv() => {
                    match cmd {
                        Some(WorkerCommand::Configure {
                            client_id,
                            client_secret,
                            redirect_uri,
                        }) => {
                            let (_, secret_err) = apply_configure_cmd(&cfg, client_id, client_secret, redirect_uri);
                            pending_storage_error = secret_err;
                            auto_authorize = true;
                            backoff_secs = 1;
                        }
                        Some(WorkerCommand::ResetCredentials) => {
                            let mut c = cfg.write().unwrap();
                            c.client_id = None;
                            let _ = save_config(&c);
                            clear_all_credentials();
                            pending_storage_error = None;
                            auto_authorize = false;
                        }
                        Some(WorkerCommand::Authorize) => {
                            auto_authorize = true;
                        }
                        Some(WorkerCommand::Disconnect) => {
                            auto_authorize = false;
                        }
                        Some(WorkerCommand::SetVoiceSettings { .. }) => {}
                        Some(WorkerCommand::SetPresence(p)) => {
                            let _ = update_shared_presence(&shared, p);
                        }
                        Some(WorkerCommand::UpdateRequired) => {}
                        None => return,
                    }
                }
            }
            continue;
        };

        let mut stream = match connect_discord_ipc().await {
            Ok(s) => s,
            Err(e) => {
                let (_, snap) = tracker.clear_channel();
                emit_event(&shared, &event_tx, snap);
                emit_status(
                    &shared,
                    &event_tx,
                    &tray_tx,
                    false,
                    false,
                    false,
                    false,
                    &tracker,
                    pending_storage_error.take().or_else(|| Some(format!("Discord Desktop not detected ({e})"))),
                );
                tokio::select! {
                    _ = shared.update_notify.notified() => {
                        continue;
                    }
                    cmd = cmd_rx.recv() => {
                        let (reset_backoff, secret_err) = handle_offline_cmd(cmd, &cfg, &shared, &mut auto_authorize);
                        if secret_err.is_some() {
                            pending_storage_error = secret_err;
                        }
                        if reset_backoff {
                            backoff_secs = 1;
                        }
                    }
                    _ = sleep(Duration::from_secs(backoff_secs)) => {
                        backoff_secs = (backoff_secs * 2).min(10);
                    }
                }
                continue;
            }
        };

        backoff_secs = 1;

        if let Err(e) = handshake(&mut stream, &client_id).await {
            let bad_client = e.to_lowercase().contains("invalid client id");
            emit_status(
                &shared,
                &event_tx,
                &tray_tx,
                true,
                false,
                bad_client,
                false,
                &tracker,
                Some(format!("Handshake failed: {e}")),
            );
            tokio::select! {
                _ = shared.update_notify.notified() => {
                    continue;
                }
                cmd = cmd_rx.recv() => {
                    let (reset_backoff, secret_err) = handle_offline_cmd(cmd, &cfg, &shared, &mut auto_authorize);
                    if secret_err.is_some() {
                        pending_storage_error = secret_err;
                    }
                    if reset_backoff {
                        backoff_secs = 1;
                    }
                }
                _ = sleep(Duration::from_secs(backoff_secs.max(4))) => {
                    backoff_secs = (backoff_secs.max(4) * 2).min(15);
                }
            }
            continue;
        }

        backoff_secs = 1;

        let initial_presence = shared.last_presence.read().unwrap().clone();
        push_activity(&mut stream, &initial_presence).await;

        let mut client_secret = load_client_secret();
        let mut needs_client_secret = false;
        let mut active_token: Option<String> = None;
        let mut last_error: Option<String> = pending_storage_error.take();

        if let Some(stored) = load_tokens().filter(|t| t.client_id == client_id) {
            if stored.expires_at > now_unix() + 30 {
                active_token = Some(stored.access_token);
            } else if let Some(rt) = stored.refresh_token {
                match refresh_tokens(&http, &client_id, client_secret.as_deref(), &rt).await {
                    Ok(fresh) => {
                        if let Err(e) = save_tokens(&fresh) {
                            last_error = Some(e);
                        }
                        active_token = Some(fresh.access_token);
                    }
                    Err(err) => {
                        if err.is_fatal {
                            clear_tokens();
                        } else {
                            last_error = Some(err.message);
                            auto_authorize = false;
                        }
                    }
                }
            }
        }

        let mut pipe_broken = false;
        let mut reconfig_needed = false;

        while active_token.is_none() && !pipe_broken && !reconfig_needed {
            if auto_authorize {
                auto_authorize = false;
                let pkce = generate_pkce();
                let (nonce, auth_cmd) = build_authorize_command(&client_id, &pkce.challenge);
                if let Err(e) = write_frame(&mut stream, OP_FRAME, &auth_cmd).await {
                    last_error = Some(e);
                    pipe_broken = true;
                    break;
                }
                emit_status(
                    &shared,
                    &event_tx,
                    &tray_tx,
                    true,
                    false,
                    false,
                    needs_client_secret,
                    &tracker,
                    Some("Check Discord Desktop and click Authorize...".to_string()),
                );
                match read_nonce_response(&mut stream, &nonce).await {
                    Ok(resp) => {
                        let Some(code) = resp.pointer("/data/code").and_then(Value::as_str) else {
                            last_error = Some("Discord did not return an authorization code".to_string());
                            continue;
                        };
                        match exchange_code(
                            &http,
                            &client_id,
                            client_secret.as_deref(),
                            code,
                            &pkce.verifier,
                            "",
                        )
                        .await
                        {
                            Ok(tokens) => {
                                last_error = save_tokens(&tokens).err();
                                active_token = Some(tokens.access_token);
                                break;
                            }
                            Err(e) => {
                                let low = e.message.to_lowercase();
                                if low.contains("client_secret") || low.contains("invalid_client") {
                                    needs_client_secret = true;
                                }
                                if low.contains("redirect_uri") {
                                    match exchange_code(
                                        &http,
                                        &client_id,
                                        client_secret.as_deref(),
                                        code,
                                        &pkce.verifier,
                                        &redirect_uri,
                                    )
                                    .await
                                    {
                                        Ok(tokens) => {
                                            last_error = save_tokens(&tokens).err();
                                            active_token = Some(tokens.access_token);
                                            break;
                                        }
                                        Err(e2) => {
                                            let low2 = e2.message.to_lowercase();
                                            if low2.contains("client_secret") || low2.contains("invalid_client") {
                                                needs_client_secret = true;
                                            }
                                            last_error = Some(e2.message);
                                        }
                                    }
                                } else {
                                    last_error = Some(e.message);
                                }
                            }
                        }
                    }
                    Err(e) => {
                        if e.contains("closed IPC") || e.contains("IPC read") || e.contains("IPC write") {
                            last_error = Some(e);
                            pipe_broken = true;
                            break;
                        }
                        last_error = Some(format!("Authorization failed: {e}"));
                    }
                }
            }

            if active_token.is_some() {
                break;
            }

            emit_status(
                &shared,
                &event_tx,
                &tray_tx,
                true,
                false,
                needs_client_secret,
                needs_client_secret,
                &tracker,
                last_error.clone(),
            );

            loop {
                tokio::select! {
                    _ = shared.update_notify.notified() => {
                        reconfig_needed = true;
                        break;
                    }
                    frame = read_frame(&mut stream) => {
                        match frame {
                            Ok((OP_CLOSE, _)) | Err(_) => {
                                pipe_broken = true;
                                break;
                            }
                            Ok((OP_PING, payload)) => {
                                let _ = write_frame(&mut stream, OP_PONG, &payload).await;
                            }
                            Ok(_) => {}
                        }
                    }
                    cmd = cmd_rx.recv() => {
                        match cmd {
                            Some(WorkerCommand::Authorize) => {
                                client_secret = load_client_secret();
                                auto_authorize = true;
                                break;
                            }
                            Some(WorkerCommand::Configure { client_id: new_id, client_secret: new_secret, redirect_uri: new_uri }) => {
                                let (id_changed, secret_err) = apply_configure_cmd(&cfg, new_id, new_secret, new_uri);
                                if secret_err.is_some() {
                                    pending_storage_error = secret_err.clone();
                                    last_error = secret_err;
                                }
                                client_secret = load_client_secret();
                                auto_authorize = true;
                                if id_changed {
                                    reconfig_needed = true;
                                }
                                break;
                            }
                            Some(WorkerCommand::ResetCredentials) => {
                                {
                                    let mut c = cfg.write().unwrap();
                                    c.client_id = None;
                                    let _ = save_config(&c);
                                }
                                clear_all_credentials();
                                auto_authorize = false;
                                reconfig_needed = true;
                                break;
                            }
                            Some(WorkerCommand::Disconnect) => {
                                clear_tokens();
                                auto_authorize = false;
                                last_error = Some("Disconnected".to_string());
                                break;
                            }
                            Some(WorkerCommand::SetVoiceSettings { .. }) => {}
                            Some(WorkerCommand::SetPresence(p)) => {
                                let (updated, changed) = update_shared_presence(&shared, p);
                                if changed {
                                    push_activity(&mut stream, &updated).await;
                                }
                            }
                            Some(WorkerCommand::UpdateRequired) => {
                                reconfig_needed = true;
                                break;
                            }
                            None => return,
                        }
                    }
                }
            }
        }

        if pipe_broken || reconfig_needed {
            if pipe_broken {
                emit_status(
                    &shared,
                    &event_tx,
                    &tray_tx,
                    false,
                    false,
                    false,
                    false,
                    &tracker,
                    last_error,
                );
                sleep(Duration::from_secs(3)).await;
            }
            continue;
        }

        let Some(token) = active_token else {
            continue;
        };

        let (auth_nonce, authenticate_cmd) = build_authenticate_command(&token);
        if let Err(e) = write_frame(&mut stream, OP_FRAME, &authenticate_cmd).await {
            emit_status(&shared, &event_tx, &tray_tx, false, false, false, false, &tracker, Some(e));
            continue;
        }
        let auth_resp = match read_nonce_response(&mut stream, &auth_nonce).await {
            Ok(r) => r,
            Err(e) => {
                clear_tokens();
                emit_status(
                    &shared,
                    &event_tx,
                    &tray_tx,
                    true,
                    false,
                    false,
                    false,
                    &tracker,
                    Some(format!("Discord authenticate failed: {e}")),
                );
                sleep(Duration::from_secs(2)).await;
                continue;
            }
        };

        tracker.self_user_id = auth_resp
            .pointer("/data/user/id")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);

        let _ = write_frame(&mut stream, OP_FRAME, &cmd_subscribe("VOICE_CHANNEL_SELECT", None)).await;
        let _ = write_frame(&mut stream, OP_FRAME, &cmd_subscribe("VOICE_SETTINGS_UPDATE", None)).await;
        let (vs_nonce, vs_cmd) = cmd_get_voice_settings();
        if write_frame(&mut stream, OP_FRAME, &vs_cmd).await.is_ok() {
            if let Ok(vs_resp) = read_nonce_response(&mut stream, &vs_nonce).await {
                if let Some(vs_evt) = vs_resp.get("data").and_then(parse_voice_settings) {
                    emit_event(&shared, &event_tx, vs_evt);
                }
            }
        }
        let (vc_nonce, vc_cmd) = cmd_get_selected_voice_channel();
        if write_frame(&mut stream, OP_FRAME, &vc_cmd).await.is_ok() {
            if let Ok(vc_resp) = read_nonce_response(&mut stream, &vc_nonce).await {
                let data = vc_resp.get("data").unwrap_or(&Value::Null);
                let (_, next_id, snap) = tracker.apply_selected_channel(data);
                if let Some(cid) = next_id.as_deref() {
                    let _ = subscribe_channel_events(&mut stream, cid).await;
                }
                emit_event(&shared, &event_tx, snap);
            }
        }

        let current_presence = shared.last_presence.read().unwrap().clone();
        push_activity(&mut stream, &current_presence).await;

        emit_status(
            &shared,
            &event_tx,
            &tray_tx,
            true,
            true,
            false,
            false,
            &tracker,
            last_error.take(),
        );

        let mut pending_channel_nonce: Option<String> = None;

        loop {
            tokio::select! {
                _ = shared.update_notify.notified() => {
                    break;
                }
                frame = read_frame(&mut stream) => {
                    match frame {
                        Ok((OP_CLOSE, _)) | Err(_) => break,
                        Ok((OP_PING, payload)) => {
                            let _ = write_frame(&mut stream, OP_PONG, &payload).await;
                        }
                        Ok((OP_FRAME, msg)) => {
                            let evt = msg.get("evt").and_then(Value::as_str);
                            let nonce = msg.get("nonce").and_then(Value::as_str);
                            if evt == Some("VOICE_CHANNEL_SELECT") {
                                let (vc_nonce, vc_cmd) = cmd_get_selected_voice_channel();
                                if write_frame(&mut stream, OP_FRAME, &vc_cmd).await.is_ok() {
                                    pending_channel_nonce = Some(vc_nonce);
                                }
                            } else if nonce.is_some() && nonce == pending_channel_nonce.as_deref() {
                                pending_channel_nonce = None;
                                if evt == Some("ERROR") {
                                    continue;
                                }
                                let data = msg.get("data").unwrap_or(&Value::Null);
                                let (prev_id, next_id, snap) = tracker.apply_selected_channel(data);
                                if let Some(old_id) = prev_id.as_deref() {
                                    if prev_id != next_id {
                                        let _ = unsubscribe_channel_events(&mut stream, old_id).await;
                                    }
                                }
                                if let Some(new_id) = next_id.as_deref() {
                                    if prev_id != next_id {
                                        let _ = subscribe_channel_events(&mut stream, new_id).await;
                                    }
                                }
                                emit_event(&shared, &event_tx, snap);
                                emit_status(
                                    &shared,
                                    &event_tx,
                                    &tray_tx,
                                    true,
                                    true,
                                    false,
                                    false,
                                    &tracker,
                                    None,
                                );
                            } else if evt == Some("VOICE_SETTINGS_UPDATE") {
                                let data = msg.get("data").unwrap_or(&Value::Null);
                                if let Some(vs_evt) = parse_voice_settings(data) {
                                    emit_event(&shared, &event_tx, vs_evt);
                                }
                            } else if let Some(event_name) = evt {
                                let data = msg.get("data").unwrap_or(&Value::Null);
                                if let Some(out) = tracker.handle_event(event_name, data) {
                                    emit_event(&shared, &event_tx, out);
                                }
                            }
                        }
                        Ok(_) => {}
                    }
                }
                cmd = cmd_rx.recv() => {
                    match cmd {
                        Some(WorkerCommand::Configure { client_id, client_secret, redirect_uri }) => {
                            let (_, secret_err) = apply_configure_cmd(&cfg, client_id, client_secret, redirect_uri);
                            pending_storage_error = secret_err;
                            auto_authorize = true;
                            break;
                        }
                        Some(WorkerCommand::ResetCredentials) => {
                            {
                                let mut c = cfg.write().unwrap();
                                c.client_id = None;
                                let _ = save_config(&c);
                            }
                            clear_all_credentials();
                            auto_authorize = false;
                            break;
                        }
                        Some(WorkerCommand::Disconnect) => {
                            clear_tokens();
                            auto_authorize = false;
                            break;
                        }
                        Some(WorkerCommand::SetVoiceSettings { mute, deaf }) => {
                            let (_nonce, cmd_payload) = cmd_set_voice_settings(mute, deaf);
                            if write_frame(&mut stream, OP_FRAME, &cmd_payload).await.is_err() {
                                break;
                            }
                        }
                        Some(WorkerCommand::SetPresence(p)) => {
                            let (updated, changed) = update_shared_presence(&shared, p);
                            if changed {
                                push_activity(&mut stream, &updated).await;
                            }
                        }
                        Some(WorkerCommand::Authorize) => {
                            auto_authorize = true;
                            break;
                        }
                        Some(WorkerCommand::UpdateRequired) => {
                            break;
                        }
                        None => return,
                    }
                }
            }
        }
    }
}

fn handle_offline_cmd(
    cmd: Option<WorkerCommand>,
    cfg: &Arc<RwLock<AppConfig>>,
    shared: &SharedState,
    auto_authorize: &mut bool,
) -> (bool, Option<String>) {
    match cmd {
        Some(WorkerCommand::Configure {
            client_id,
            client_secret,
            redirect_uri,
        }) => {
            let (_, secret_err) = apply_configure_cmd(cfg, client_id, client_secret, redirect_uri);
            *auto_authorize = true;
            (true, secret_err)
        }
        Some(WorkerCommand::ResetCredentials) => {
            {
                let mut c = cfg.write().unwrap();
                c.client_id = None;
                let _ = save_config(&c);
            }
            clear_all_credentials();
            *auto_authorize = false;
            (true, None)
        }
        Some(WorkerCommand::Authorize) => {
            *auto_authorize = true;
            (true, None)
        }
        Some(WorkerCommand::SetVoiceSettings { .. }) => (false, None),
        Some(WorkerCommand::SetPresence(p)) => {
            let _ = update_shared_presence(shared, p);
            (false, None)
        }
        Some(WorkerCommand::Disconnect) => {
            clear_tokens();
            *auto_authorize = false;
            (false, None)
        }
        Some(WorkerCommand::UpdateRequired) => (true, None),
        None => (false, None),
    }
}
