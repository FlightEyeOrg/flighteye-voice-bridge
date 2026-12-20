use crate::config::config_path;
use std::fs;
use std::path::{Path, PathBuf};

pub const APP_ICON_BYTES: &[u8] = include_bytes!("../assets/flighteye.ico");
pub const SHORTCUT_NAME: &str = "FlightEye Voice Bridge.lnk";

#[cfg(windows)]
const RUN_KEY_PATH: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
#[cfg(windows)]
const RUN_VALUE_NAME: &str = "FlightEyeVoiceBridge";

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
pub fn is_auto_start_enabled() -> bool {
    reg_value_exists(RUN_KEY_PATH, RUN_VALUE_NAME)
}

#[cfg(not(windows))]
pub fn is_auto_start_enabled() -> bool {
    false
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

#[cfg(not(windows))]
pub fn set_auto_start(_enabled: bool) -> Result<(), String> {
    Ok(())
}

#[cfg(windows)]
fn resolve_desktop_dir() -> Option<PathBuf> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let output = Command::new("powershell.exe")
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

#[cfg(not(windows))]
pub fn desktop_shortcut_exists() -> bool {
    false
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
    let output = Command::new("powershell.exe")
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

#[cfg(not(windows))]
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
}
