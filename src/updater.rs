use reqwest::Client;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
#[cfg(not(windows))]
use std::path::Path;
use std::path::PathBuf;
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

const MAX_UPDATE_BYTES: usize = 100 * 1024 * 1024;
const MAX_MANIFEST_BYTES: usize = 1024 * 1024;
const ALLOWED_DOWNLOAD_HOSTS: [&str; 2] = ["github.com", "objects.githubusercontent.com"];

pub fn is_valid_sha256_hex(s: &str) -> bool {
    let trimmed = s.trim();
    trimmed.len() == 64 && trimmed.chars().all(|c| c.is_ascii_hexdigit())
}

pub fn is_allowed_download_url(raw: &str) -> bool {
    let Ok(parsed) = url::Url::parse(raw.trim()) else {
        return false;
    };
    if parsed.scheme() != "https" || !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    ALLOWED_DOWNLOAD_HOSTS.iter().any(|allowed| host.eq_ignore_ascii_case(allowed))
}

pub fn is_allowed_release_url(raw: &str) -> bool {
    let Ok(parsed) = url::Url::parse(raw.trim()) else {
        return false;
    };
    if parsed.scheme() != "https" || !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    host.eq_ignore_ascii_case("github.com")
        && parsed
            .path()
            .starts_with("/FlightEyeOrg/flighteye-voice-bridge/")
}

fn is_safe_asset_name(name: &str) -> bool {
    !name.is_empty()
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains('\0')
        && !name.contains("..")
}

pub fn is_update_needed(
    local_ver: &str,
    local_sha: &str,
    remote_ver: Option<&str>,
    remote_sha: Option<&str>,
    is_dev_build: bool,
) -> bool {
    let (Some(rv), Some(lv)) = (
        remote_ver.and_then(parse_semver),
        parse_semver(local_ver),
    ) else {
        return false;
    };
    if rv > lv {
        return true;
    }
    if rv < lv {
        return false;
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
    use subtle::ConstantTimeEq;
    let expected = expected_hex.trim().to_ascii_lowercase();
    if !is_valid_sha256_hex(&expected) {
        return Err("Update manifest contains invalid SHA-256 digest".to_string());
    }
    let actual = sha256_hex(bytes);
    if bool::from(actual.as_bytes().ct_eq(expected.as_bytes())) {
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

fn build_download_client(timeout_secs: u64) -> Result<Client, String> {
    let policy = reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 5 {
            return attempt.error("Too many redirects during update download");
        }
        if !is_allowed_download_url(attempt.url().as_str()) {
            return attempt.error("Update redirect target host is not allowed");
        }
        attempt.follow()
    });
    Client::builder()
        .timeout(Duration::from_secs(timeout_secs))
        .redirect(policy)
        .user_agent(format!("flighteye-voice-bridge/{CURRENT_VERSION}"))
        .build()
        .map_err(|e| format!("Failed creating download client: {e}"))
}

async fn read_capped_bytes(resp: &mut reqwest::Response, max_bytes: usize, label: &str) -> Result<Vec<u8>, String> {
    if let Some(len) = resp.content_length() {
        if len > max_bytes as u64 {
            return Err(format!("{label} exceeds maximum allowed size"));
        }
    }
    let mut out = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("Failed reading {label}: {e}"))?
    {
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err(format!("{label} exceeds maximum allowed size"));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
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
    let mut remote_version: Option<String> =
        parse_semver(&release.tag_name).map(|_| release.tag_name.trim().to_string());
    let mut remote_sha: Option<String> = extract_sha_from_body(&release.body);
    let mut remote_tag = release.tag_name.clone();

    let Some(manifest_asset) = release.assets.iter().find(|a| a.name == MANIFEST_ASSET_NAME) else {
        return Err("Update manifest is missing from the release".to_string());
    };
    if !is_allowed_download_url(&manifest_asset.browser_download_url) {
        return Err("Update manifest URL host is not allowed".to_string());
    }
    let dl_client = build_download_client(15)?;
    let mut mresp = dl_client
        .get(&manifest_asset.browser_download_url)
        .send()
        .await
        .map_err(|e| format!("Failed fetching update manifest: {e}"))?;
    if !mresp.status().is_success() {
        return Err(format!("Failed fetching update manifest ({})", mresp.status()));
    }
    let manifest_bytes = read_capped_bytes(&mut mresp, MAX_MANIFEST_BYTES, "update manifest").await?;
    let manifest: UpdateManifest = serde_json::from_slice(&manifest_bytes)
        .map_err(|e| format!("Invalid update manifest JSON: {e}"))?;

    if let Some(v) = manifest.version.filter(|s| !s.trim().is_empty()) {
        remote_version = Some(v);
    }
    if let Some(s) = manifest.sha.filter(|s| is_valid_hex_sha(s)) {
        remote_sha = Some(s.to_ascii_lowercase());
    }
    if let Some(t) = manifest.tag.filter(|s| !s.trim().is_empty()) {
        remote_tag = t;
    }
    let Some(entry) = manifest.assets.get(&asset_name) else {
        return Err("Update manifest is missing entry for this platform".to_string());
    };
    let Some(hash) = entry
        .sha256
        .as_deref()
        .map(str::trim)
        .filter(|h| is_valid_sha256_hex(h))
        .map(|h| h.to_ascii_lowercase())
    else {
        return Err("Update manifest is missing a valid SHA-256 checksum".to_string());
    };
    let asset_sha256 = Some(hash);
    if asset_url.is_empty() {
        if let Some(url) = entry.url.as_ref().filter(|u| !u.trim().is_empty()) {
            asset_url = url.clone();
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

    if !is_allowed_download_url(&asset_url) {
        return Err("Update download URL is missing or uses a disallowed host".to_string());
    }

    let release_url = if is_allowed_release_url(&release.html_url) {
        release.html_url
    } else {
        RELEASES_PAGE_URL.to_string()
    };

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
        release_url,
        notes,
        asset_name,
        asset_url,
        asset_sha256,
    }))
}

pub async fn download_update_bytes(_http: &Client, info: &UpdateInfo) -> Result<Vec<u8>, String> {
    if !is_allowed_download_url(&info.asset_url) {
        return Err("Update download URL must use HTTPS on an allowed GitHub host".to_string());
    }
    if !is_safe_asset_name(&info.asset_name) {
        return Err("Update asset name is invalid".to_string());
    }
    let Some(expected) = info
        .asset_sha256
        .as_deref()
        .map(str::trim)
        .filter(|h| is_valid_sha256_hex(h))
    else {
        return Err("Update manifest is missing a valid SHA-256 checksum".to_string());
    };
    let dl_client = build_download_client(120)?;
    let mut resp = dl_client
        .get(&info.asset_url)
        .send()
        .await
        .map_err(|e| format!("Update download failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Update download failed ({})", resp.status()));
    }
    let bytes = read_capped_bytes(&mut resp, MAX_UPDATE_BYTES, "update download").await?;
    if bytes.is_empty() {
        return Err("Downloaded update file is empty".to_string());
    }
    verify_sha256(&bytes, expected)?;
    Ok(bytes)
}

fn create_private_staging_dir() -> Result<PathBuf, String> {
    let dir = std::env::temp_dir().join(format!(
        "flighteye-voice-bridge-update-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let mut builder = fs::DirBuilder::new();
    builder.recursive(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(&dir)
        .map_err(|e| format!("Failed creating private staging directory: {e}"))?;
    Ok(dir)
}

#[cfg(windows)]
pub fn apply_update_and_prepare_restart(bytes: &[u8], info: &UpdateInfo) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const DETACHED_PROCESS: u32 = 0x0000_0008;

    if !is_safe_asset_name(&info.asset_name) {
        return Err("Update asset name is invalid".to_string());
    }
    let current_exe = std::env::current_exe()
        .map_err(|e| format!("Could not locate current executable: {e}"))?;
    let stage_dir = create_private_staging_dir()?;
    let staged_exe = stage_dir.join(&info.asset_name);
    fs::write(&staged_exe, bytes).map_err(|e| format!("Failed saving update file: {e}"))?;

    let script_path = stage_dir.join("apply-update.ps1");
    let pid = std::process::id().to_string();
    let script = "\
$ErrorActionPreference = 'Stop'\n\
$pidToWait = [int]$env:FE_UPD_PID\n\
$src = $env:FE_UPD_SRC\n\
$dst = $env:FE_UPD_DST\n\
try { Wait-Process -Id $pidToWait -Timeout 60 -ErrorAction SilentlyContinue } catch {}\n\
$copied = $false\n\
for ($i = 0; $i -lt 30; $i++) {\n\
  try {\n\
    Copy-Item -LiteralPath $src -Destination $dst -Force\n\
    $copied = $true\n\
    break\n\
  } catch {\n\
    Start-Sleep -Milliseconds 300\n\
  }\n\
}\n\
Remove-Item -LiteralPath $src -Force -ErrorAction SilentlyContinue\n\
if ($copied) {\n\
  Start-Process -FilePath $dst\n\
} else {\n\
  exit 1\n\
}\n";
    fs::write(&script_path, script).map_err(|e| format!("Failed writing updater script: {e}"))?;

    Command::new(crate::system::windows_powershell_exe())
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
        .env("FE_UPD_PID", pid)
        .env("FE_UPD_SRC", staged_exe.as_os_str())
        .env("FE_UPD_DST", current_exe.as_os_str())
        .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS)
        .spawn()
        .map_err(|e| format!("Failed starting updater helper: {e}"))?;

    Ok(())
}

#[cfg(target_os = "macos")]
pub fn apply_update_and_prepare_restart(bytes: &[u8], info: &UpdateInfo) -> Result<(), String> {
    use std::process::Command;

    if !is_safe_asset_name(&info.asset_name) {
        return Err("Update asset name is invalid".to_string());
    }
    let stage_dir = create_private_staging_dir()?;
    let dmg_path = stage_dir.join(&info.asset_name);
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
    let mount_point = stage_dir.join("dmg-mount");
    let _ = fs::create_dir_all(&mount_point);
    let script_path = stage_dir.join("apply-update.sh");
    let esc = |p: &Path| p.to_string_lossy().replace('\'', "'\\''");
    let script = format!(
        "#!/bin/sh\n\
         set -e\n\
         PID={pid}\n\
         DMG='{dmg}'\n\
         MNT='{mnt}'\n\
         DST='{dst}'\n\
         BAK=\"$DST.bak\"\n\
         TMP_APP=\"$DST.new\"\n\
         WAITED=0\n\
         while kill -0 \"$PID\" 2>/dev/null; do\n\
           WAITED=$((WAITED + 1))\n\
           if [ \"$WAITED\" -ge 300 ]; then exit 1; fi\n\
           sleep 0.2\n\
         done\n\
         hdiutil attach \"$DMG\" -mountpoint \"$MNT\" -nobrowse -readonly -quiet\n\
         rm -rf \"$TMP_APP\"\n\
         ditto \"$MNT/FlightEye Voice Bridge.app\" \"$TMP_APP\"\n\
         hdiutil detach \"$MNT\" -quiet || true\n\
         rm -rf \"$BAK\"\n\
         if [ -e \"$DST\" ]; then mv \"$DST\" \"$BAK\"; fi\n\
         if ! mv \"$TMP_APP\" \"$DST\"; then\n\
           if [ -e \"$BAK\" ]; then mv \"$BAK\" \"$DST\"; fi\n\
           exit 1\n\
         fi\n\
         rm -rf \"$BAK\"\n\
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
fn validate_tar_archive(archive_path: &Path) -> Result<(), String> {
    use std::process::Command;

    let list_output = Command::new("tar")
        .args(["-tzf"])
        .arg(archive_path)
        .output()
        .map_err(|e| format!("Failed inspecting update archive: {e}"))?;
    if !list_output.status.success() {
        return Err("Failed inspecting update archive".to_string());
    }
    let names = String::from_utf8_lossy(&list_output.stdout);
    for entry in names.lines() {
        if entry.is_empty()
            || entry.starts_with('/')
            || entry.contains('\\')
            || entry.contains('\0')
            || entry.split('/').any(|seg| seg == "..")
        {
            return Err("Update archive contains unsafe entry path".to_string());
        }
    }

    let verbose_output = Command::new("tar")
        .args(["-tvzf"])
        .arg(archive_path)
        .output()
        .map_err(|e| format!("Failed inspecting update archive entries: {e}"))?;
    if !verbose_output.status.success() {
        return Err("Failed inspecting update archive entries".to_string());
    }
    let listing = String::from_utf8_lossy(&verbose_output.stdout);
    for line in listing.lines() {
        let Some(first) = line.chars().next() else {
            continue;
        };
        if first != '-' && first != 'd' {
            return Err("Update archive contains disallowed link or special file".to_string());
        }
    }
    Ok(())
}

#[cfg(all(not(windows), not(target_os = "macos")))]
pub fn apply_update_and_prepare_restart(bytes: &[u8], info: &UpdateInfo) -> Result<(), String> {
    use std::process::Command;

    if !is_safe_asset_name(&info.asset_name) {
        return Err("Update asset name is invalid".to_string());
    }
    let stage_dir = create_private_staging_dir()?;
    let archive_path = stage_dir.join(&info.asset_name);
    fs::write(&archive_path, bytes).map_err(|e| format!("Failed saving update archive: {e}"))?;

    validate_tar_archive(&archive_path)?;

    let current_exe = std::env::current_exe()
        .map_err(|e| format!("Could not locate current executable: {e}"))?;
    let extract_dir = stage_dir.join("extract");
    fs::create_dir_all(&extract_dir)
        .map_err(|e| format!("Failed creating extraction directory: {e}"))?;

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
    let meta = fs::symlink_metadata(&src_bin)
        .map_err(|_| "Update archive is missing executable".to_string())?;
    if !meta.file_type().is_file() {
        return Err("Extracted update binary is not a regular file".to_string());
    }

    let pid = std::process::id();
    let script_path = stage_dir.join("apply-update.sh");
    let esc = |p: &Path| p.to_string_lossy().replace('\'', "'\\''");
    let script = format!(
        "#!/bin/sh\n\
         set -e\n\
         PID={pid}\n\
         SRC='{src}'\n\
         DST='{dst}'\n\
         ARCHIVE='{archive}'\n\
         WAITED=0\n\
         while kill -0 \"$PID\" 2>/dev/null; do\n\
           WAITED=$((WAITED + 1))\n\
           if [ \"$WAITED\" -ge 300 ]; then exit 1; fi\n\
           sleep 0.2\n\
         done\n\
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
        assert!(verify_sha256(data, "abcd").is_err());
    }

    #[test]
    fn validates_update_urls_and_downgrades() {
        assert!(is_allowed_download_url("https://github.com/FlightEyeOrg/flighteye-voice-bridge/releases/download/v0.1.0/flighteye-voice-bridge.exe"));
        assert!(is_allowed_download_url("https://objects.githubusercontent.com/abc/bin"));
        assert!(!is_allowed_download_url("http://github.com/FlightEyeOrg/flighteye-voice-bridge/releases/download/v0.1.0/bin"));
        assert!(!is_allowed_download_url("https://evil.example/bin"));
        assert!(!is_allowed_download_url("https://user@github.com/bin"));
        assert!(is_allowed_release_url("https://github.com/FlightEyeOrg/flighteye-voice-bridge/releases/latest"));
        assert!(!is_allowed_release_url("https://github.com/other/repo"));
        let sha_a = "1111111111111111111111111111111111111111";
        let sha_b = "2222222222222222222222222222222222222222";
        assert!(!is_update_needed("0.1.0", sha_a, None, Some(sha_b), false));
        assert!(!is_update_needed("0.1.0", sha_a, Some("latest"), Some(sha_b), false));
    }
}
