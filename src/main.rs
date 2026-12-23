#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod auth;
mod bridge_ws;
mod config;
mod ipc;
mod rpc_events;
mod system;
mod worker;

use arboard::Clipboard;
use bridge_ws::{run_bridge_server, SharedState, WorkerCommand};
use config::{generate_pairing_code, load_config, save_config};
use rpc_events::{BridgeEvent, PresenceState};
use serde::Deserialize;
use std::sync::{Arc, RwLock};
use system::{
    auto_start_label, desktop_shortcut_exists, is_auto_start_enabled, send_startup_notification,
    set_auto_start, set_desktop_shortcut, should_skip_splash, sync_auto_start_if_enabled,
    APP_ICON_PNG_BYTES,
};
use tao::dpi::LogicalSize;
use tao::event::{Event, StartCause};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget};
#[cfg(target_os = "macos")]
use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
#[cfg(windows)]
use tao::platform::windows::{WindowBuilderExtWindows, WindowExtWindows};
use tao::window::{Window, WindowBuilder};
use tokio::sync::{broadcast, mpsc, watch};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};
use worker::{run_worker, TrayState};
use wry::{WebView, WebViewBuilder};

const SCOPEYE_URL: &str = "https://flighteye.org/controller";
const DEV_PORTAL_URL: &str = "https://discord.com/developers/applications";
const SPLASH_WIDTH: f64 = 1000.0;
const SPLASH_HEIGHT: f64 = 250.0;
const SETUP_WIDTH: f64 = 420.0;
const SETUP_HEIGHT: f64 = 296.0;
const SPLASH_MP4: &[u8] = include_bytes!("../assets/flighteye-animated-banner.mp4");
const SPLASH_HTML: &str = r#"<!doctype html>
<html>
<head>
<meta charset="utf-8">
<style>
  * { margin: 0; padding: 0; box-sizing: border-box; }
  html, body {
    width: 100vw;
    height: 100vh;
    overflow: hidden;
    background: #f9bd22;
    transition: background-color 220ms ease;
  }
  body.leaving {
    background: #09090b;
  }
  video {
    position: fixed;
    inset: 0;
    width: 100%;
    height: 100%;
    object-fit: cover;
    display: block;
    background: #f9bd22;
    transition: opacity 220ms ease;
  }
  body.leaving video {
    opacity: 0;
  }
</style>
</head>
<body>
<video id="v" autoplay muted playsinline src="/banner.mp4"></video>
<script>
  const v = document.getElementById('v');
  let preloaded = false;
  let leaving = false;
  let sent = false;
  function post(msg) {
    try { window.ipc.postMessage(msg); } catch (_) {}
  }
  function preload() {
    if (preloaded) return;
    preloaded = true;
    post('preload_setup');
  }
  function finish() {
    if (leaving) return;
    leaving = true;
    preload();
    document.body.classList.add('leaving');
    setTimeout(() => {
      if (sent) return;
      sent = true;
      post('ended');
    }, 240);
  }
  v.addEventListener('timeupdate', () => {
    if (v.duration && v.duration - v.currentTime <= 0.6) {
      preload();
    }
  });
  v.addEventListener('ended', finish);
  v.play().catch(() => {});
  window.addEventListener('click', finish);
  setTimeout(finish, 7500);
</script>
</body>
</html>"#;

const SETUP_HTML: &str = r#"<!doctype html>
<html>
<head>
<meta charset="utf-8">
<style>
  * { box-sizing: border-box; user-select: none; -webkit-user-select: none; }
  html, body {
    margin: 0;
    padding: 0;
    width: 100%;
    height: 100%;
    overflow: hidden;
    background: #09090b;
    color: #fafafa;
    font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, Inter, sans-serif;
  }
  .shell {
    width: 100%;
    height: 100%;
    display: flex;
    flex-direction: column;
    border: 1px solid rgba(255, 255, 255, 0.14);
    background: #09090b;
    opacity: 0;
    transform: translateY(6px) scale(0.985);
    transition: opacity 220ms cubic-bezier(0.16, 1, 0.3, 1), transform 220ms cubic-bezier(0.16, 1, 0.3, 1);
  }
  .shell.visible {
    opacity: 1;
    transform: translateY(0) scale(1);
  }
  .header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 16px 18px 14px;
    border-bottom: 1px solid rgba(255, 255, 255, 0.08);
    cursor: default;
  }
  .brand {
    display: flex;
    align-items: center;
    gap: 11px;
  }
  .logo {
    width: 30px;
    height: 30px;
    border-radius: 7px;
    display: block;
    flex-shrink: 0;
  }
  .title {
    font-size: 14px;
    font-weight: 600;
    line-height: 1.2;
    letter-spacing: -0.01em;
    color: #fafafa;
  }
  .subtitle {
    font-size: 11.5px;
    color: #a1a1aa;
    margin-top: 2px;
  }
  .close-btn {
    width: 26px;
    height: 26px;
    border: 1px solid transparent;
    border-radius: 6px;
    background: transparent;
    color: #a1a1aa;
    font-size: 16px;
    line-height: 1;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    cursor: pointer;
    transition: background 120ms ease, color 120ms ease;
  }
  .close-btn:hover {
    background: rgba(255, 255, 255, 0.08);
    color: #fafafa;
  }
  .body {
    flex: 1;
    padding: 16px 18px 12px;
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .option {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 14px;
    padding: 12px 13px;
    border-radius: 9px;
    background: rgba(255, 255, 255, 0.03);
    border: 1px solid rgba(255, 255, 255, 0.09);
    cursor: pointer;
    transition: background 140ms ease, border-color 140ms ease;
  }
  .option:hover {
    background: rgba(255, 255, 255, 0.06);
  }
  .option.active {
    background: rgba(255, 255, 255, 0.075);
    border-color: rgba(255, 255, 255, 0.2);
  }
  .opt-copy {
    min-width: 0;
  }
  .opt-title {
    font-size: 13px;
    font-weight: 500;
    color: #f4f4f5;
    line-height: 1.3;
  }
  .opt-desc {
    font-size: 11.5px;
    color: #a1a1aa;
    margin-top: 2px;
    line-height: 1.35;
  }
  .switch {
    position: relative;
    width: 36px;
    height: 20px;
    flex-shrink: 0;
    border-radius: 999px;
    background: rgba(255, 255, 255, 0.14);
    border: 1px solid rgba(255, 255, 255, 0.16);
    transition: background 160ms ease, border-color 160ms ease;
  }
  .switch::after {
    content: "";
    position: absolute;
    top: 2px;
    left: 2px;
    width: 14px;
    height: 14px;
    border-radius: 999px;
    background: #fafafa;
    transition: transform 160ms cubic-bezier(0.2, 0.8, 0.2, 1), background 160ms ease;
  }
  .option.active .switch {
    background: #f6be00;
    border-color: #f6be00;
  }
  .option.active .switch::after {
    transform: translateX(16px);
    background: #0a0a0a;
  }
  .error {
    display: none;
    font-size: 11px;
    color: #f87171;
    padding: 0 2px;
    line-height: 1.3;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .error.visible { display: block; }
  .footer {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 12px 18px 16px;
  }
  .btn {
    height: 32px;
    padding: 0 14px;
    border-radius: 7px;
    font-size: 12.5px;
    font-weight: 500;
    cursor: pointer;
    border: 1px solid transparent;
    transition: background 120ms ease, opacity 120ms ease, filter 120ms ease;
  }
  .btn:disabled {
    opacity: 0.55;
    cursor: default;
  }
  .btn-ghost {
    background: transparent;
    color: #a1a1aa;
    padding: 0 10px;
  }
  .btn-ghost:hover:not(:disabled) {
    background: rgba(255, 255, 255, 0.06);
    color: #fafafa;
  }
  .btn-primary {
    background: #f6be00;
    color: #0a0a0a;
    font-weight: 600;
    padding: 0 18px;
  }
  .btn-primary:hover:not(:disabled) {
    filter: brightness(1.06);
  }
</style>
</head>
<body>
<div class="shell" id="shell">
  <div class="header" id="dragHeader">
    <div class="brand">
      <img class="logo" src="/icon.png" alt="">
      <div>
        <div class="title">FlightEye Voice Bridge</div>
        <div class="subtitle">Quick setup</div>
      </div>
    </div>
    <button class="close-btn" id="closeBtn" title="Close" aria-label="Close">&times;</button>
  </div>
  <div class="body">
    <div class="option" id="optAuto" role="switch" tabindex="0">
      <div class="opt-copy">
        <div class="opt-title">__AUTO_START_LABEL__</div>
        <div class="opt-desc">Runs quietly in the tray so it's ready for flighteye.org</div>
      </div>
      <div class="switch"></div>
    </div>
    <div class="option" id="optShortcut" role="switch" tabindex="0">
      <div class="opt-copy">
        <div class="opt-title">Add Desktop shortcut</div>
        <div class="opt-desc">Creates a direct access icon on your Desktop</div>
      </div>
      <div class="switch"></div>
    </div>
    <div class="error" id="errorBox"></div>
  </div>
  <div class="footer">
    <button class="btn btn-ghost" id="skipBtn">Not now</button>
    <button class="btn btn-primary" id="saveBtn">Save</button>
  </div>
</div>
<script>
  const state = {
    autoStart: __AUTO_START__,
    desktopShortcut: __DESKTOP_SHORTCUT__,
    busy: false,
  };
  const shell = document.getElementById('shell');
  const optAuto = document.getElementById('optAuto');
  const optShortcut = document.getElementById('optShortcut');
  const saveBtn = document.getElementById('saveBtn');
  const skipBtn = document.getElementById('skipBtn');
  const closeBtn = document.getElementById('closeBtn');
  const errorBox = document.getElementById('errorBox');
  const dragHeader = document.getElementById('dragHeader');

  function post(payload) {
    try {
      window.ipc.postMessage(typeof payload === 'string' ? payload : JSON.stringify(payload));
    } catch (_) {}
  }

  function render() {
    optAuto.classList.toggle('active', state.autoStart);
    optAuto.setAttribute('aria-checked', String(state.autoStart));
    optShortcut.classList.toggle('active', state.desktopShortcut);
    optShortcut.setAttribute('aria-checked', String(state.desktopShortcut));
    saveBtn.disabled = state.busy;
    skipBtn.disabled = state.busy;
    closeBtn.disabled = state.busy;
    saveBtn.textContent = state.busy ? 'Saving...' : 'Save';
  }

  function setError(message) {
    state.busy = false;
    errorBox.textContent = message || '';
    errorBox.classList.toggle('visible', Boolean(message));
    render();
  }

  window.__setPrefsError = setError;
  window.__enter = () => {
    requestAnimationFrame(() => shell.classList.add('visible'));
  };

  function toggleAuto() {
    if (state.busy) return;
    state.autoStart = !state.autoStart;
    render();
  }

  function toggleShortcut() {
    if (state.busy) return;
    state.desktopShortcut = !state.desktopShortcut;
    render();
  }

  function bindToggle(el, fn) {
    el.addEventListener('click', fn);
    el.addEventListener('keydown', (e) => {
      if (e.key === ' ' || e.key === 'Enter') {
        e.preventDefault();
        fn();
      }
    });
  }

  bindToggle(optAuto, toggleAuto);
  bindToggle(optShortcut, toggleShortcut);

  function save() {
    if (state.busy) return;
    state.busy = true;
    errorBox.classList.remove('visible');
    render();
    post({
      type: 'save_prefs',
      autoStart: state.autoStart,
      desktopShortcut: state.desktopShortcut,
    });
  }

  function dismiss() {
    if (state.busy) return;
    post({ type: 'dismiss_prefs' });
  }

  saveBtn.addEventListener('click', save);
  skipBtn.addEventListener('click', dismiss);
  closeBtn.addEventListener('click', dismiss);

  dragHeader.addEventListener('mousedown', (e) => {
    if (e.button !== 0 || e.target.closest('.close-btn')) return;
    post('drag');
  });

  window.addEventListener('keydown', (e) => {
    if (e.key === 'Escape') {
      dismiss();
    } else if (e.key === 'Enter' && document.activeElement !== optAuto && document.activeElement !== optShortcut && document.activeElement !== skipBtn && document.activeElement !== closeBtn) {
      save();
    }
  });

  render();
  post('setup_ready');
</script>
</body>
</html>"#;

#[derive(Deserialize)]
#[serde(tag = "type")]
enum PopupIpcMessage {
    #[serde(rename = "save_prefs")]
    SavePrefs {
        #[serde(rename = "autoStart")]
        auto_start: bool,
        #[serde(rename = "desktopShortcut")]
        desktop_shortcut: bool,
    },
    #[serde(rename = "dismiss_prefs")]
    DismissPrefs,
}

fn handle_ui_connection(mut stream: std::net::TcpStream) {
    use std::io::{Read, Write};
    use std::time::Duration;

    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let mut req_buf = [0u8; 4096];
    let Ok(n) = stream.read(&mut req_buf) else {
        return;
    };
    if n == 0 {
        return;
    }
    let req = String::from_utf8_lossy(&req_buf[..n]);
    let first_line = req.lines().next().unwrap_or("");
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("GET");
    let is_head = method.eq_ignore_ascii_case("HEAD");
    let path = parts.next().unwrap_or("/");
    if path.starts_with("/banner.mp4") {
        let total = SPLASH_MP4.len();
        let mut start = 0usize;
        let mut end = total.saturating_sub(1);
        let mut is_partial = false;
        for line in req.lines() {
            if let Some(rest) = line
                .strip_prefix("Range: bytes=")
                .or_else(|| line.strip_prefix("range: bytes="))
            {
                let range = rest.trim();
                if let Some((s_str, e_str)) = range.split_once('-') {
                    if let Ok(s) = s_str.trim().parse::<usize>() {
                        start = s.min(total.saturating_sub(1));
                        is_partial = true;
                    }
                    if let Ok(e) = e_str.trim().parse::<usize>() {
                        end = e.min(total.saturating_sub(1));
                    }
                }
            }
        }
        if start > end {
            start = 0;
            end = total.saturating_sub(1);
            is_partial = false;
        }
        let slice = &SPLASH_MP4[start..=end];
        let header = if is_partial {
            format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Type: video/mp4\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {start}-{end}/{total}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                slice.len()
            )
        } else {
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                slice.len()
            )
        };
        let _ = stream.write_all(header.as_bytes());
        if !is_head {
            let _ = stream.write_all(slice);
        }
    } else if path.starts_with("/icon.png") {
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nCache-Control: max-age=86400\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            APP_ICON_PNG_BYTES.len()
        );
        let _ = stream.write_all(header.as_bytes());
        if !is_head {
            let _ = stream.write_all(APP_ICON_PNG_BYTES);
        }
    } else if path.starts_with("/setup") {
        let query = path.split_once('?').map(|(_, q)| q).unwrap_or("");
        let auto_start = query.split('&').any(|kv| kv == "auto=1");
        let desktop_shortcut = query.split('&').any(|kv| kv == "shortcut=1");
        let html = SETUP_HTML
            .replace("__AUTO_START_LABEL__", auto_start_label())
            .replace("__AUTO_START__", if auto_start { "true" } else { "false" })
            .replace(
                "__DESKTOP_SHORTCUT__",
                if desktop_shortcut { "true" } else { "false" },
            );
        let body = html.as_bytes();
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(header.as_bytes());
        if !is_head {
            let _ = stream.write_all(body);
        }
    } else {
        let body = SPLASH_HTML.as_bytes();
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(header.as_bytes());
        if !is_head {
            let _ = stream.write_all(body);
        }
    }
    let _ = stream.flush();
}

fn start_local_ui_server() -> Option<String> {
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").ok()?;
    let port = listener.local_addr().ok()?.port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            std::thread::spawn(move || handle_ui_connection(stream));
        }
    });
    Some(format!("http://127.0.0.1:{port}"))
}

enum AppEvent {
    Tray(TrayState),
    RetryTray(u32),
    EnsureTrayVisible,
    Menu(MenuEvent),
    PreloadSetup,
    SplashDone,
    PrefsStateReady {
        auto_start: bool,
        desktop_shortcut: bool,
        show_immediately: bool,
    },
    SetupReady,
    SavePrefs {
        auto_start: bool,
        desktop_shortcut: bool,
    },
    PrefsSaved {
        auto_start: bool,
        desktop_shortcut: bool,
    },
    PrefsError(String),
    DismissPrefs,
    DragPopup,
}

#[cfg(windows)]
fn apply_centered_bounds(win: &Window, logical_w: f64, logical_h: f64, lock_aspect_4_1: bool) {
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SetWindowPos, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOZORDER,
    };

    let hwnd = win.hwnd() as _;
    let scale = win.scale_factor();
    let mut win_h = (logical_h * scale).round() as i32;
    let mut win_w = if lock_aspect_4_1 {
        win_h * 4
    } else {
        (logical_w * scale).round() as i32
    };

    let (x, y) = unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(monitor, &mut info) != 0 {
            let rc = info.rcMonitor;
            let mon_w = rc.right - rc.left;
            let mon_h = rc.bottom - rc.top;
            if lock_aspect_4_1 && win_w > mon_w - 40 {
                win_h = ((mon_w - 40) / 4).max(100);
                win_w = win_h * 4;
            }
            (rc.left + (mon_w - win_w) / 2, rc.top + (mon_h - win_h) / 2)
        } else {
            (100, 100)
        }
    };

    unsafe {
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            x,
            y,
            win_w,
            win_h,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
}

#[cfg(not(windows))]
fn apply_centered_bounds(win: &Window, logical_w: f64, logical_h: f64, _lock_aspect_4_1: bool) {
    if let Some(monitor) = win.current_monitor().or_else(|| win.primary_monitor()) {
        let scale = monitor.scale_factor();
        let size = monitor.size();
        let pos = monitor.position();
        let win_w = (logical_w * scale).round() as i32;
        let win_h = (logical_h * scale).round() as i32;
        let x = pos.x + ((size.width as i32 - win_w) / 2);
        let y = pos.y + ((size.height as i32 - win_h) / 2);
        win.set_outer_position(tao::dpi::PhysicalPosition::new(x, y));
    }
}

fn build_centered_window(
    event_loop: &EventLoopWindowTarget<AppEvent>,
    logical_w: f64,
    logical_h: f64,
    visible: bool,
    lock_aspect_4_1: bool,
) -> Option<Window> {
    let builder = WindowBuilder::new()
        .with_title("FlightEye Voice Bridge")
        .with_inner_size(LogicalSize::new(logical_w, logical_h))
        .with_decorations(false)
        .with_resizable(false)
        .with_always_on_top(true)
        .with_visible(false);
    #[cfg(windows)]
    let builder = builder.with_undecorated_shadow(false);
    let win = builder.build(event_loop).ok()?;
    apply_centered_bounds(&win, logical_w, logical_h, lock_aspect_4_1);
    if visible {
        win.set_visible(true);
    }
    Some(win)
}

fn build_popup_webview(
    win: &Window,
    url: &str,
    bg_color: (u8, u8, u8, u8),
    proxy: EventLoopProxy<AppEvent>,
) -> Option<WebView> {
    WebViewBuilder::new()
        .with_background_color(bg_color)
        .with_ipc_handler(move |req| {
            let body = req.body().trim();
            if body == "preload_setup" {
                let _ = proxy.send_event(AppEvent::PreloadSetup);
            } else if body == "ended" {
                let _ = proxy.send_event(AppEvent::SplashDone);
            } else if body == "setup_ready" {
                let _ = proxy.send_event(AppEvent::SetupReady);
            } else if body == "drag" {
                let _ = proxy.send_event(AppEvent::DragPopup);
            } else if let Ok(msg) = serde_json::from_str::<PopupIpcMessage>(body) {
                match msg {
                    PopupIpcMessage::SavePrefs {
                        auto_start,
                        desktop_shortcut,
                    } => {
                        let _ = proxy.send_event(AppEvent::SavePrefs {
                            auto_start,
                            desktop_shortcut,
                        });
                    }
                    PopupIpcMessage::DismissPrefs => {
                        let _ = proxy.send_event(AppEvent::DismissPrefs);
                    }
                }
            }
        })
        .with_url(url)
        .build(win)
        .ok()
}

fn spawn_load_prefs_state(proxy: EventLoopProxy<AppEvent>, show_immediately: bool) {
    std::thread::spawn(move || {
        let auto_start = is_auto_start_enabled();
        let desktop_shortcut = desktop_shortcut_exists();
        let _ = proxy.send_event(AppEvent::PrefsStateReady {
            auto_start,
            desktop_shortcut,
            show_immediately,
        });
    });
}

fn hide_and_drop_window(webview: &mut Option<WebView>, window: &mut Option<Window>) {
    if let Some(win) = window.as_ref() {
        win.set_visible(false);
    }
    webview.take();
    window.take();
}

fn schedule_setup_ready_fallback(proxy: EventLoopProxy<AppEvent>) {
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(400));
        let _ = proxy.send_event(AppEvent::SetupReady);
    });
}

fn schedule_tray_retry(proxy: EventLoopProxy<AppEvent>, attempt: u32) {
    let shift = attempt.min(4);
    let delay_ms = (500u64.saturating_mul(1u64 << shift)).min(5000);
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(delay_ms));
        let _ = proxy.send_event(AppEvent::RetryTray(attempt));
    });
}

#[cfg(windows)]
fn schedule_ensure_tray_visible(proxy: EventLoopProxy<AppEvent>) {
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(3));
        let _ = proxy.send_event(AppEvent::EnsureTrayVisible);
    });
}

fn tray_status_label(st: TrayState) -> &'static str {
    match st {
        TrayState::Connected => "Status: Connected to Discord",
        TrayState::NeedsSetup => "Status: Waiting for setup / auth",
        TrayState::Disconnected => "Status: Discord Desktop not detected",
    }
}

fn show_setup_popup(
    splash_webview: &mut Option<WebView>,
    splash_window: &mut Option<Window>,
    setup_window: &Option<Window>,
    setup_webview: &Option<WebView>,
) {
    if let Some(win) = setup_window.as_ref() {
        apply_centered_bounds(win, SETUP_WIDTH, SETUP_HEIGHT, false);
        win.set_visible(true);
        win.set_focus();
    }
    if let Some(wv) = setup_webview.as_ref() {
        let _ = wv.evaluate_script("window.__enter && window.__enter();");
    }
    hide_and_drop_window(splash_webview, splash_window);
}

fn make_status_icon(state: TrayState) -> Icon {
    let size: u32 = 32;
    let (r, g, b) = match state {
        TrayState::Connected => (52u8, 211u8, 153u8),
        TrayState::NeedsSetup => (246u8, 190u8, 0u8),
        TrayState::Disconnected => (161u8, 161u8, 170u8),
    };
    let mut rgba = Vec::with_capacity((size * size * 4) as usize);
    let center = (size as f32 - 1.0) / 2.0;
    for y in 0..size {
        for x in 0..size {
            let dx = x as f32 - center;
            let dy = y as f32 - center;
            let dist = (dx * dx + dy * dy).sqrt();
            if dist <= 13.5 {
                let alpha = if dist <= 12.0 { 255 } else { ((13.5 - dist) / 1.5 * 255.0) as u8 };
                if dist <= 7.0 {
                    rgba.extend_from_slice(&[r, g, b, alpha]);
                } else if dist <= 10.5 {
                    rgba.extend_from_slice(&[18, 18, 20, alpha]);
                } else {
                    rgba.extend_from_slice(&[r, g, b, alpha]);
                }
            } else {
                rgba.extend_from_slice(&[0, 0, 0, 0]);
            }
        }
    }
    Icon::from_rgba(rgba, size, size).expect("valid icon")
}

#[cfg(windows)]
fn acquire_single_instance_lock() -> bool {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows_sys::Win32::System::Threading::CreateMutexW;

    let name: Vec<u16> = OsStr::new("Global\\FlightEyeVoiceBridgeSingleInstance")
        .encode_wide()
        .chain(Some(0))
        .collect();
    unsafe {
        let handle = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        if handle.is_null() {
            return true;
        }
        GetLastError() != ERROR_ALREADY_EXISTS
    }
}

#[cfg(unix)]
fn acquire_single_instance_lock() -> bool {
    use std::fs::OpenOptions;
    use std::os::unix::io::AsRawFd;

    let lock_path = config::config_path()
        .and_then(|p| {
            p.parent().map(|dir| {
                let _ = std::fs::create_dir_all(dir);
                dir.join("bridge.lock")
            })
        })
        .unwrap_or_else(|| std::env::temp_dir().join("flighteye-voice-bridge.lock"));

    let Ok(file) = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(lock_path)
    else {
        return true;
    };

    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc != 0 {
        return false;
    }
    std::mem::forget(file);
    true
}

#[cfg(not(any(windows, unix)))]
fn acquire_single_instance_lock() -> bool {
    true
}

fn copy_text(text: &str) {
    if let Ok(mut cb) = Clipboard::new() {
        let _ = cb.set_text(text.to_string());
    }
}

struct TrayUi {
    tray_icon: TrayIcon,
    status_item: MenuItem,
    code_item: MenuItem,
    copy_code_item: MenuItem,
    reset_code_item: MenuItem,
    auth_item: MenuItem,
    reset_creds_item: MenuItem,
    open_portal_item: MenuItem,
    open_scope_item: MenuItem,
    startup_prefs_item: MenuItem,
    quit_item: MenuItem,
}

impl TrayUi {
    fn build(initial_code: &str, initial_state: TrayState) -> Result<Self, String> {
        let initial_label = tray_status_label(initial_state);
        let status_item = MenuItem::new(initial_label, false, None);
        let code_item = MenuItem::new(format!("Pairing Code: {initial_code}"), false, None);
        let copy_code_item = MenuItem::new("Copy Pairing Code", true, None);
        let reset_code_item = MenuItem::new("Regenerate Pairing Code", true, None);
        let auth_item = MenuItem::new("Authorize Discord", true, None);
        let reset_creds_item = MenuItem::new("Reset Discord Credentials", true, None);
        let open_portal_item = MenuItem::new("Open Discord Developer Portal", true, None);
        let open_scope_item = MenuItem::new("Open ScopeEye", true, None);
        let startup_prefs_item = MenuItem::new("Startup & Shortcut...", true, None);
        let quit_item = MenuItem::new("Quit", true, None);

        let menu = Menu::new();
        let _ = menu.append(&status_item);
        let _ = menu.append(&code_item);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&copy_code_item);
        let _ = menu.append(&reset_code_item);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&auth_item);
        let _ = menu.append(&reset_creds_item);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&open_portal_item);
        let _ = menu.append(&open_scope_item);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&startup_prefs_item);
        let _ = menu.append(&quit_item);

        let tray_icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip(format!("FlightEye Voice Bridge — {initial_label}"))
            .with_icon(make_status_icon(initial_state))
            .build()
            .map_err(|e| format!("Tray build failed: {e}"))?;

        Ok(Self {
            tray_icon,
            status_item,
            code_item,
            copy_code_item,
            reset_code_item,
            auth_item,
            reset_creds_item,
            open_portal_item,
            open_scope_item,
            startup_prefs_item,
            quit_item,
        })
    }

    fn apply_state(&self, st: TrayState) {
        let label = tray_status_label(st);
        self.status_item.set_text(label);
        let tooltip = format!("FlightEye Voice Bridge — {label}");
        if self.tray_icon.set_icon(Some(make_status_icon(st))).is_err() {
            let _ = self.tray_icon.set_visible(true);
            let _ = self.tray_icon.set_icon(Some(make_status_icon(st)));
        }
        let _ = self.tray_icon.set_tooltip(Some(tooltip));
    }

    fn ensure_visible(&self, st: TrayState) {
        let _ = self.tray_icon.set_visible(true);
        self.apply_state(st);
    }
}

fn main() {
    if !acquire_single_instance_lock() {
        return;
    }

    let skip_splash = should_skip_splash(std::env::args().skip(1));
    let cfg = Arc::new(RwLock::new(load_config()));
    let (initial_code, ws_port, auto_start_enabled) = {
        let c = cfg.read().unwrap();
        (c.pairing_code.clone(), c.ws_port, c.auto_start_enabled)
    };
    if auto_start_enabled {
        std::thread::spawn(move || {
            sync_auto_start_if_enabled(true);
        });
    }

    let initial_status = BridgeEvent::Status {
        discord_connected: false,
        authorized: false,
        needs_setup: cfg.read().unwrap().client_id.is_none(),
        needs_client_secret: false,
        self_user_id: None,
        channel_id: None,
        channel_name: None,
        error: None,
    };
    let initial_snap = BridgeEvent::VoiceSnapshot {
        self_user_id: None,
        channel_id: None,
        channel_name: None,
        guild_id: None,
        members: Vec::new(),
    };

    let initial_settings = BridgeEvent::VoiceSettings {
        mute: false,
        deaf: false,
    };

    let initial_presence = PresenceState {
        started_at: auth::now_unix(),
        ..PresenceState::default()
    };

    let shared = SharedState {
        pairing_code: Arc::new(RwLock::new(initial_code.clone())),
        last_status: Arc::new(RwLock::new(initial_status)),
        last_snapshot: Arc::new(RwLock::new(initial_snap)),
        last_voice_settings: Arc::new(RwLock::new(initial_settings)),
        last_presence: Arc::new(RwLock::new(initial_presence)),
    };

    let (event_tx, _) = broadcast::channel::<BridgeEvent>(128);
    let (cmd_tx, cmd_rx) = mpsc::channel::<WorkerCommand>(32);
    let (tray_tx, mut tray_rx) = watch::channel::<TrayState>(TrayState::NeedsSetup);

    let cfg_worker = cfg.clone();
    let shared_worker = shared.clone();
    let event_tx_worker = event_tx.clone();
    let shared_ws = shared.clone();
    let event_tx_ws = event_tx.clone();
    let cmd_tx_ws = cmd_tx.clone();

    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        rt.block_on(async move {
            let ws_task = tokio::spawn(async move {
                let _ = run_bridge_server(ws_port, shared_ws, event_tx_ws, cmd_tx_ws).await;
            });
            let worker_task = tokio::spawn(run_worker(
                cfg_worker,
                shared_worker,
                event_tx_worker,
                cmd_rx,
                tray_tx,
            ));
            let _ = tokio::join!(ws_task, worker_task);
        });
    });

    #[cfg(target_os = "macos")]
    let mut event_loop = EventLoopBuilder::<AppEvent>::with_user_event().build();
    #[cfg(not(target_os = "macos"))]
    let event_loop = EventLoopBuilder::<AppEvent>::with_user_event().build();
    #[cfg(target_os = "macos")]
    event_loop.set_activation_policy(ActivationPolicy::Accessory);
    let proxy = event_loop.create_proxy();
    let app_proxy = event_loop.create_proxy();
    let menu_proxy = event_loop.create_proxy();
    MenuEvent::set_event_handler(Some(move |evt| {
        let _ = menu_proxy.send_event(AppEvent::Menu(evt));
    }));
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tray watcher runtime");
        rt.block_on(async move {
            while tray_rx.changed().await.is_ok() {
                let st = *tray_rx.borrow();
                let _ = proxy.send_event(AppEvent::Tray(st));
            }
        });
    });

    let ui_base_url = start_local_ui_server();
    let mut ui_initialized = false;
    let mut startup_notification_sent = false;
    let mut pending_tray_state = TrayState::NeedsSetup;
    let mut tray_ui: Option<TrayUi> = None;
    let mut splash_window: Option<Window> = None;
    let mut splash_webview: Option<WebView> = None;
    let mut setup_window: Option<Window> = None;
    let mut setup_webview: Option<WebView> = None;
    let mut setup_ready = false;
    let mut show_setup_when_ready = false;
    let mut prefs_requested = false;

    event_loop.run(move |event, event_loop_target, control_flow| {
        *control_flow = ControlFlow::Wait;

        if matches!(event, Event::NewEvents(StartCause::Init)) && !ui_initialized {
            ui_initialized = true;
            let code_now = shared.pairing_code.read().unwrap().clone();
            match TrayUi::build(&code_now, pending_tray_state) {
                Ok(ui) => {
                    tray_ui = Some(ui);
                    if !startup_notification_sent {
                        startup_notification_sent = true;
                        send_startup_notification();
                    }
                    #[cfg(windows)]
                    schedule_ensure_tray_visible(app_proxy.clone());
                }
                Err(_) => {
                    schedule_tray_retry(app_proxy.clone(), 0);
                }
            }
            if !skip_splash {
                splash_window = build_centered_window(
                    event_loop_target,
                    SPLASH_WIDTH,
                    SPLASH_HEIGHT,
                    true,
                    true,
                );
                splash_webview = splash_window
                    .as_ref()
                    .zip(ui_base_url.as_deref())
                    .and_then(|(win, base)| {
                        let url = format!("{base}/index.html");
                        build_popup_webview(win, &url, (249, 189, 34, 255), app_proxy.clone())
                    });
                let splash_watchdog_proxy = app_proxy.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(9));
                    let _ = splash_watchdog_proxy.send_event(AppEvent::SplashDone);
                });
            }
            return;
        }

        if let Event::UserEvent(app_evt) = event {
            match app_evt {
                AppEvent::Tray(st) => {
                    pending_tray_state = st;
                    if let Some(ui) = tray_ui.as_ref() {
                        ui.apply_state(st);
                    }
                }
                AppEvent::RetryTray(attempt) => {
                    if tray_ui.is_some() {
                        return;
                    }
                    let code_now = shared.pairing_code.read().unwrap().clone();
                    match TrayUi::build(&code_now, pending_tray_state) {
                        Ok(ui) => {
                            tray_ui = Some(ui);
                            if !startup_notification_sent {
                                startup_notification_sent = true;
                                send_startup_notification();
                            }
                            #[cfg(windows)]
                            schedule_ensure_tray_visible(app_proxy.clone());
                        }
                        Err(_) => {
                            schedule_tray_retry(app_proxy.clone(), attempt.saturating_add(1));
                        }
                    }
                }
                AppEvent::EnsureTrayVisible => {
                    if let Some(ui) = tray_ui.as_ref() {
                        ui.ensure_visible(pending_tray_state);
                    }
                }
                AppEvent::Menu(menu_evt) => {
                    let Some(ui) = tray_ui.as_ref() else {
                        return;
                    };
                    if menu_evt.id == ui.copy_code_item.id() {
                        let code = shared.pairing_code.read().unwrap().clone();
                        copy_text(&code);
                    } else if menu_evt.id == ui.reset_code_item.id() {
                        let new_code = generate_pairing_code();
                        *shared.pairing_code.write().unwrap() = new_code.clone();
                        {
                            let mut c = cfg.write().unwrap();
                            c.pairing_code = new_code.clone();
                            let _ = save_config(&c);
                        }
                        ui.code_item.set_text(format!("Pairing Code: {new_code}"));
                        copy_text(&new_code);
                    } else if menu_evt.id == ui.auth_item.id() {
                        let _ = cmd_tx.try_send(WorkerCommand::Authorize);
                    } else if menu_evt.id == ui.reset_creds_item.id() {
                        let _ = cmd_tx.try_send(WorkerCommand::ResetCredentials);
                    } else if menu_evt.id == ui.open_portal_item.id() {
                        std::thread::spawn(|| {
                            let _ = open::that(DEV_PORTAL_URL);
                        });
                    } else if menu_evt.id == ui.open_scope_item.id() {
                        std::thread::spawn(|| {
                            let _ = open::that(SCOPEYE_URL);
                        });
                    } else if menu_evt.id == ui.startup_prefs_item.id() {
                        if let Some(win) = setup_window.as_ref() {
                            win.set_focus();
                        } else if !prefs_requested {
                            prefs_requested = true;
                            spawn_load_prefs_state(app_proxy.clone(), true);
                        }
                    } else if menu_evt.id == ui.quit_item.id() {
                        *control_flow = ControlFlow::Exit;
                    }
                }
                AppEvent::PreloadSetup => {
                    let completed = cfg.read().unwrap().startup_prompt_completed;
                    if !completed && !prefs_requested && setup_window.is_none() {
                        prefs_requested = true;
                        spawn_load_prefs_state(app_proxy.clone(), false);
                    }
                }
                AppEvent::SplashDone => {
                    if splash_window.is_none() && splash_webview.is_none() {
                        return;
                    }
                    let completed = cfg.read().unwrap().startup_prompt_completed;
                    if completed {
                        hide_and_drop_window(&mut splash_webview, &mut splash_window);
                    } else if setup_ready && setup_window.is_some() {
                        show_setup_popup(
                            &mut splash_webview,
                            &mut splash_window,
                            &setup_window,
                            &setup_webview,
                        );
                        show_setup_when_ready = false;
                    } else {
                        show_setup_when_ready = true;
                        if !prefs_requested && setup_window.is_none() {
                            prefs_requested = true;
                            spawn_load_prefs_state(app_proxy.clone(), true);
                        } else if setup_window.is_some() {
                            schedule_setup_ready_fallback(app_proxy.clone());
                        }
                    }
                }
                AppEvent::PrefsStateReady {
                    auto_start,
                    desktop_shortcut,
                    show_immediately,
                } => {
                    prefs_requested = false;
                    let Some(base) = ui_base_url.as_deref() else {
                        show_setup_when_ready = false;
                        hide_and_drop_window(&mut splash_webview, &mut splash_window);
                        return;
                    };
                    let url = format!(
                        "{base}/setup?auto={}&shortcut={}",
                        if auto_start { "1" } else { "0" },
                        if desktop_shortcut { "1" } else { "0" }
                    );
                    if show_immediately {
                        show_setup_when_ready = true;
                    }
                    setup_ready = false;
                    if let Some(wv) = setup_webview.as_ref() {
                        let _ = wv.load_url(&url);
                    } else {
                        setup_window = build_centered_window(
                            event_loop_target,
                            SETUP_WIDTH,
                            SETUP_HEIGHT,
                            false,
                            false,
                        );
                        setup_webview = setup_window.as_ref().and_then(|win| {
                            build_popup_webview(win, &url, (9, 9, 11, 255), app_proxy.clone())
                        });
                    }
                    if setup_window.is_none() {
                        show_setup_when_ready = false;
                        hide_and_drop_window(&mut splash_webview, &mut splash_window);
                        return;
                    }
                    if show_immediately || show_setup_when_ready {
                        schedule_setup_ready_fallback(app_proxy.clone());
                    }
                }
                AppEvent::SetupReady => {
                    if setup_window.is_none() {
                        return;
                    }
                    setup_ready = true;
                    if show_setup_when_ready {
                        show_setup_when_ready = false;
                        show_setup_popup(
                            &mut splash_webview,
                            &mut splash_window,
                            &setup_window,
                            &setup_webview,
                        );
                    }
                }
                AppEvent::SavePrefs {
                    auto_start,
                    desktop_shortcut,
                } => {
                    let proxy_bg = app_proxy.clone();
                    std::thread::spawn(move || {
                        let result = set_auto_start(auto_start)
                            .and_then(|_| set_desktop_shortcut(desktop_shortcut));
                        match result {
                            Ok(()) => {
                                let _ = proxy_bg.send_event(AppEvent::PrefsSaved {
                                    auto_start,
                                    desktop_shortcut,
                                });
                            }
                            Err(err) => {
                                let _ = proxy_bg.send_event(AppEvent::PrefsError(err));
                            }
                        }
                    });
                }
                AppEvent::PrefsSaved {
                    auto_start,
                    desktop_shortcut,
                } => {
                    {
                        let mut c = cfg.write().unwrap();
                        c.auto_start_enabled = auto_start;
                        c.desktop_shortcut_enabled = desktop_shortcut;
                        c.startup_prompt_completed = true;
                        let _ = save_config(&c);
                    }
                    setup_ready = false;
                    show_setup_when_ready = false;
                    if let Some(win) = setup_window.as_ref() {
                        win.set_visible(false);
                    }
                    if let Some(win) = splash_window.as_ref() {
                        win.set_visible(false);
                    }
                    setup_webview.take();
                    setup_window.take();
                    splash_webview.take();
                    splash_window.take();
                }
                AppEvent::PrefsError(err) => {
                    if let Some(wv) = setup_webview.as_ref() {
                        if let Ok(encoded) = serde_json::to_string(&err) {
                            let script = format!("window.__setPrefsError && window.__setPrefsError({encoded});");
                            let _ = wv.evaluate_script(&script);
                        }
                    }
                }
                AppEvent::DismissPrefs => {
                    {
                        let mut c = cfg.write().unwrap();
                        c.startup_prompt_completed = true;
                        let _ = save_config(&c);
                    }
                    setup_ready = false;
                    show_setup_when_ready = false;
                    if let Some(win) = setup_window.as_ref() {
                        win.set_visible(false);
                    }
                    if let Some(win) = splash_window.as_ref() {
                        win.set_visible(false);
                    }
                    setup_webview.take();
                    setup_window.take();
                    splash_webview.take();
                    splash_window.take();
                }
                AppEvent::DragPopup => {
                    if let Some(win) = setup_window.as_ref() {
                        let _ = win.drag_window();
                    }
                }
            }
        }
    });
}
