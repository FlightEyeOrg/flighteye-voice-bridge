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

## Build From Source

```sh
cargo test
cargo build --release
```

The compiled executable will be at `target/release/flighteye-voice-bridge` (`.exe` on Windows).
