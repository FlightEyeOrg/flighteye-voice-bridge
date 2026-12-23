use directories::ProjectDirs;
use keyring::Entry;
use rand::Rng;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

pub const DEFAULT_WS_PORT: u16 = 53135;
pub const DEFAULT_REDIRECT_URI: &str = "http://127.0.0.1:53134/callback";
const KEYRING_SERVICE: &str = "flighteye-voice-bridge";
const KEYRING_TOKENS_USER: &str = "discord-oauth-tokens";
const KEYRING_SECRET_USER: &str = "discord-client-secret";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub client_id: Option<String>,
    pub redirect_uri: String,
    pub pairing_code: String,
    pub ws_port: u16,
    #[serde(default)]
    pub auto_start_enabled: bool,
    #[serde(default)]
    pub desktop_shortcut_enabled: bool,
    #[serde(default)]
    pub startup_prompt_completed: bool,
    #[serde(default)]
    pub auto_update_enabled: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            client_id: None,
            redirect_uri: DEFAULT_REDIRECT_URI.to_string(),
            pairing_code: generate_pairing_code(),
            ws_port: DEFAULT_WS_PORT,
            auto_start_enabled: false,
            desktop_shortcut_enabled: false,
            startup_prompt_completed: false,
            auto_update_enabled: false,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct StoredTokens {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_at: u64,
    pub client_id: String,
}

impl std::fmt::Debug for StoredTokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredTokens")
            .field("access_token", &"[REDACTED]")
            .field("refresh_token", &self.refresh_token.as_ref().map(|_| "[REDACTED]"))
            .field("expires_at", &self.expires_at)
            .field("client_id", &self.client_id)
            .finish()
    }
}

pub fn generate_pairing_code() -> String {
    let mut rng = rand::thread_rng();
    let num: u32 = rng.gen_range(0..1_000_000);
    format!("{:06}", num)
}

pub fn config_path() -> Option<PathBuf> {
    let dirs = ProjectDirs::from("org", "FlightEye", "FlightEyeVoiceBridge")?;
    Some(dirs.config_dir().join("config.json"))
}

pub fn load_config() -> AppConfig {
    let Some(path) = config_path() else {
        return AppConfig::default();
    };
    let Ok(raw) = fs::read_to_string(&path) else {
        let cfg = AppConfig::default();
        let _ = save_config(&cfg);
        return cfg;
    };
    match serde_json::from_str::<AppConfig>(&raw) {
        Ok(mut cfg) => {
            if cfg.pairing_code.len() != 6 || !cfg.pairing_code.chars().all(|c| c.is_ascii_digit()) {
                cfg.pairing_code = generate_pairing_code();
                let _ = save_config(&cfg);
            }
            if cfg.redirect_uri.trim().is_empty() {
                cfg.redirect_uri = DEFAULT_REDIRECT_URI.to_string();
            }
            if cfg.ws_port == 0 {
                cfg.ws_port = DEFAULT_WS_PORT;
            }
            cfg
        }
        Err(_) => {
            let cfg = AppConfig::default();
            let _ = save_config(&cfg);
            cfg
        }
    }
}

pub fn save_config(cfg: &AppConfig) -> Result<(), String> {
    let path = config_path().ok_or_else(|| "Unable to determine config directory".to_string())?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Create config dir failed: {e}"))?;
    }
    let json = serde_json::to_string_pretty(cfg).map_err(|e| format!("Serialize config failed: {e}"))?;
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut file = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(&path)
            .map_err(|e| format!("Write config failed: {e}"))?;
        file.write_all(json.as_bytes())
            .map_err(|e| format!("Write config failed: {e}"))?;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
        Ok(())
    }
    #[cfg(not(unix))]
    {
        fs::write(&path, json).map_err(|e| format!("Write config failed: {e}"))
    }
}

pub fn load_tokens() -> Option<StoredTokens> {
    let entry = Entry::new(KEYRING_SERVICE, KEYRING_TOKENS_USER).ok()?;
    let raw = entry.get_password().ok()?;
    serde_json::from_str(&raw).ok()
}

pub fn save_tokens(tokens: &StoredTokens) -> Result<(), String> {
    let entry = Entry::new(KEYRING_SERVICE, KEYRING_TOKENS_USER)
        .map_err(|e| format!("Keyring init failed: {e}"))?;
    let json = serde_json::to_string(tokens).map_err(|e| format!("Serialize tokens failed: {e}"))?;
    entry
        .set_password(&json)
        .map_err(|e| format!("Keyring store failed: {e}"))
}

pub fn clear_tokens() {
    if let Ok(entry) = Entry::new(KEYRING_SERVICE, KEYRING_TOKENS_USER) {
        let _ = entry.delete_credential();
    }
}

pub fn load_client_secret() -> Option<String> {
    let entry = Entry::new(KEYRING_SERVICE, KEYRING_SECRET_USER).ok()?;
    entry.get_password().ok().filter(|s| !s.trim().is_empty())
}

pub fn save_client_secret(secret: Option<&str>) -> Result<(), String> {
    let entry = Entry::new(KEYRING_SERVICE, KEYRING_SECRET_USER)
        .map_err(|e| format!("Keyring init failed: {e}"))?;
    match secret.map(str::trim).filter(|s| !s.is_empty()) {
        Some(value) => entry
            .set_password(value)
            .map_err(|e| format!("Keyring store failed: {e}")),
        None => {
            let _ = entry.delete_credential();
            Ok(())
        }
    }
}

pub fn clear_all_credentials() {
    clear_tokens();
    let _ = save_client_secret(None);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairing_code_is_six_digits() {
        for _ in 0..100 {
            let code = generate_pairing_code();
            assert_eq!(code.len(), 6);
            assert!(code.chars().all(|c| c.is_ascii_digit()));
        }
    }

    #[test]
    fn legacy_config_defaults_startup_flags() {
        let raw = r#"{"client_id":null,"redirect_uri":"http://127.0.0.1:53134/callback","pairing_code":"123456","ws_port":53135}"#;
        let cfg: AppConfig = serde_json::from_str(raw).expect("valid legacy config");
        assert!(!cfg.auto_start_enabled);
        assert!(!cfg.desktop_shortcut_enabled);
        assert!(!cfg.startup_prompt_completed);
        assert!(!cfg.auto_update_enabled);
    }
}
