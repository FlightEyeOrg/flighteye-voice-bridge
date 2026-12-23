use crate::config::StoredTokens;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use rand::RngCore;
use reqwest::Client;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

pub const TOKEN_ENDPOINT: &str = "https://discord.com/api/oauth2/token";
pub const REQUIRED_SCOPES: [&str; 4] = ["identify", "rpc", "rpc.voice.read", "rpc.voice.write"];

#[derive(Debug, Clone)]
pub struct PkcePair {
    pub verifier: String,
    pub challenge: String,
}

#[derive(Debug, Deserialize)]
struct TokenResponse {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: u64,
}

pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn generate_pkce() -> PkcePair {
    let mut raw = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut raw);
    let verifier = URL_SAFE_NO_PAD.encode(raw);
    let challenge = compute_s256_challenge(&verifier);
    PkcePair {
        verifier,
        challenge,
    }
}

pub fn compute_s256_challenge(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(digest)
}

pub fn build_authorize_command(client_id: &str, challenge: &str) -> (String, Value) {
    let nonce = Uuid::new_v4().to_string();
    let payload = json!({
        "cmd": "AUTHORIZE",
        "args": {
            "client_id": client_id,
            "response_type": "code",
            "scopes": REQUIRED_SCOPES,
            "code_challenge": challenge,
            "code_challenge_method": "S256",
        },
        "nonce": nonce,
    });
    (nonce, payload)
}

pub fn build_authenticate_command(access_token: &str) -> (String, Value) {
    let nonce = Uuid::new_v4().to_string();
    let payload = json!({
        "cmd": "AUTHENTICATE",
        "args": {
            "access_token": access_token,
        },
        "nonce": nonce,
    });
    (nonce, payload)
}

#[derive(Debug, Clone)]
pub struct AuthError {
    pub message: String,
    pub is_fatal: bool,
}

impl std::fmt::Display for AuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

fn sanitize_error_text(raw: &str, max_chars: usize) -> String {
    raw.chars()
        .filter(|c| !c.is_control())
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_string()
}

fn build_token_error(action: &str, status: reqwest::StatusCode, text: &str) -> AuthError {
    let parsed_json = serde_json::from_str::<Value>(text).ok();
    let code = parsed_json
        .as_ref()
        .and_then(|v| v.get("error"))
        .and_then(Value::as_str)
        .map(|s| sanitize_error_text(s, 80))
        .filter(|s| !s.is_empty());
    let desc = parsed_json
        .as_ref()
        .and_then(|v| v.get("error_description"))
        .and_then(Value::as_str)
        .map(|s| sanitize_error_text(s, 200))
        .filter(|s| !s.is_empty());
    let is_fatal = status == reqwest::StatusCode::BAD_REQUEST
        || status == reqwest::StatusCode::UNAUTHORIZED
        || matches!(
            code.as_deref(),
            Some("invalid_grant") | Some("invalid_client")
        );
    let detail = match (code.as_deref(), desc.as_deref()) {
        (Some(c), Some(d)) => format!("{c}: {d}"),
        (Some(c), None) => c.to_string(),
        (None, Some(d)) => d.to_string(),
        (None, None) => "request rejected".to_string(),
    };
    AuthError {
        message: format!("Discord {action} failed ({status}): {detail}"),
        is_fatal,
    }
}

pub async fn exchange_code(
    http: &Client,
    client_id: &str,
    client_secret: Option<&str>,
    code: &str,
    verifier: &str,
    redirect_uri: &str,
) -> Result<StoredTokens, AuthError> {
    let mut form: Vec<(&str, &str)> = vec![
        ("client_id", client_id),
        ("grant_type", "authorization_code"),
        ("code", code),
    ];
    let clean_redirect = redirect_uri.trim();
    if !clean_redirect.is_empty() {
        form.push(("redirect_uri", clean_redirect));
    }
    form.push(("code_verifier", verifier));
    if let Some(secret) = client_secret.map(str::trim).filter(|s| !s.is_empty()) {
        form.push(("client_secret", secret));
    }

    let resp = http
        .post(TOKEN_ENDPOINT)
        .form(&form)
        .send()
        .await
        .map_err(|e| AuthError {
            message: format!("Token exchange network error: {e}"),
            is_fatal: false,
        })?;
    let status = resp.status();
    let text = resp.text().await.map_err(|e| AuthError {
        message: format!("Token exchange read error: {e}"),
        is_fatal: false,
    })?;
    if !status.is_success() {
        return Err(build_token_error("token exchange", status, &text));
    }
    let parsed: TokenResponse = serde_json::from_str(&text).map_err(|e| AuthError {
        message: format!("Invalid token JSON: {e}"),
        is_fatal: false,
    })?;
    Ok(StoredTokens {
        access_token: parsed.access_token,
        refresh_token: parsed.refresh_token,
        expires_at: now_unix().saturating_add(parsed.expires_in.saturating_sub(60)),
        client_id: client_id.to_string(),
    })
}

pub async fn refresh_tokens(
    http: &Client,
    client_id: &str,
    client_secret: Option<&str>,
    refresh_token: &str,
) -> Result<StoredTokens, AuthError> {
    let mut form: Vec<(&str, &str)> = vec![
        ("client_id", client_id),
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token),
    ];
    if let Some(secret) = client_secret.map(str::trim).filter(|s| !s.is_empty()) {
        form.push(("client_secret", secret));
    }

    let resp = http
        .post(TOKEN_ENDPOINT)
        .form(&form)
        .send()
        .await
        .map_err(|e| AuthError {
            message: format!("Token refresh network error: {e}"),
            is_fatal: false,
        })?;
    let status = resp.status();
    let text = resp.text().await.map_err(|e| AuthError {
        message: format!("Token refresh read error: {e}"),
        is_fatal: false,
    })?;
    if !status.is_success() {
        return Err(build_token_error("token refresh", status, &text));
    }
    let parsed: TokenResponse = serde_json::from_str(&text).map_err(|e| AuthError {
        message: format!("Invalid refresh JSON: {e}"),
        is_fatal: false,
    })?;
    Ok(StoredTokens {
        access_token: parsed.access_token,
        refresh_token: parsed
            .refresh_token
            .or_else(|| Some(refresh_token.to_string())),
        expires_at: now_unix().saturating_add(parsed.expires_in.saturating_sub(60)),
        client_id: client_id.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_matches_rfc7636_s256_vector() {
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let expected = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
        assert_eq!(compute_s256_challenge(verifier), expected);
    }

    #[test]
    fn authorize_payload_contains_voice_read_scope() {
        let (nonce, cmd) = build_authorize_command("123456", "chal");
        assert!(!nonce.is_empty());
        assert_eq!(cmd["cmd"], "AUTHORIZE");
        assert_eq!(cmd["args"]["client_id"], "123456");
        assert_eq!(cmd["args"]["response_type"], "code");
        assert_eq!(cmd["args"]["code_challenge"], "chal");
        assert_eq!(cmd["args"]["code_challenge_method"], "S256");
        assert!(cmd["args"].get("redirect_uri").is_none());
        let scopes = cmd["args"]["scopes"].as_array().unwrap();
        assert!(scopes.iter().any(|s| s == "rpc.voice.read"));
        assert!(scopes.iter().any(|s| s == "rpc.voice.write"));
    }
}
