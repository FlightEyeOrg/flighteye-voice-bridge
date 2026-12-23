# FlightEye Voice Bridge

Open-source local tray companion that connects **your own** personal Discord Developer Portal application over Discord Desktop IPC (`discord-ipc-0..9`) to stream voice-channel speaking indicators into ScopeEye Beta (`https://flighteye.org`).

## Privacy & Security

- **Zero audio recorded or transmitted.** Only speaking state (`true`/`false`) and member display names from your own active voice channel are forwarded locally.
- **Zero FlightEye secrets.** This binary contains no backend API keys, bot tokens, or credentials.
- **Tokens stay on your computer.** Your Discord `Client ID` is stored in your user config directory; OAuth tokens (and optional `Client Secret`, only if Discord requires it) are stored strictly in your OS credential store (Windows Credential Manager / macOS Keychain / Linux Secret Service).
- **Locked loopback bridge.** Listens exclusively on `127.0.0.1:53135`, enforces strict `Origin` header validation, and requires a constant-time 6-digit pairing code before emitting any state.

## One-Time Discord App Setup

1. Open <https://discord.com/developers/applications> and click **New Application**.
2. Go to **OAuth2** and copy your **Client ID** (no bot token needed).
3. Toggle **Public Client** ON and add redirect URI:
   ```
   http://127.0.0.1:53134/callback
   ```
   Click **Save Changes**.
4. Open **FlightEye Voice Bridge**, copy the 6-digit pairing code from the tray menu, paste your **Client ID** + pairing code in ScopeEye Beta's **Voice** modal, and click **Authorize** inside Discord Desktop.

## Downloads

Pre-built binaries are published automatically on [GitHub Releases](https://github.com/FlightEyeOrg/flighteye-voice-bridge/releases/latest):

- **Windows (x64):** `flighteye-voice-bridge.exe`
- **Windows (ARM64):** `flighteye-voice-bridge-windows-arm64.exe`
- **macOS (Apple Silicon):** `flighteye-voice-bridge-macos-arm64.dmg` (open and drag **FlightEye Voice Bridge.app** into **Applications**)
- **macOS (Intel):** `flighteye-voice-bridge-macos-x64.dmg` (open and drag **FlightEye Voice Bridge.app** into **Applications**)
  - macOS builds are ad-hoc signed (not Apple notarized), so Gatekeeper will say it cannot verify the app is free of malware on first launch. To open it:
    1. Try opening **FlightEye Voice Bridge** once.
    2. Go to **System Settings → Privacy & Security**, scroll down to **Security**, and click **Open Anyway** next to `"FlightEye Voice Bridge" was blocked to protect your Mac.`
    3. In the confirmation dialog, click **Open Anyway** (not **Move to Bin** or **Done**):

       ![macOS Gatekeeper Open Anyway dialog](assets/macos-gatekeeper-open-anyway.jpg)

    4. Confirm with **Touch ID** or enter your administrator password (**Use Password...**):

       ![macOS Privacy & Security Touch ID or password prompt](assets/macos-gatekeeper-auth.jpg)

  - This only has to be done once. Alternatively, you can skip these prompts by removing the quarantine attribute in Terminal (adjust the path if not in `/Applications`):
    ```sh
    xattr -dr com.apple.quarantine "/Applications/FlightEye Voice Bridge.app"
    ```
    On macOS 14 and earlier, right-click → **Open** also works.
- **Linux (x64):** `flighteye-voice-bridge-linux-x64.tar.gz` (requires WebKitGTK 4.1, GTK 3, AppIndicator3, and a Secret Service keyring such as GNOME Keyring or KWallet)

## Browser Compatibility

- **Recommended:** **Chrome**, **Edge**, and **Brave** (allow Local Network Access if prompted; disable Shields/ad blockers for `flighteye.org` if blocked).
- **Firefox:** Supported. If it stays stuck or cannot reach the bridge, allow Local Network Access, disable content blockers for `flighteye.org`, or check `network.websocket.allowInsecureFromHTTPS` in `about:config`.
- **Safari (not supported):** Apple's WebKit blocks all unencrypted `ws://127.0.0.1` / `ws://localhost` connections from `https://` pages (mixed-content restriction) with no user setting to bypass it. Use **Chrome, Edge, Brave, or Firefox** on macOS to connect ScopeEye Beta to FlightEye Voice Bridge.

## Build From Source

Linux system packages (Debian/Ubuntu):

```sh
sudo apt-get install libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev libdbus-1-dev libssl-dev pkg-config libsoup-3.0-dev libjavascriptcoregtk-4.1-dev libxdo-dev
```

```sh
cargo test
cargo build --release
```

The compiled executable will be at `target/release/flighteye-voice-bridge` (`.exe` on Windows).
