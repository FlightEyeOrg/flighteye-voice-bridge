use crate::config::config_path;
use std::fs;
use std::path::{Path, PathBuf};

#[cfg(windows)]
pub const APP_ICON_BYTES: &[u8] = include_bytes!("../assets/flighteye.ico");
pub const APP_ICON_PNG_BYTES: &[u8] = include_bytes!("../assets/flighteye.png");
#[cfg(windows)]
pub const SHORTCUT_NAME: &str = "FlightEye Voice Bridge.lnk";
pub const NOTIFICATION_TITLE: &str = "FlightEye Voice Bridge";
#[cfg(windows)]
const APP_USER_MODEL_ID: &str = "FlightEye.VoiceBridge";
#[cfg(windows)]
const AUMID_REG_PATH: &str = "Software\\Classes\\AppUserModelId\\FlightEye.VoiceBridge";
#[cfg(windows)]
const USER_SHELL_FOLDERS_PATH: &str =
    "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\User Shell Folders";

#[cfg(windows)]
const RUN_KEY_PATH: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
#[cfg(windows)]
const RUN_VALUE_NAME: &str = "FlightEyeVoiceBridge";

#[cfg(any(target_os = "macos", test))]
const MACOS_LAUNCH_AGENT_LABEL: &str = "org.flighteye.voicebridge";
#[cfg(target_os = "macos")]
const MACOS_DESKTOP_SHORTCUT_NAME: &str = "FlightEye Voice Bridge.app";

#[cfg(target_os = "linux")]
const LINUX_DESKTOP_ENTRY_NAME: &str = "flighteye-voice-bridge.desktop";

pub fn auto_start_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "Open at login on macOS"
    } else if cfg!(target_os = "linux") {
        "Start automatically at login"
    } else {
        "Start automatically with Windows"
    }
}

pub fn build_command_value(exe_path: &Path, arg: &str) -> String {
    format!("\"{}\" {}", exe_path.display(), arg)
}

pub fn should_skip_splash<I, S>(args: I) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    args.into_iter().any(|arg| {
        let lower = arg.as_ref().trim().to_ascii_lowercase();
        lower == "--autostart" || lower == "--silent"
    })
}

#[cfg(windows)]
pub fn ensure_icon_file() -> Option<PathBuf> {
    let dir = config_path()?.parent()?.to_path_buf();
    fs::create_dir_all(&dir).ok()?;
    let icon_path = dir.join("flighteye.ico");
    let needs_write = match fs::read(&icon_path) {
        Ok(existing) => existing != APP_ICON_BYTES,
        Err(_) => true,
    };
    if needs_write {
        fs::write(&icon_path, APP_ICON_BYTES).ok()?;
    }
    Some(icon_path)
}

pub fn startup_tray_notification_body_for(os: &str) -> &'static str {
    match os {
        "windows" => {
            "FlightEye is running in the system tray (located in the bottom-right corner of the taskbar, possibly under the ^ hidden icons arrow)."
        }
        "macos" => {
            "FlightEye is running in the menu bar (located in the top-right corner of the screen near the clock)."
        }
        "linux" => {
            "FlightEye is running in the system tray (located in the panel indicator area, typically top-right or bottom-right)."
        }
        _ => "FlightEye is running in the system tray.",
    }
}

pub fn startup_tray_notification_body() -> &'static str {
    startup_tray_notification_body_for(std::env::consts::OS)
}

#[cfg(any(windows, test))]
fn expand_windows_env_vars(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after_start = &rest[start + 1..];
        if let Some(end) = after_start.find('%') {
            let var_name = &after_start[..end];
            if !var_name.is_empty() {
                if let Some(val) = std::env::var_os(var_name) {
                    out.push_str(&val.to_string_lossy());
                    rest = &after_start[end + 1..];
                    continue;
                }
            }
            out.push('%');
            out.push_str(var_name);
            out.push('%');
            rest = &after_start[end + 1..];
        } else {
            out.push('%');
            rest = after_start;
            break;
        }
    }
    out.push_str(rest);
    out
}

#[cfg(any(windows, target_os = "linux", test))]
fn ensure_png_icon_file() -> Option<PathBuf> {
    let dir = config_path()?.parent()?.to_path_buf();
    fs::create_dir_all(&dir).ok()?;
    let icon_path = dir.join("flighteye.png");
    let needs_write = match fs::read(&icon_path) {
        Ok(existing) => existing != APP_ICON_PNG_BYTES,
        Err(_) => true,
    };
    if needs_write {
        fs::write(&icon_path, APP_ICON_PNG_BYTES).ok()?;
    }
    Some(icon_path)
}

#[cfg(any(target_os = "macos", test))]
fn escape_xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(any(target_os = "macos", test))]
fn resolve_macos_app_bundle(exe_path: &Path) -> Option<PathBuf> {
    for ancestor in exe_path.ancestors() {
        if ancestor.extension().and_then(|e| e.to_str()) == Some("app") {
            return Some(ancestor.to_path_buf());
        }
    }
    None
}

#[cfg(any(target_os = "macos", test))]
fn build_macos_launch_agent_plist(exe_path: &Path) -> String {
    let exe = escape_xml(&exe_path.to_string_lossy());
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{MACOS_LAUNCH_AGENT_LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{exe}</string>
    <string>--autostart</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <false/>
</dict>
</plist>
"#
    )
}

#[cfg(windows)]
pub fn windows_powershell_exe() -> PathBuf {
    let root = std::env::var_os("SystemRoot")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    root.join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe")
}

#[cfg(any(target_os = "linux", test))]
fn strip_desktop_line_breaks(value: &str) -> String {
    value
        .chars()
        .filter(|c| *c != '\r' && *c != '\n' && *c != '\0')
        .collect()
}

#[cfg(any(target_os = "linux", test))]
fn escape_desktop_exec_arg(value: &str) -> String {
    let clean = strip_desktop_line_breaks(value);
    let mut out = String::with_capacity(clean.len() + 2);
    out.push('"');
    for ch in clean.chars() {
        match ch {
            '\\' | '"' | '$' | '`' => {
                out.push('\\');
                out.push(ch);
            }
            '%' => out.push_str("%%"),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

#[cfg(any(target_os = "linux", test))]
fn build_linux_desktop_entry(exe_path: &Path, icon_path: Option<&Path>, autostart: bool) -> String {
    let exe_quoted = escape_desktop_exec_arg(&exe_path.to_string_lossy());
    let exec_line = if autostart {
        format!("{exe_quoted} --autostart")
    } else {
        exe_quoted
    };
    let icon_line = icon_path
        .map(|p| format!("Icon={}\n", strip_desktop_line_breaks(&p.to_string_lossy())))
        .unwrap_or_default();
    let autostart_line = if autostart {
        "X-GNOME-Autostart-enabled=true\n"
    } else {
        ""
    };
    format!(
        "[Desktop Entry]\nType=Application\nVersion=1.0\nName=FlightEye Voice Bridge\nComment=Local Discord RPC tray bridge for ScopeEye\nExec={exec_line}\n{icon_line}Terminal=false\nCategories=Utility;Network;\nStartupNotify=false\n{autostart_line}"
    )
}

#[cfg(any(target_os = "linux", test))]
fn parse_xdg_desktop_dir(content: &str, home: &Path) -> Option<PathBuf> {
    for raw_line in content.lines() {
        let line = raw_line.trim();
        let Some(rest) = line.strip_prefix("XDG_DESKTOP_DIR=") else {
            continue;
        };
        let unquoted = rest.trim().trim_matches('"');
        if unquoted.is_empty() {
            return None;
        }
        if let Some(sub) = unquoted.strip_prefix("$HOME/") {
            return Some(home.join(sub));
        }
        if unquoted == "$HOME" {
            return Some(home.to_path_buf());
        }
        return Some(PathBuf::from(unquoted));
    }
    None
}

#[cfg(windows)]
fn to_wide(value: &str) -> Vec<u16> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    OsStr::new(value).encode_wide().chain(Some(0)).collect()
}

#[cfg(windows)]
fn set_reg_sz(subkey: &str, name: Option<&str>, value: &str) -> Result<(), String> {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE,
        REG_OPTION_NON_VOLATILE, REG_SZ,
    };

    let subkey_w = to_wide(subkey);
    let mut hkey: HKEY = std::ptr::null_mut();
    let status = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            subkey_w.as_ptr(),
            0,
            std::ptr::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            std::ptr::null(),
            &mut hkey,
            std::ptr::null_mut(),
        )
    };
    if status != ERROR_SUCCESS {
        return Err(format!("RegCreateKeyExW failed for {subkey}: {status}"));
    }

    let name_w = name.map(to_wide);
    let name_ptr = name_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr());
    let value_w = to_wide(value);
    let byte_len = (value_w.len() * std::mem::size_of::<u16>()) as u32;
    let write_status = unsafe {
        RegSetValueExW(
            hkey,
            name_ptr,
            0,
            REG_SZ,
            value_w.as_ptr() as *const u8,
            byte_len,
        )
    };
    unsafe {
        RegCloseKey(hkey);
    }
    if write_status != ERROR_SUCCESS {
        return Err(format!("RegSetValueExW failed for {subkey}: {write_status}"));
    }
    Ok(())
}

#[cfg(windows)]
fn delete_reg_value(subkey: &str, name: &str) -> Result<(), String> {
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE,
    };

    let subkey_w = to_wide(subkey);
    let mut hkey: HKEY = std::ptr::null_mut();
    let status = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey_w.as_ptr(), 0, KEY_SET_VALUE, &mut hkey) };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    if status != ERROR_SUCCESS {
        return Err(format!("RegOpenKeyExW failed for {subkey}: {status}"));
    }
    let name_w = to_wide(name);
    let del_status = unsafe { RegDeleteValueW(hkey, name_w.as_ptr()) };
    unsafe {
        RegCloseKey(hkey);
    }
    if del_status != ERROR_SUCCESS && del_status != ERROR_FILE_NOT_FOUND {
        return Err(format!("RegDeleteValueW failed for {subkey}: {del_status}"));
    }
    Ok(())
}

#[cfg(windows)]
fn reg_value_exists(subkey: &str, name: &str) -> bool {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE,
    };

    let subkey_w = to_wide(subkey);
    let mut hkey: HKEY = std::ptr::null_mut();
    let status = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey_w.as_ptr(), 0, KEY_QUERY_VALUE, &mut hkey) };
    if status != ERROR_SUCCESS {
        return false;
    }
    let name_w = to_wide(name);
    let query_status = unsafe {
        RegQueryValueExW(
            hkey,
            name_w.as_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    unsafe {
        RegCloseKey(hkey);
    }
    query_status == ERROR_SUCCESS
}

#[cfg(windows)]
fn get_reg_sz(subkey: &str, name: &str) -> Option<String> {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE,
        REG_EXPAND_SZ, REG_SZ,
    };

    let subkey_w = to_wide(subkey);
    let mut hkey: HKEY = std::ptr::null_mut();
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey_w.as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut hkey,
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let name_w = to_wide(name);
    let mut val_type = 0u32;
    let mut byte_len = 0u32;
    let size_status = unsafe {
        RegQueryValueExW(
            hkey,
            name_w.as_ptr(),
            std::ptr::null_mut(),
            &mut val_type,
            std::ptr::null_mut(),
            &mut byte_len,
        )
    };
    if size_status != ERROR_SUCCESS || (val_type != REG_SZ && val_type != REG_EXPAND_SZ) || byte_len == 0 {
        unsafe {
            RegCloseKey(hkey);
        }
        return None;
    }
    let u16_len = (byte_len as usize).div_ceil(std::mem::size_of::<u16>());
    let mut buf = vec![0u16; u16_len];
    let read_status = unsafe {
        RegQueryValueExW(
            hkey,
            name_w.as_ptr(),
            std::ptr::null_mut(),
            &mut val_type,
            buf.as_mut_ptr() as *mut u8,
            &mut byte_len,
        )
    };
    unsafe {
        RegCloseKey(hkey);
    }
    if read_status != ERROR_SUCCESS {
        return None;
    }
    let valid_u16 = (byte_len as usize / std::mem::size_of::<u16>()).min(buf.len());
    let mut slice = &buf[..valid_u16];
    while let Some(&0) = slice.last() {
        slice = &slice[..slice.len() - 1];
    }
    let value = String::from_utf16_lossy(slice);
    if value.is_empty() {
        None
    } else {
        Some(value)
    }
}

#[cfg(windows)]
pub fn is_auto_start_enabled() -> bool {
    reg_value_exists(RUN_KEY_PATH, RUN_VALUE_NAME)
}

#[cfg(windows)]
pub fn sync_auto_start_if_enabled(enabled: bool) {
    if !enabled {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let expected = build_command_value(&exe, "--autostart");
    let current = get_reg_sz(RUN_KEY_PATH, RUN_VALUE_NAME);
    if current.as_deref() != Some(expected.as_str()) {
        let _ = set_reg_sz(RUN_KEY_PATH, Some(RUN_VALUE_NAME), &expected);
    }
}

#[cfg(windows)]
fn register_windows_aumid() -> Option<String> {
    let _ = set_reg_sz(AUMID_REG_PATH, Some("DisplayName"), NOTIFICATION_TITLE);
    if let Some(icon_path) = ensure_png_icon_file() {
        let icon_uri = url::Url::from_file_path(&icon_path)
            .ok()
            .map(|u| u.to_string())
            .unwrap_or_else(|| icon_path.to_string_lossy().to_string());
        let _ = set_reg_sz(AUMID_REG_PATH, Some("IconUri"), &icon_uri);
        return Some(icon_uri);
    }
    None
}

#[cfg(windows)]
pub fn send_notification(title: &str, body: &str) {
    let title = title.to_string();
    let body = body.to_string();
    std::thread::spawn(move || {
        use std::os::windows::process::CommandExt;
        use std::process::Command;

        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let icon_uri = register_windows_aumid().unwrap_or_default();
        let script = r#"
$ErrorActionPreference = 'Stop'
[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] | Out-Null
[Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom.XmlDocument, ContentType = WindowsRuntime] | Out-Null
$title = [System.Security.SecurityElement]::Escape($env:FE_NOTIF_TITLE)
$body = [System.Security.SecurityElement]::Escape($env:FE_NOTIF_BODY)
$icon = ''
if ($env:FE_NOTIF_ICON) {
    $escapedIcon = [System.Security.SecurityElement]::Escape($env:FE_NOTIF_ICON)
    $icon = "<image placement=`"appLogoOverride`" src=`"$escapedIcon`"/>"
}
$xmlStr = "<toast><visual><binding template=`"ToastGeneric`"><text>$title</text><text>$body</text>$icon</binding></visual></toast>"
$xml = New-Object Windows.Data.Xml.Dom.XmlDocument
$xml.LoadXml($xmlStr)
$toast = [Windows.UI.Notifications.ToastNotification]::new($xml)
try {
    $notifier = [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier($env:FE_NOTIF_AUMID)
    $notifier.Show($toast)
} catch {
    $fallbackId = '{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\WindowsPowerShell\v1.0\powershell.exe'
    $notifier = [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier($fallbackId)
    $notifier.Show($toast)
}
"#;
        let _ = Command::new(windows_powershell_exe())
            .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", script])
            .env("FE_NOTIF_TITLE", title)
            .env("FE_NOTIF_BODY", body)
            .env("FE_NOTIF_ICON", icon_uri)
            .env("FE_NOTIF_AUMID", APP_USER_MODEL_ID)
            .creation_flags(CREATE_NO_WINDOW)
            .output();
    });
}

#[cfg(windows)]
pub fn send_startup_notification() {
    send_notification(NOTIFICATION_TITLE, startup_tray_notification_body());
}

#[cfg(target_os = "macos")]
fn macos_home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

#[cfg(target_os = "macos")]
fn macos_launch_agent_path() -> Option<PathBuf> {
    Some(
        macos_home_dir()?
            .join("Library")
            .join("LaunchAgents")
            .join(format!("{MACOS_LAUNCH_AGENT_LABEL}.plist")),
    )
}

#[cfg(target_os = "macos")]
pub fn is_auto_start_enabled() -> bool {
    macos_launch_agent_path()
        .map(|p| p.exists())
        .unwrap_or(false)
}

#[cfg(target_os = "macos")]
pub fn sync_auto_start_if_enabled(enabled: bool) {
    if !enabled {
        return;
    }
    let Some(path) = macos_launch_agent_path() else {
        return;
    };
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let expected = build_macos_launch_agent_plist(&exe);
    let current = fs::read_to_string(&path).ok();
    if current.as_deref() != Some(expected.as_str()) {
        let _ = set_auto_start(true);
    }
}

#[cfg(target_os = "macos")]
pub fn send_notification(title: &str, body: &str) {
    let title = title.to_string();
    let body = body.to_string();
    std::thread::spawn(move || {
        let _ = std::process::Command::new("osascript")
            .args([
                "-e",
                "on run argv\ndisplay notification (item 2 of argv) with title (item 1 of argv)\nend run",
                &title,
                &body,
            ])
            .output();
    });
}

#[cfg(target_os = "macos")]
pub fn send_startup_notification() {
    send_notification(NOTIFICATION_TITLE, startup_tray_notification_body());
}

#[cfg(target_os = "macos")]
pub fn set_auto_start(enabled: bool) -> Result<(), String> {
    let path = macos_launch_agent_path()
        .ok_or_else(|| "Unable to determine LaunchAgents directory".to_string())?;
    if enabled {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("Create LaunchAgents dir failed: {e}"))?;
        }
        let exe = std::env::current_exe().map_err(|e| format!("current_exe failed: {e}"))?;
        let plist = build_macos_launch_agent_plist(&exe);
        fs::write(&path, plist).map_err(|e| format!("Write LaunchAgent failed: {e}"))
    } else if path.exists() {
        fs::remove_file(&path).map_err(|e| format!("Remove LaunchAgent failed: {e}"))
    } else {
        Ok(())
    }
}

#[cfg(target_os = "macos")]
fn macos_desktop_shortcut_path() -> Option<PathBuf> {
    Some(macos_home_dir()?.join("Desktop").join(MACOS_DESKTOP_SHORTCUT_NAME))
}

#[cfg(target_os = "macos")]
pub fn desktop_shortcut_exists() -> bool {
    macos_desktop_shortcut_path()
        .map(|p| fs::symlink_metadata(p).is_ok())
        .unwrap_or(false)
}

#[cfg(target_os = "macos")]
fn remove_macos_shortcut(path: &Path) -> Result<(), String> {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return Ok(());
    };
    if meta.file_type().is_symlink() || meta.is_file() {
        fs::remove_file(path).map_err(|e| format!("Remove Desktop shortcut failed: {e}"))
    } else {
        fs::remove_dir_all(path).map_err(|e| format!("Remove Desktop shortcut app failed: {e}"))
    }
}

#[cfg(target_os = "macos")]
pub fn set_desktop_shortcut(enabled: bool) -> Result<(), String> {
    let path = macos_desktop_shortcut_path()
        .ok_or_else(|| "Unable to determine Desktop directory".to_string())?;
    if !enabled {
        return remove_macos_shortcut(&path);
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Create Desktop dir failed: {e}"))?;
    }
    remove_macos_shortcut(&path)?;
    let exe = std::env::current_exe().map_err(|e| format!("current_exe failed: {e}"))?;
    if let Some(bundle) = resolve_macos_app_bundle(&exe) {
        std::os::unix::fs::symlink(&bundle, &path)
            .map_err(|e| format!("Create Desktop app alias failed: {e}"))
    } else {
        use std::os::unix::fs::PermissionsExt;
        let contents = path.join("Contents");
        let macos_dir = contents.join("MacOS");
        fs::create_dir_all(&macos_dir).map_err(|e| format!("Create app wrapper failed: {e}"))?;
        let plist = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleExecutable</key>
  <string>launcher</string>
  <key>CFBundleIdentifier</key>
  <string>org.flighteye.voicebridge.shortcut</string>
  <key>CFBundleName</key>
  <string>FlightEye Voice Bridge</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>LSUIElement</key>
  <true/>
</dict>
</plist>
"#;
        fs::write(contents.join("Info.plist"), plist)
            .map_err(|e| format!("Write wrapper Info.plist failed: {e}"))?;
        let escaped_exe = exe.to_string_lossy().replace('\'', "'\\''");
        let script = format!("#!/bin/sh\nexec '{escaped_exe}' \"$@\"\n");
        let launcher = macos_dir.join("launcher");
        fs::write(&launcher, script).map_err(|e| format!("Write wrapper launcher failed: {e}"))?;
        fs::set_permissions(&launcher, fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("chmod wrapper launcher failed: {e}"))
    }
}

#[cfg(target_os = "linux")]
fn linux_home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

#[cfg(target_os = "linux")]
fn linux_config_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| Some(linux_home_dir()?.join(".config")))
}

#[cfg(target_os = "linux")]
fn linux_autostart_path() -> Option<PathBuf> {
    Some(
        linux_config_dir()?
            .join("autostart")
            .join(LINUX_DESKTOP_ENTRY_NAME),
    )
}

#[cfg(target_os = "linux")]
fn resolve_linux_desktop_dir() -> Option<PathBuf> {
    let home = linux_home_dir()?;
    if let Some(cfg_dir) = linux_config_dir() {
        let user_dirs = cfg_dir.join("user-dirs.dirs");
        if let Ok(content) = fs::read_to_string(user_dirs) {
            if let Some(dir) = parse_xdg_desktop_dir(&content, &home) {
                return Some(dir);
            }
        }
    }
    Some(home.join("Desktop"))
}

#[cfg(target_os = "linux")]
pub fn is_auto_start_enabled() -> bool {
    linux_autostart_path()
        .map(|p| p.exists())
        .unwrap_or(false)
}

#[cfg(target_os = "linux")]
pub fn sync_auto_start_if_enabled(enabled: bool) {
    if !enabled {
        return;
    }
    let Some(path) = linux_autostart_path() else {
        return;
    };
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let icon = ensure_png_icon_file();
    let expected = build_linux_desktop_entry(&exe, icon.as_deref(), true);
    let current = fs::read_to_string(&path).ok();
    if current.as_deref() != Some(expected.as_str()) {
        let _ = set_auto_start(true);
    }
}

#[cfg(target_os = "linux")]
pub fn send_notification(title: &str, body: &str) {
    let title = title.to_string();
    let body = body.to_string();
    std::thread::spawn(move || {
        let mut cmd = std::process::Command::new("notify-send");
        cmd.arg(format!("--app-name={NOTIFICATION_TITLE}"))
            .arg("--expire-time=6000");
        if let Some(icon) = ensure_png_icon_file() {
            cmd.arg(format!("--icon={}", icon.display()));
        }
        let _ = cmd.arg("--").arg(&title).arg(&body).output();
    });
}

#[cfg(target_os = "linux")]
pub fn send_startup_notification() {
    send_notification(NOTIFICATION_TITLE, startup_tray_notification_body());
}

#[cfg(target_os = "linux")]
pub fn set_auto_start(enabled: bool) -> Result<(), String> {
    let path = linux_autostart_path()
        .ok_or_else(|| "Unable to determine autostart directory".to_string())?;
    if enabled {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("Create autostart dir failed: {e}"))?;
        }
        let exe = std::env::current_exe().map_err(|e| format!("current_exe failed: {e}"))?;
        let icon = ensure_png_icon_file();
        let entry = build_linux_desktop_entry(&exe, icon.as_deref(), true);
        fs::write(&path, entry).map_err(|e| format!("Write autostart entry failed: {e}"))
    } else if path.exists() {
        fs::remove_file(&path).map_err(|e| format!("Remove autostart entry failed: {e}"))
    } else {
        Ok(())
    }
}

#[cfg(target_os = "linux")]
pub fn desktop_shortcut_exists() -> bool {
    resolve_linux_desktop_dir()
        .map(|dir| dir.join(LINUX_DESKTOP_ENTRY_NAME).exists())
        .unwrap_or(false)
}

#[cfg(target_os = "linux")]
pub fn set_desktop_shortcut(enabled: bool) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;

    let desktop_dir = resolve_linux_desktop_dir()
        .ok_or_else(|| "Unable to determine Desktop directory".to_string())?;
    let path = desktop_dir.join(LINUX_DESKTOP_ENTRY_NAME);
    if enabled {
        fs::create_dir_all(&desktop_dir).map_err(|e| format!("Create Desktop dir failed: {e}"))?;
        let exe = std::env::current_exe().map_err(|e| format!("current_exe failed: {e}"))?;
        let icon = ensure_png_icon_file();
        let entry = build_linux_desktop_entry(&exe, icon.as_deref(), false);
        fs::write(&path, entry).map_err(|e| format!("Write Desktop shortcut failed: {e}"))?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("chmod Desktop shortcut failed: {e}"))
    } else if path.exists() {
        fs::remove_file(&path).map_err(|e| format!("Remove Desktop shortcut failed: {e}"))
    } else {
        Ok(())
    }
}

#[cfg(windows)]
pub fn set_auto_start(enabled: bool) -> Result<(), String> {
    if enabled {
        let exe = std::env::current_exe().map_err(|e| format!("current_exe failed: {e}"))?;
        let run_cmd = build_command_value(&exe, "--autostart");
        set_reg_sz(RUN_KEY_PATH, Some(RUN_VALUE_NAME), &run_cmd)
    } else {
        delete_reg_value(RUN_KEY_PATH, RUN_VALUE_NAME)
    }
}

#[cfg(windows)]
fn resolve_desktop_dir() -> Option<PathBuf> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    if let Some(raw) = get_reg_sz(USER_SHELL_FOLDERS_PATH, "Desktop") {
        let expanded = expand_windows_env_vars(&raw);
        let path = PathBuf::from(expanded);
        if path.is_dir() {
            return Some(path);
        }
    }

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let output = Command::new(windows_powershell_exe())
        .args(["-NoProfile", "-NonInteractive", "-Command", "[Environment]::GetFolderPath('Desktop')"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if path.is_empty() {
        None
    } else {
        Some(PathBuf::from(path))
    }
}

#[cfg(windows)]
pub fn desktop_shortcut_exists() -> bool {
    resolve_desktop_dir()
        .map(|dir| dir.join(SHORTCUT_NAME).exists())
        .unwrap_or(false)
}

#[cfg(windows)]
pub fn set_desktop_shortcut(enabled: bool) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let exe = std::env::current_exe().map_err(|e| format!("current_exe failed: {e}"))?;
    let work_dir = exe
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let icon_path = ensure_icon_file()
        .map(|p| format!("{},0", p.display()))
        .unwrap_or_else(|| format!("{},0", exe.display()));

    let script = r#"
$ErrorActionPreference = 'Stop'
$desktop = [Environment]::GetFolderPath('Desktop')
$lnkPath = Join-Path $desktop $env:FE_SHORTCUT_NAME
if ($env:FE_ACTION -eq 'create') {
    $ws = New-Object -ComObject WScript.Shell
    $sc = $ws.CreateShortcut($lnkPath)
    $sc.TargetPath = $env:FE_EXE_PATH
    $sc.WorkingDirectory = $env:FE_WORK_DIR
    $sc.Description = 'FlightEye Voice Bridge for ScopeEye'
    $sc.IconLocation = $env:FE_ICON_PATH
    $sc.Save()
} else {
    if (Test-Path -LiteralPath $lnkPath) {
        Remove-Item -LiteralPath $lnkPath -Force
    }
}
"#;

    let action = if enabled { "create" } else { "remove" };
    let output = Command::new(windows_powershell_exe())
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("FE_ACTION", action)
        .env("FE_SHORTCUT_NAME", SHORTCUT_NAME)
        .env("FE_EXE_PATH", exe.as_os_str())
        .env("FE_WORK_DIR", work_dir.as_os_str())
        .env("FE_ICON_PATH", icon_path)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Shortcut command failed: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            format!("Shortcut script exited with {}", output.status)
        } else {
            stderr
        });
    }
    Ok(())
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub fn is_auto_start_enabled() -> bool {
    false
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub fn sync_auto_start_if_enabled(_enabled: bool) {}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub fn send_notification(_title: &str, _body: &str) {}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub fn send_startup_notification() {}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub fn set_auto_start(_enabled: bool) -> Result<(), String> {
    Ok(())
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub fn desktop_shortcut_exists() -> bool {
    false
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub fn set_desktop_shortcut(_enabled: bool) -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_value_quotes_executable() {
        let cmd = build_command_value(Path::new(r"C:\Program Files\FlightEye\bridge.exe"), "--autostart");
        assert_eq!(cmd, r#""C:\Program Files\FlightEye\bridge.exe" --autostart"#);
    }

    #[test]
    fn skips_splash_for_autostart_flags() {
        assert!(should_skip_splash(["--autostart"]));
        assert!(should_skip_splash(["--silent"]));
        assert!(should_skip_splash(["--AUTOSTART"]));
        assert!(!should_skip_splash(Vec::<String>::new()));
        assert!(!should_skip_splash(["--verbose"]));
    }

    #[test]
    fn builds_valid_macos_plist_with_xml_escaping() {
        let plist = build_macos_launch_agent_plist(Path::new("/Applications/FlightEye & Co.app/Contents/MacOS/flighteye-voice-bridge"));
        assert!(plist.contains("<string>org.flighteye.voicebridge</string>"));
        assert!(plist.contains("FlightEye &amp; Co.app"));
        assert!(plist.contains("<string>--autostart</string>"));
        assert!(plist.contains("<key>RunAtLoad</key>\n  <true/>"));
    }

    #[test]
    fn resolves_macos_app_bundle_path() {
        let exe = Path::new("/Applications/FlightEye Voice Bridge.app/Contents/MacOS/flighteye-voice-bridge");
        assert_eq!(
            resolve_macos_app_bundle(exe),
            Some(PathBuf::from("/Applications/FlightEye Voice Bridge.app"))
        );
        assert_eq!(resolve_macos_app_bundle(Path::new("/usr/local/bin/flighteye-voice-bridge")), None);
    }

    #[test]
    fn builds_linux_desktop_entry_for_autostart_and_shortcut() {
        let autostart = build_linux_desktop_entry(
            Path::new("/opt/flight eye/flighteye-voice-bridge"),
            Some(Path::new("/home/u/.config/flighteye.png")),
            true,
        );
        assert!(autostart.contains("Exec=\"/opt/flight eye/flighteye-voice-bridge\" --autostart\n"));
        assert!(autostart.contains("Icon=/home/u/.config/flighteye.png\n"));
        assert!(autostart.contains("X-GNOME-Autostart-enabled=true\n"));

        let shortcut = build_linux_desktop_entry(Path::new("/opt/bin/bridge"), None, false);
        assert!(shortcut.contains("Exec=\"/opt/bin/bridge\"\n"));
        assert!(!shortcut.contains("X-GNOME-Autostart-enabled"));
    }

    #[test]
    fn parses_xdg_user_dirs_desktop() {
        let home = Path::new("/home/pilot");
        let sample = "XDG_DOWNLOAD_DIR=\"$HOME/Downloads\"\nXDG_DESKTOP_DIR=\"$HOME/Escritorio\"\n";
        assert_eq!(parse_xdg_desktop_dir(sample, home), Some(PathBuf::from("/home/pilot/Escritorio")));
        let abs = "XDG_DESKTOP_DIR=\"/mnt/desktop\"\n";
        assert_eq!(parse_xdg_desktop_dir(abs, home), Some(PathBuf::from("/mnt/desktop")));
    }

    #[test]
    fn icon_png_and_autostart_label_are_present() {
        assert!(!APP_ICON_PNG_BYTES.is_empty());
        assert!(!auto_start_label().is_empty());
        let _ = ensure_png_icon_file;
    }

    #[test]
    fn startup_notification_includes_os_location_in_parentheses() {
        for os in ["windows", "macos", "linux"] {
            let body = startup_tray_notification_body_for(os);
            assert!(body.contains("FlightEye"), "missing FlightEye for {os}");
            assert!(body.contains('(') && body.contains(')'), "missing parenthesized location for {os}");
        }
        assert!(startup_tray_notification_body_for("windows").to_lowercase().contains("taskbar"));
        assert!(startup_tray_notification_body_for("macos").to_lowercase().contains("menu bar"));
        assert!(startup_tray_notification_body_for("linux").to_lowercase().contains("panel"));
    }

    #[test]
    fn expands_windows_env_vars_in_shell_folder_path() {
        let key = "FE_TEST_DESKTOP_ROOT";
        std::env::set_var(key, r"C:\Users\Pilot");
        assert_eq!(
            expand_windows_env_vars(r"%FE_TEST_DESKTOP_ROOT%\Desktop"),
            r"C:\Users\Pilot\Desktop"
        );
        std::env::remove_var(key);
        assert_eq!(
            expand_windows_env_vars(r"%FE_UNKNOWN_VAR_XYZ%\Desktop"),
            r"%FE_UNKNOWN_VAR_XYZ%\Desktop"
        );
    }
}
