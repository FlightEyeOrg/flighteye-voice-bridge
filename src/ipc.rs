use serde_json::Value;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::timeout;

pub const OP_HANDSHAKE: u32 = 0;
pub const OP_FRAME: u32 = 1;
pub const OP_CLOSE: u32 = 2;
pub const OP_PING: u32 = 3;
pub const OP_PONG: u32 = 4;

const MAX_FRAME_LEN: usize = 4 * 1024 * 1024;

pub fn encode_frame(opcode: u32, payload: &Value) -> Result<Vec<u8>, String> {
    let body = serde_json::to_vec(payload).map_err(|e| format!("Encode JSON failed: {e}"))?;
    let len = u32::try_from(body.len()).map_err(|_| "Frame payload too large".to_string())?;
    let mut out = Vec::with_capacity(8 + body.len());
    out.extend_from_slice(&opcode.to_le_bytes());
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&body);
    Ok(out)
}

pub async fn write_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    opcode: u32,
    payload: &Value,
) -> Result<(), String> {
    let buf = encode_frame(opcode, payload)?;
    writer
        .write_all(&buf)
        .await
        .map_err(|e| format!("IPC write failed: {e}"))?;
    writer
        .flush()
        .await
        .map_err(|e| format!("IPC flush failed: {e}"))
}

pub async fn read_frame<R: AsyncRead + Unpin>(reader: &mut R) -> Result<(u32, Value), String> {
    let mut header = [0u8; 8];
    reader
        .read_exact(&mut header)
        .await
        .map_err(|e| format!("IPC read header failed: {e}"))?;
    let opcode = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
    let length = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
    if length > MAX_FRAME_LEN {
        return Err(format!("IPC frame exceeds max size ({length})"));
    }
    let mut body = vec![0u8; length];
    reader
        .read_exact(&mut body)
        .await
        .map_err(|e| format!("IPC read body failed: {e}"))?;
    let json = if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&body).map_err(|e| format!("IPC invalid JSON: {e}"))?
    };
    Ok((opcode, json))
}

#[cfg(windows)]
pub type IpcStream = tokio::net::windows::named_pipe::NamedPipeClient;

#[cfg(unix)]
pub type IpcStream = tokio::net::UnixStream;

#[cfg(windows)]
pub async fn connect_discord_ipc() -> Result<IpcStream, String> {
    use tokio::net::windows::named_pipe::ClientOptions;

    let mut last_err = String::from("No Discord IPC pipe found");
    for idx in 0..10 {
        let pipe_name = format!(r"\\.\pipe\discord-ipc-{idx}");
        match ClientOptions::new().open(&pipe_name) {
            Ok(client) => return Ok(client),
            Err(e) => {
                last_err = format!("{pipe_name}: {e}");
            }
        }
    }
    Err(last_err)
}

#[cfg(unix)]
pub async fn connect_discord_ipc() -> Result<IpcStream, String> {
    use std::env;
    use std::fs;
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    use std::path::PathBuf;

    let euid = unsafe { libc::geteuid() };
    let mut roots: Vec<PathBuf> = Vec::new();
    let push_candidates = |base: PathBuf, list: &mut Vec<PathBuf>| {
        for candidate in [
            base.clone(),
            base.join("app/com.discordapp.Discord"),
            base.join("app/com.discordapp.DiscordCanary"),
            base.join("app/com.discordapp.DiscordPTB"),
            base.join("app/dev.vencord.Vesktop"),
            base.join("snap.discord"),
        ] {
            if !list.contains(&candidate) {
                list.push(candidate);
            }
        }
    };

    if let Ok(xdg) = env::var("XDG_RUNTIME_DIR") {
        let p = PathBuf::from(xdg);
        if let Ok(meta) = fs::symlink_metadata(&p) {
            if meta.is_dir() && !meta.file_type().is_symlink() && meta.uid() == euid && (meta.mode() & 0o777) == 0o700 {
                push_candidates(p, &mut roots);
            }
        }
    }

    for key in ["TMPDIR", "TMP", "TEMP"] {
        if let Ok(val) = env::var(key) {
            let p = PathBuf::from(val);
            if let Ok(meta) = fs::symlink_metadata(&p) {
                if meta.is_dir() && !meta.file_type().is_symlink() {
                    push_candidates(p, &mut roots);
                }
            }
        }
    }
    let tmp = PathBuf::from("/tmp");
    if !roots.contains(&tmp) {
        roots.push(tmp);
    }

    let mut last_err = String::from("No Discord IPC socket found");
    for root in roots {
        for idx in 0..10 {
            let sock = root.join(format!("discord-ipc-{idx}"));
            let Ok(meta) = fs::symlink_metadata(&sock) else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.file_type().is_socket() || meta.uid() != euid {
                last_err = format!("{}: rejected untrusted socket", sock.display());
                continue;
            }
            match tokio::net::UnixStream::connect(&sock).await {
                Ok(stream) => {
                    if let Ok(cred) = stream.peer_cred() {
                        if cred.uid() != euid {
                            last_err = format!("{}: unexpected peer uid", sock.display());
                            continue;
                        }
                    }
                    return Ok(stream);
                }
                Err(e) => {
                    last_err = format!("{}: {e}", sock.display());
                }
            }
        }
    }
    Err(last_err)
}

pub async fn handshake(stream: &mut IpcStream, client_id: &str) -> Result<Value, String> {
    let payload = serde_json::json!({
        "v": 1,
        "client_id": client_id,
    });
    write_frame(stream, OP_HANDSHAKE, &payload).await?;
    let (op, msg) = timeout(Duration::from_secs(20), read_frame(stream))
        .await
        .map_err(|_| "Discord IPC handshake timed out (if you just created this app, wait a minute and retry)".to_string())??;
    if op == OP_CLOSE {
        return Err(format!("Discord closed IPC during handshake: {msg}"));
    }
    if msg.get("evt").and_then(Value::as_str) == Some("ERROR") {
        let err_msg = msg
            .pointer("/data/message")
            .and_then(Value::as_str)
            .unwrap_or("Handshake error");
        return Err(err_msg.to_string());
    }
    Ok(msg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[tokio::test]
    async fn round_trips_frame_codec() {
        let payload = serde_json::json!({ "cmd": "PING", "nonce": "abc" });
        let bytes = encode_frame(OP_FRAME, &payload).unwrap();
        assert_eq!(u32::from_le_bytes(bytes[0..4].try_into().unwrap()), OP_FRAME);
        let mut reader = Cursor::new(bytes);
        let (op, decoded) = read_frame(&mut reader).await.unwrap();
        assert_eq!(op, OP_FRAME);
        assert_eq!(decoded, payload);
    }

    #[tokio::test]
    async fn rejects_oversized_frame_header() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&OP_FRAME.to_le_bytes());
        bytes.extend_from_slice(&(u32::MAX).to_le_bytes());
        let mut reader = Cursor::new(bytes);
        let err = read_frame(&mut reader).await.unwrap_err();
        assert!(err.contains("exceeds max size"));
    }
}
