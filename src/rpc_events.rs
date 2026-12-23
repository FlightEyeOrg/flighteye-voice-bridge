use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use uuid::Uuid;

pub const CHANNEL_VOICE_EVENTS: [&str; 5] = [
    "VOICE_STATE_CREATE",
    "VOICE_STATE_UPDATE",
    "VOICE_STATE_DELETE",
    "SPEAKING_START",
    "SPEAKING_STOP",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct VoiceMember {
    pub user_id: String,
    pub username: String,
    pub global_name: Option<String>,
    pub nick: Option<String>,
    pub muted: bool,
    pub deafened: bool,
    pub speaking: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BridgeEvent {
    #[serde(rename_all = "camelCase")]
    Status {
        discord_connected: bool,
        authorized: bool,
        needs_setup: bool,
        needs_client_secret: bool,
        self_user_id: Option<String>,
        channel_id: Option<String>,
        channel_name: Option<String>,
        error: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    VoiceSnapshot {
        self_user_id: Option<String>,
        channel_id: Option<String>,
        channel_name: Option<String>,
        guild_id: Option<String>,
        members: Vec<VoiceMember>,
    },
    #[serde(rename_all = "camelCase")]
    Speaking {
        channel_id: Option<String>,
        user_id: String,
        speaking: bool,
    },
    #[serde(rename_all = "camelCase")]
    MemberUpdate {
        channel_id: Option<String>,
        member: VoiceMember,
    },
    #[serde(rename_all = "camelCase")]
    MemberRemove {
        channel_id: Option<String>,
        user_id: String,
    },
    #[serde(rename_all = "camelCase")]
    VoiceSettings {
        mute: bool,
        deaf: bool,
    },
    #[serde(rename_all = "camelCase")]
    UpdateRequired {
        current_version: String,
        latest_version: String,
        latest_sha: Option<String>,
        release_url: String,
    },
}

#[derive(Debug, Default)]
pub struct VoiceTracker {
    pub self_user_id: Option<String>,
    pub channel_id: Option<String>,
    pub channel_name: Option<String>,
    pub guild_id: Option<String>,
    pub members: HashMap<String, VoiceMember>,
}

impl VoiceTracker {
    pub fn snapshot(&self) -> BridgeEvent {
        let mut members: Vec<VoiceMember> = self.members.values().cloned().collect();
        members.sort_by(|a, b| a.user_id.cmp(&b.user_id));
        BridgeEvent::VoiceSnapshot {
            self_user_id: self.self_user_id.clone(),
            channel_id: self.channel_id.clone(),
            channel_name: self.channel_name.clone(),
            guild_id: self.guild_id.clone(),
            members,
        }
    }

    pub fn clear_channel(&mut self) -> (Option<String>, BridgeEvent) {
        let prev = self.channel_id.take();
        self.channel_name = None;
        self.guild_id = None;
        self.members.clear();
        (prev, self.snapshot())
    }

    pub fn apply_selected_channel(&mut self, data: &Value) -> (Option<String>, Option<String>, BridgeEvent) {
        let prev = self.channel_id.clone();
        if data.is_null() {
            self.channel_id = None;
            self.channel_name = None;
            self.guild_id = None;
            self.members.clear();
            return (prev, None, self.snapshot());
        }
        let next_id = data.get("id").and_then(Value::as_str).map(ToOwned::to_owned);
        self.channel_id = next_id.clone();
        self.channel_name = data.get("name").and_then(Value::as_str).map(ToOwned::to_owned);
        self.guild_id = data.get("guild_id").and_then(Value::as_str).map(ToOwned::to_owned);
        self.members.clear();

        if let Some(list) = data.get("voice_states").and_then(Value::as_array) {
            for item in list {
                if let Some(member) = parse_voice_state(item, None) {
                    self.members.insert(member.user_id.clone(), member);
                }
            }
        }
        (prev, next_id, self.snapshot())
    }

    pub fn handle_event(&mut self, evt: &str, data: &Value) -> Option<BridgeEvent> {
        if let Some(evt_channel_id) = data.get("channel_id").and_then(Value::as_str) {
            if self.channel_id.as_deref() != Some(evt_channel_id) {
                return None;
            }
        }
        match evt {
            "VOICE_STATE_CREATE" | "VOICE_STATE_UPDATE" => {
                let prev_speaking = data
                    .pointer("/user/id")
                    .and_then(Value::as_str)
                    .and_then(|id| self.members.get(id))
                    .map(|m| m.speaking);
                let member = parse_voice_state(data, prev_speaking)?;
                self.members.insert(member.user_id.clone(), member.clone());
                Some(BridgeEvent::MemberUpdate {
                    channel_id: self.channel_id.clone(),
                    member,
                })
            }
            "VOICE_STATE_DELETE" => {
                let user_id = data.pointer("/user/id").and_then(Value::as_str)?.to_string();
                self.members.remove(&user_id);
                Some(BridgeEvent::MemberRemove {
                    channel_id: self.channel_id.clone(),
                    user_id,
                })
            }
            "SPEAKING_START" => {
                let user_id = data.get("user_id").and_then(Value::as_str)?.to_string();
                if let Some(m) = self.members.get_mut(&user_id) {
                    m.speaking = true;
                }
                Some(BridgeEvent::Speaking {
                    channel_id: self.channel_id.clone(),
                    user_id,
                    speaking: true,
                })
            }
            "SPEAKING_STOP" => {
                let user_id = data.get("user_id").and_then(Value::as_str)?.to_string();
                if let Some(m) = self.members.get_mut(&user_id) {
                    m.speaking = false;
                }
                Some(BridgeEvent::Speaking {
                    channel_id: self.channel_id.clone(),
                    user_id,
                    speaking: false,
                })
            }
            _ => None,
        }
    }
}

pub fn parse_voice_state(data: &Value, prev_speaking: Option<bool>) -> Option<VoiceMember> {
    let user = data.get("user")?;
    let user_id = user.get("id").and_then(Value::as_str)?.to_string();
    let username = user
        .get("username")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let global_name = user
        .get("global_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let nick = data
        .get("nick")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let vs = data.get("voice_state");
    let muted = vs
        .map(|s| {
            s.get("mute").and_then(Value::as_bool).unwrap_or(false)
                || s.get("self_mute").and_then(Value::as_bool).unwrap_or(false)
                || s.get("suppress").and_then(Value::as_bool).unwrap_or(false)
        })
        .unwrap_or(false);
    let deafened = vs
        .map(|s| {
            s.get("deaf").and_then(Value::as_bool).unwrap_or(false)
                || s.get("self_deaf").and_then(Value::as_bool).unwrap_or(false)
        })
        .unwrap_or(false);

    Some(VoiceMember {
        user_id,
        username,
        global_name,
        nick,
        muted,
        deafened,
        speaking: prev_speaking.unwrap_or(false),
    })
}

pub const RPC_LARGE_IMAGE_URL: &str = "https://flighteye.org/flighteye.png";
pub const RPC_LARGE_TEXT: &str = "ScopeEye Bridge";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PresenceState {
    pub connected: bool,
    pub mode: String,
    pub position: Option<String>,
    pub freq: Option<String>,
    pub fir: Option<String>,
    pub fir_aircraft_count: usize,
    pub total_aircraft_count: usize,
    pub started_at: u64,
}

impl PresenceState {
    pub fn session_key(&self) -> (bool, String, Option<String>) {
        (self.connected, self.mode.clone(), self.position.clone())
    }
}

pub fn format_presence_activity(p: &PresenceState) -> (String, String) {
    if !p.connected {
        return ("ScopeEye Bridge".to_string(), "Waiting for ScopeEye".to_string());
    }
    let is_controlling = p.mode.eq_ignore_ascii_case("controlling");
    if is_controlling {
        let pos = p
            .position
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("ATC");
        let details = match p.freq.as_deref().filter(|s| !s.trim().is_empty()) {
            Some(freq) => format!("ScopeEye Bridge · {pos} ({freq})"),
            None => format!("ScopeEye Bridge · {pos}"),
        };
        let count = p.fir_aircraft_count;
        let state = match p.fir.as_deref().filter(|s| !s.trim().is_empty()) {
            Some(fir) => format!("{count} aircraft in {fir} FIR"),
            None => format!("{count} aircraft in sector"),
        };
        return (details, state);
    }
    let details = "ScopeEye Bridge · Observer".to_string();
    let state = match p.fir.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(fir) => format!("{} aircraft in {fir} FIR", p.fir_aircraft_count),
        None => format!("{} aircraft online", p.total_aircraft_count),
    };
    (details, state)
}

pub fn cmd_set_activity(presence: &PresenceState) -> (String, Value) {
    let nonce = Uuid::new_v4().to_string();
    let (details, state) = format_presence_activity(presence);
    let mut activity = serde_json::Map::new();
    activity.insert("details".to_string(), Value::String(details));
    activity.insert("state".to_string(), Value::String(state));
    activity.insert(
        "assets".to_string(),
        json!({
            "large_image": RPC_LARGE_IMAGE_URL,
            "large_text": RPC_LARGE_TEXT,
        }),
    );
    if presence.started_at > 0 {
        activity.insert(
            "timestamps".to_string(),
            json!({ "start": presence.started_at }),
        );
    }
    let payload = json!({
        "cmd": "SET_ACTIVITY",
        "args": {
            "pid": std::process::id(),
            "activity": Value::Object(activity),
        },
        "nonce": nonce,
    });
    (nonce, payload)
}

pub fn cmd_get_selected_voice_channel() -> (String, Value) {
    let nonce = Uuid::new_v4().to_string();
    let payload = json!({
        "cmd": "GET_SELECTED_VOICE_CHANNEL",
        "args": {},
        "nonce": nonce,
    });
    (nonce, payload)
}

pub fn cmd_subscribe(evt: &str, channel_id: Option<&str>) -> Value {
    let args = match channel_id {
        Some(id) => json!({ "channel_id": id }),
        None => json!({}),
    };
    json!({
        "cmd": "SUBSCRIBE",
        "evt": evt,
        "args": args,
        "nonce": Uuid::new_v4().to_string(),
    })
}

pub fn cmd_unsubscribe(evt: &str, channel_id: Option<&str>) -> Value {
    let args = match channel_id {
        Some(id) => json!({ "channel_id": id }),
        None => json!({}),
    };
    json!({
        "cmd": "UNSUBSCRIBE",
        "evt": evt,
        "args": args,
        "nonce": Uuid::new_v4().to_string(),
    })
}

pub fn cmd_get_voice_settings() -> (String, Value) {
    let nonce = Uuid::new_v4().to_string();
    let payload = json!({
        "cmd": "GET_VOICE_SETTINGS",
        "args": {},
        "nonce": nonce,
    });
    (nonce, payload)
}

pub fn cmd_set_voice_settings(mute: Option<bool>, deaf: Option<bool>) -> (String, Value) {
    let nonce = Uuid::new_v4().to_string();
    let mut args = serde_json::Map::new();
    if let Some(m) = mute {
        args.insert("mute".to_string(), Value::Bool(m));
    }
    if let Some(d) = deaf {
        args.insert("deaf".to_string(), Value::Bool(d));
    }
    let payload = json!({
        "cmd": "SET_VOICE_SETTINGS",
        "args": Value::Object(args),
        "nonce": nonce,
    });
    (nonce, payload)
}

pub fn parse_voice_settings(data: &Value) -> Option<BridgeEvent> {
    let mute = data.get("mute")?.as_bool()?;
    let deaf = data.get("deaf")?.as_bool()?;
    Some(BridgeEvent::VoiceSettings { mute, deaf })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_channel_switch_and_speaking_events() {
        let mut tracker = VoiceTracker::default();
        let ch1 = json!({
            "id": "100",
            "name": "IRFD_TWR",
            "guild_id": "1",
            "voice_states": [
                {
                    "nick": "PilotOne | BAW12",
                    "voice_state": { "self_mute": false, "self_deaf": false },
                    "user": { "id": "u1", "username": "pilot_one", "global_name": "Pilot One" }
                }
            ]
        });
        let (prev, next, _) = tracker.apply_selected_channel(&ch1);
        assert_eq!(prev, None);
        assert_eq!(next.as_deref(), Some("100"));
        assert_eq!(tracker.members.len(), 1);
        assert_eq!(tracker.members["u1"].nick.as_deref(), Some("PilotOne | BAW12"));

        let evt = tracker.handle_event("SPEAKING_START", &json!({ "user_id": "u1" }));
        assert!(matches!(evt, Some(BridgeEvent::Speaking { speaking: true, .. })));
        assert!(tracker.members["u1"].speaking);

        let evt = tracker.handle_event(
            "VOICE_STATE_UPDATE",
            &json!({
                "nick": "PilotOne",
                "voice_state": { "self_mute": true, "self_deaf": false },
                "user": { "id": "u1", "username": "pilot_one", "global_name": "Pilot One" }
            }),
        );
        assert!(matches!(evt, Some(BridgeEvent::MemberUpdate { .. })));
        assert!(tracker.members["u1"].muted);
        assert!(tracker.members["u1"].speaking);

        let evt = tracker.handle_event("SPEAKING_STOP", &json!({ "user_id": "u1" }));
        assert!(matches!(evt, Some(BridgeEvent::Speaking { speaking: false, .. })));
        assert!(!tracker.members["u1"].speaking);

        let (prev, next, snap) = tracker.apply_selected_channel(&Value::Null);
        assert_eq!(prev.as_deref(), Some("100"));
        assert_eq!(next, None);
        assert!(matches!(snap, BridgeEvent::VoiceSnapshot { members, .. } if members.is_empty()));
    }

    #[test]
    fn formats_rpc_activity_for_idle_observer_and_controlling() {
        let idle = PresenceState::default();
        let (details, state) = format_presence_activity(&idle);
        assert_eq!(details, "ScopeEye Bridge");
        assert_eq!(state, "Waiting for ScopeEye");

        let observer = PresenceState {
            connected: true,
            mode: "observer".to_string(),
            position: Some("IRCC".to_string()),
            freq: None,
            fir: Some("IRCC".to_string()),
            fir_aircraft_count: 7,
            total_aircraft_count: 14,
            started_at: 100,
        };
        let (details, state) = format_presence_activity(&observer);
        assert_eq!(details, "ScopeEye Bridge · Observer");
        assert_eq!(state, "7 aircraft in IRCC FIR");

        let controlling = PresenceState {
            connected: true,
            mode: "controlling".to_string(),
            position: Some("IRFD_TWR".to_string()),
            freq: Some("118.100".to_string()),
            fir: Some("IRCC".to_string()),
            fir_aircraft_count: 5,
            total_aircraft_count: 18,
            started_at: 200,
        };
        let (_, payload) = cmd_set_activity(&controlling);
        assert_eq!(payload["cmd"], "SET_ACTIVITY");
        assert_eq!(payload["args"]["activity"]["details"], "ScopeEye Bridge · IRFD_TWR (118.100)");
        assert_eq!(payload["args"]["activity"]["state"], "5 aircraft in IRCC FIR");
        assert_eq!(payload["args"]["activity"]["assets"]["large_image"], RPC_LARGE_IMAGE_URL);
        assert_eq!(payload["args"]["activity"]["assets"]["large_text"], RPC_LARGE_TEXT);
        assert_eq!(payload["args"]["activity"]["timestamps"]["start"], 200);
    }
}
