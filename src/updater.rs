use reqwest::Client;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const GITHUB_LATEST_RELEASE_URL: &str =
    "https://api.github.com/repos/FlightEyeOrg/flighteye-voice-bridge/releases/latest";
pub const RELEASES_PAGE_URL: &str =
    "https://github.com/FlightEyeOrg/flighteye-voice-bridge/releases/latest";
pub const MANIFEST_ASSET_NAME: &str = "update-manifest.json";
pub const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const CURRENT_BUILD_SHA: &str = env!("FLIGHTEYE_BUILD_SHA");

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub current_version: String,
    pub current_sha: String,
    pub latest_version: String,
    pub latest_sha: Option<String>,
    pub tag: String,
    pub release_url: String,
    pub notes: String,
    pub asset_name: String,
    pub asset_url: String,
    pub asset_sha256: Option<String>,
}

#[derive(Debug, Clone)]
pub enum UpdateCheckOutcome {
    UpToDate,
    UpdateAvailable(UpdateInfo),
}

#[derive(Debug, Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
}

#[derive(Debug, Deserialize)]
struct GithubRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    assets: Vec<GithubAsset>,
}

#[derive(Debug, Deserialize)]
struct ManifestAsset {
    sha256: Option<String>,
    url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UpdateManifest {
    version: Option<String>,
    sha: Option<String>,
    tag: Option<String>,
    #[serde(default)]
    assets: HashMap<String, ManifestAsset>,
}

pub fn short_sha(sha: &str) -> String {
    let trimmed = sha.trim();
    if trimmed.len() >= 7 {
        trimmed[..7].to_string()
    } else {
        trimmed.to_string()
    }
}

pub fn platform_asset_name() -> &'static str {
    #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
    {
        "flighteye-voice-bridge-windows-arm64.exe"
    }
    #[cfg(all(target_os = "windows", not(target_arch = "aarch64")))]
    {
        "flighteye-voice-bridge.exe"
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        "flighteye-voice-bridge-macos-arm64.dmg"
    }
    #[cfg(all(target_os = "macos", not(target_arch = "aarch64")))]
    {
        "flighteye-voice-bridge-macos-x64.dmg"
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        "flighteye-voice-bridge-linux-x64.tar.gz"
    }
}

pub fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let cleaned = raw
        .trim()
        .trim_start_matches(['v', 'V'])
        .split(['-', '+'])
        .next()?;
    let mut parts = cleaned.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

fn is_valid_hex_sha(s: &str) -> bool {
    let trimmed = s.trim();
    trimmed.len() == 40 && trimmed.chars().all(|c| c.is_ascii_hexdigit())
}

pub fn extract_sha_from_body(body: &str) -> Option<String> {
    let mut token = String::new();
    for ch in body.chars() {
        if ch.is_ascii_hexdigit() {
            token.push(ch);
        } else {
            if token.len() == 40 {
                return Some(token.to_ascii_lowercase());
            }
            token.clear();
        }
    }
    if token.len() == 40 {
        Some(token.to_ascii_lowercase())
    } else {
        None
    }
}

pub fn is_update_needed(
    local_ver: &str,
    local_sha: &str,
    remote_ver: Option<&str>,
    remote_sha: Option<&str>,
    is_dev_build: bool,
) -> bool {
    if let (Some(rv), Some(lv)) = (
        remote_ver.and_then(parse_semver),
        parse_semver(local_ver),
    ) {
        if rv > lv {
            return true;
        }
        if rv < lv {
            return false;
        }
    }
    if !is_dev_build {
        if let Some(rsha) = remote_sha.filter(|s| is_valid_hex_sha(s)) {
            if is_valid_hex_sha(local_sha) && !rsha.eq_ignore_ascii_case(local_sha.trim()) {
                return true;
            }
        }
    }
    false
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

pub fn verify_sha256(bytes: &[u8], expected_hex: &str) -> Result<(), String> {
    let expected = expected_hex.trim().to_ascii_lowercase();
    let actual = sha256_hex(bytes);
    if actual == expected {
        Ok(())
    } else {
        Err("Downloaded update checksum verification failed".to_string())
    }
}

pub fn build_http_client(timeout_secs: u64) -> Client {
    Client::builder()
        .timeout(Duration::from_secs(timeout_secs))
        .user_agent(format!("flighteye-voice-bridge/{CURRENT_VERSION}"))
        .build()
        .unwrap_or_default()
}

pub async fn check_for_updates(http: &Client) -> Result<UpdateCheckOutcome, String> {
    let resp = http
        .get(GITHUB_LATEST_RELEASE_URL)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| format!("Update check network error: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("Update check failed ({})", resp.status()));
    }

    let release: GithubRelease = resp
        .json()
        .await
        .map_err(|e| format!("Invalid GitHub release JSON: {e}"))?;

    let asset_name = platform_asset_name().to_string();
    let mut asset_url = release
        .assets
        .iter()
        .find(|a| a.name == asset_name)
        .map(|a| a.browser_download_url.clone())
        .unwrap_or_default();
    let mut asset_sha256: Option<String> = None;
    let mut remote_version: Option<String> =
        parse_semver(&release.tag_name).map(|_| release.tag_name.trim().to_string());
    let mut remote_sha: Option<String> = extract_sha_from_body(&release.body);
    let mut remote_tag = release.tag_name.clone();

    if let Some(manifest_asset) = release.assets.iter().find(|a| a.name == MANIFEST_ASSET_NAME) {
        if let Ok(mresp) = http.get(&manifest_asset.browser_download_url).send().await {
            if mresp.status().is_success() {
                if let Ok(manifest) = mresp.json::<UpdateManifest>().await {
                    if let Some(v) = manifest.version.filter(|s| !s.trim().is_empty()) {
                        remote_version = Some(v);
                    }
                    if let Some(s) = manifest.sha.filter(|s| is_valid_hex_sha(s)) {
                        remote_sha = Some(s.to_ascii_lowercase());
                    }
                    if let Some(t) = manifest.tag.filter(|s| !s.trim().is_empty()) {
                        remote_tag = t;
                    }
                    if let Some(entry) = manifest.assets.get(&asset_name) {
                        if let Some(hash) = entry.sha256.as_ref().filter(|h| !h.trim().is_empty()) {
                            asset_sha256 = Some(hash.trim().to_ascii_lowercase());
                        }
                        if asset_url.is_empty() {
                            if let Some(url) = entry.url.as_ref().filter(|u| !u.trim().is_empty()) {
                                asset_url = url.clone();
                            }
                        }
                    }
                }
            }
        }
    }

    let is_dev_build = cfg!(debug_assertions) || CURRENT_BUILD_SHA.trim() == "dev";
    if !is_update_needed(
        CURRENT_VERSION,
        CURRENT_BUILD_SHA,
        remote_version.as_deref(),
        remote_sha.as_deref(),
        is_dev_build,
    ) {
        return Ok(UpdateCheckOutcome::UpToDate);
    }

    if asset_url.is_empty() {
        asset_url = format!("{RELEASES_PAGE_URL}");
    }

    let notes = release
        .body
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .take(4)
        .collect::<Vec<_>>()
        .join("\n");

    Ok(UpdateCheckOutcome::UpdateAvailable(UpdateInfo {
        current_version: CURRENT_VERSION.to_string(),
        current_sha: short_sha(CURRENT_BUILD_SHA),
        latest_version: remote_version.unwrap_or_else(|| CURRENT_VERSION.to_string()),
        latest_sha: remote_sha.as_deref().map(short_sha),
        tag: remote_tag,
        release_url: if release.html_url.trim().is_empty() {
            RELEASES_PAGE_URL.to_string()
        } else {
            release.html_url
        },
        notes,
        asset_name,
        asset_url,
        asset_sha256,
    }))
}

pub async fn download_update_bytes(http: &Client, info: &UpdateInfo) -> Result<Vec<u8>, String> {
    if !info.asset_url.starts_with("https://") {
        return Err("Update download URL must use HTTPS".to_string());
    }
    let resp = http
        .get(&info.asset_url)
        .send()
        .await
        .map_err(|e| format!("Update download failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Update download failed ({})", resp.status()));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("Failed reading update bytes: {e}"))?;
    if bytes.is_empty() {
        return Err("Downloaded update file is empty".to_string());
    }
    if let Some(expected) = info.asset_sha256.as_deref() {
        verify_sha256(&bytes, expected)?;
    }
    Ok(bytes.to_vec())
}

fn staging_path(file_name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join("flighteye-voice-bridge-update");
    let _ = fs::create_dir_all(&dir);
    dir.join(file_name)
}

#[cfg(windows)]
pub fn apply_update_and_prepare_restart(bytes: &[u8], info: &UpdateInfo) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const DETACHED_PROCESS: u32 = 0x0000_0008;

    let current_exe = std::env::current_exe()
        .map_err(|e| format!("Could not locate current executable: {e}"))?;
    let staged_exe = staging_path(&info.asset_name);
    fs::write(&staged_exe, bytes).map_err(|e| format!("Failed saving update file: {e}"))?;

    let script_path = staging_path("apply-update.ps1");
    let pid = std::process::id();
    let esc = |p: &Path| p.to_string_lossy().replace('\'', "''");
    let script = format!(
        "$ErrorActionPreference = 'Stop'\n\
         $pidToWait = {pid}\n\
         $src = '{src}'\n\
         $dst = '{dst}'\n\
         try {{ Wait-Process -Id $pidToWait -Timeout 30 -ErrorAction SilentlyContinue }} catch {{}}\n\
         $copied = $false\n\
         for ($i = 0; $i -lt 30; $i++) {{\n\
           try {{\n\
             Copy-Item -LiteralPath $src -Destination $dst -Force\n\
             $copied = $true\n\
             break\n\
           }} catch {{\n\
             Start-Sleep -Milliseconds 300\n\
           }}\n\
         }}\n\
         if ($copied) {{\n\
           Remove-Item -LiteralPath $src -Force -ErrorAction SilentlyContinue\n\
           Start-Process -FilePath $dst\n\
         }} else {{\n\
           Start-Process -FilePath $src\n\
         }}\n",
        src = esc(&staged_exe),
        dst = esc(&current_exe),
    );
    fs::write(&script_path, script).map_err(|e| format!("Failed writing updater script: {e}"))?;

    Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(&script_path)
        .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS)
        .spawn()
        .map_err(|e| format!("Failed starting updater helper: {e}"))?;

    Ok(())
}

#[cfg(target_os = "macos")]
pub fn apply_update_and_prepare_restart(bytes: &[u8], info: &UpdateInfo) -> Result<(), String> {
    use std::process::Command;

    let dmg_path = staging_path(&info.asset_name);
    fs::write(&dmg_path, bytes).map_err(|e| format!("Failed saving update DMG: {e}"))?;

    let current_exe = std::env::current_exe()
        .map_err(|e| format!("Could not locate current executable: {e}"))?;
    let app_bundle = current_exe
        .ancestors()
        .find(|p| p.extension().and_then(|e| e.to_str()) == Some("app"))
        .map(Path::to_path_buf);

    let Some(dst_app) = app_bundle else {
        let _ = Command::new("open").arg(&dmg_path).spawn();
        return Err("Opened downloaded DMG. Drag FlightEye Voice Bridge into Applications.".to_string());
    };

    let pid = std::process::id();
    let mount_point = staging_path("dmg-mount");
    let _ = fs::create_dir_all(&mount_point);
    let script_path = staging_path("apply-update.sh");
    let esc = |p: &Path| p.to_string_lossy().replace('\'', "'\\''");
    let script = format!(
        "#!/bin/sh\n\
         set -e\n\
         PID={pid}\n\
         DMG='{dmg}'\n\
         MNT='{mnt}'\n\
         DST='{dst}'\n\
         while kill -0 \"$PID\" 2>/dev/null; do sleep 0.2; done\n\
         hdiutil attach \"$DMG\" -mountpoint \"$MNT\" -nobrowse -readonly -quiet\n\
         TMP_APP=\"$DST.new\"\n\
         rm -rf \"$TMP_APP\"\n\
         ditto \"$MNT/FlightEye Voice Bridge.app\" \"$TMP_APP\"\n\
         hdiutil detach \"$MNT\" -quiet || true\n\
         rm -rf \"$DST\"\n\
         mv \"$TMP_APP\" \"$DST\"\n\
         rm -f \"$DMG\"\n\
         open \"$DST\"\n",
        dmg = esc(&dmg_path),
        mnt = esc(&mount_point),
        dst = esc(&dst_app),
    );
    fs::write(&script_path, script).map_err(|e| format!("Failed writing updater script: {e}"))?;

    Command::new("sh")
        .arg(&script_path)
        .spawn()
        .map_err(|e| format!("Failed starting updater helper: {e}"))?;

    Ok(())
}

#[cfg(all(not(windows), not(target_os = "macos")))]
pub fn apply_update_and_prepare_restart(bytes: &[u8], info: &UpdateInfo) -> Result<(), String> {
    use std::process::Command;

    let archive_path = staging_path(&info.asset_name);
    fs::write(&archive_path, bytes).map_err(|e| format!("Failed saving update archive: {e}"))?;

    let current_exe = std::env::current_exe()
        .map_err(|e| format!("Could not locate current executable: {e}"))?;
    let extract_dir = staging_path("extract");
    let _ = fs::remove_dir_all(&extract_dir);
    let _ = fs::create_dir_all(&extract_dir);

    let status = Command::new("tar")
        .args(["-xzf"])
        .arg(&archive_path)
        .arg("-C")
        .arg(&extract_dir)
        .status()
        .map_err(|e| format!("Failed extracting update archive: {e}"))?;
    if !status.success() {
        return Err("Failed extracting update archive".to_string());
    }

    let src_bin = extract_dir
        .join("flighteye-voice-bridge-linux-x64")
        .join("flighteye-voice-bridge");
    if !src_bin.exists() {
        return Err("Update archive is missing executable".to_string());
    }

    let pid = std::process::id();
    let script_path = staging_path("apply-update.sh");
    let esc = |p: &Path| p.to_string_lossy().replace('\'', "'\\''");
    let script = format!(
        "#!/bin/sh\n\
         set -e\n\
         PID={pid}\n\
         SRC='{src}'\n\
         DST='{dst}'\n\
         ARCHIVE='{archive}'\n\
         while kill -0 \"$PID\" 2>/dev/null; do sleep 0.2; done\n\
         cp \"$SRC\" \"$DST.new\"\n\
         chmod +x \"$DST.new\"\n\
         mv -f \"$DST.new\" \"$DST\"\n\
         rm -f \"$ARCHIVE\"\n\
         nohup \"$DST\" >/dev/null 2>&1 &\n",
        src = esc(&src_bin),
        dst = esc(&current_exe),
        archive = esc(&archive_path),
    );
    fs::write(&script_path, script).map_err(|e| format!("Failed writing updater script: {e}"))?;

    Command::new("sh")
        .arg(&script_path)
        .spawn()
        .map_err(|e| format!("Failed starting updater helper: {e}"))?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_semver_variants() {
        assert_eq!(parse_semver("0.1.0"), Some((0, 1, 0)));
        assert_eq!(parse_semver("v1.2.3"), Some((1, 2, 3)));
        assert_eq!(parse_semver("V2.4"), Some((2, 4, 0)));
        assert_eq!(parse_semver("1.0.0-beta.1"), Some((1, 0, 0)));
        assert_eq!(parse_semver("latest"), None);
    }

    #[test]
    fn extracts_commit_sha_from_release_body() {
        let body = "Automatically built from `main` (`ae2c6a43e8b910c2d4f567890abcdef123456789`) for Windows.";
        assert_eq!(
            extract_sha_from_body(body).as_deref(),
            Some("ae2c6a43e8b910c2d4f567890abcdef123456789")
        );
        assert_eq!(extract_sha_from_body("no hash here"), None);
    }

    #[test]
    fn compares_versions_and_shas() {
        let sha_a = "1111111111111111111111111111111111111111";
        let sha_b = "2222222222222222222222222222222222222222";
        assert!(is_update_needed("0.1.0", sha_a, Some("0.2.0"), Some(sha_a), false));
        assert!(!is_update_needed("0.2.0", sha_a, Some("0.1.0"), Some(sha_b), false));
        assert!(is_update_needed("0.1.0", sha_a, Some("0.1.0"), Some(sha_b), false));
        assert!(!is_update_needed("0.1.0", sha_a, Some("0.1.0"), Some(sha_a), false));
        assert!(!is_update_needed("0.1.0", sha_a, Some("0.1.0"), Some(sha_b), true));
        assert!(is_update_needed("0.1.0", sha_a, Some("0.2.0"), Some(sha_b), true));
    }

    #[test]
    fn verifies_sha256_digest() {
        let data = b"flighteye-voice-bridge";
        let hash = sha256_hex(data);
        assert!(verify_sha256(data, &hash).is_ok());
        assert!(verify_sha256(b"tampered", &hash).is_err());
    }
}
