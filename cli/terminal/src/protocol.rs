//! The meet signalling protocol (docs: public/moqqy/meet/protocol.js and
//! moqqy's web/meet-protocol.md): JSON messages over one WebSocket.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const PROTOCOL_VERSION: u32 = 1;
/// Characters in a display name and in a chat line.
pub const MAX_NAME: usize = 60;
pub const MAX_TEXT: usize = 2000;

/// Close codes after which a client must not reconnect.
pub fn close_reason(code: u16) -> Option<&'static str> {
    match code {
        4404 => Some("not-found"),
        4403 => Some("forbidden"),
        4410 => Some("removed"),
        4429 => Some("full"),
        4409 => Some("replaced"),
        c if (4000..5000).contains(&c) => Some("closed-by-server"),
        _ => None,
    }
}

/// Why a call ended, in words for the screen.
pub fn end_text(reason: &str) -> &'static str {
    match reason {
        "left" => "You left the call.",
        "not-found" => "There is no call with that code.",
        "forbidden" => "This server did not let you join.",
        "removed" => "You were taken out of the call.",
        "full" => "The call is full.",
        "replaced" => "You joined this call somewhere else.",
        "closed-by-server" => "The server ended the call.",
        "unreachable" => "The call's server cannot be reached.",
        _ => "The call ended.",
    }
}

/// A person in the call, as the server describes them.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Person {
    pub id: String,
    pub name: String,
    pub mic: bool,
    pub cam: bool,
    pub hand: bool,
    /// Tracks they publish now, with each run's number.
    pub media: BTreeMap<String, u64>,
    pub media_state: Option<String>,
    pub metadata: Option<serde_json::Value>,
    pub joined_at: Option<f64>,
    pub away: bool,
    pub grace_ms: Option<u64>,
}

impl Person {
    /// Whether their pictures and sound can reach anyone.
    pub fn media_ok(&self) -> bool {
        !self.away && self.media_state.as_deref().is_none_or(|s| s == "connected")
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ChatLine {
    pub id: serde_json::Value,
    pub at: f64,
    /// "text", "join" or "leave".
    pub kind: String,
    pub from: Option<String>,
    pub name: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Welcome {
    #[serde(default)]
    pub v: u32,
    pub room: String,
    #[serde(rename = "self")]
    pub me: Person,
    pub namespace: String,
    pub prefix: String,
    #[serde(default)]
    pub relay: Option<String>,
    #[serde(default)]
    pub peers: Vec<Person>,
    #[serde(default)]
    pub chat: Vec<ChatLine>,
    #[serde(default)]
    pub resume_token: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ServerMessage {
    Welcome(Box<Welcome>),
    Join {
        peer: Person,
        #[serde(default)]
        back: bool,
    },
    Update {
        peer: Person,
    },
    #[serde(rename_all = "camelCase")]
    Leave {
        id: String,
        #[serde(default)]
        away: bool,
        #[serde(default)]
        grace_ms: Option<u64>,
    },
    Chat {
        message: ChatLine,
    },
    Signal {
        #[serde(default)]
        from: String,
        #[serde(default)]
        data: serde_json::Value,
    },
    Error {
        #[serde(default)]
        code: String,
        #[serde(default)]
        message: String,
    },
    #[serde(other)]
    Unknown,
}

/// What this client says about itself in hello and update.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SelfState {
    pub name: String,
    pub mic: bool,
    pub cam: bool,
    pub hand: bool,
    pub media: BTreeMap<String, u64>,
    pub media_state: String,
}

/// Everything needed to say hello again after a dropped connection.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Resume {
    pub id: String,
    pub token: String,
    pub joined_at: Option<f64>,
}

pub fn hello(me: &SelfState, resume: Option<&Resume>) -> serde_json::Value {
    let mut m = serde_json::json!({
        "type": "hello",
        "v": PROTOCOL_VERSION,
        "name": me.name,
        "mic": me.mic,
        "cam": me.cam,
        "hand": me.hand,
        "mediaState": me.media_state,
    });
    if let Some(r) = resume {
        m["resume"] = r.id.clone().into();
        m["resumeToken"] = r.token.clone().into();
        if let Some(at) = r.joined_at {
            m["joinedAt"] = at.into();
        }
        m["media"] = serde_json::to_value(&me.media).unwrap();
    }
    m
}

pub fn update(me: &SelfState) -> serde_json::Value {
    serde_json::json!({
        "type": "update",
        "name": me.name,
        "mic": me.mic,
        "cam": me.cam,
        "hand": me.hand,
        "media": me.media,
        "mediaState": me.media_state,
    })
}

pub fn chat(text: &str) -> serde_json::Value {
    let text: String = text.chars().take(MAX_TEXT).collect();
    serde_json::json!({ "type": "chat", "text": text })
}

/// A display name: one line, trimmed, at most 60 characters.
pub fn clean_name(name: &str) -> String {
    let one: String = name
        .chars()
        .filter(|c| !c.is_control() && !('\u{200b}'..='\u{200f}').contains(c) && !('\u{202a}'..='\u{202e}').contains(c))
        .collect();
    one.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_NAME)
        .collect()
}

/// Letters in meeting codes: lowercase without i, l and o.
pub const CODE_LETTERS: &str = "abcdefghjkmnpqrstuvwxyz";

/// A meeting code from whatever someone typed or pasted: a link ending in
/// the code, capitals, spaces or no dashes (codes.js's parseCode).
pub fn parse_code(input: &str) -> Option<String> {
    let mut text = input.trim().to_lowercase();
    if let Some(rest) = text.split_once("://").map(|(_, r)| r.to_string()) {
        // The last path segment of a link, before any query or fragment.
        let path = rest.split(['?', '#']).next().unwrap_or("");
        let path = path.split_once('/').map_or("", |(_, p)| p);
        text = path.trim_end_matches('/').rsplit('/').next().unwrap_or("").to_string();
    }
    let letters: String = text.chars().filter(|c| c.is_ascii_lowercase()).collect();
    if letters.chars().count() != 9 || !letters.chars().all(|c| CODE_LETTERS.contains(c)) {
        return None;
    }
    Some(format!("{}-{}-{}", &letters[..3], &letters[3..6], &letters[6..]))
}

/// A server address from a meeting link, if `input` is one.
pub fn server_of_link(input: &str) -> Option<String> {
    let url = url::Url::parse(input.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let mut origin = url.origin().ascii_serialization();
    if origin == "null" {
        return None;
    }
    origin.truncate(origin.trim_end_matches('/').len());
    Some(origin)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_like_codes_js() {
        assert_eq!(parse_code("kfr-tmb-wad").as_deref(), Some("kfr-tmb-wad"));
        assert_eq!(parse_code("  KFR TMB WAD ").as_deref(), Some("kfr-tmb-wad"));
        assert_eq!(parse_code("kfrtmbwad").as_deref(), Some("kfr-tmb-wad"));
        assert_eq!(
            parse_code("https://meet.moqqy.com/join/kfr-tmb-wad").as_deref(),
            Some("kfr-tmb-wad")
        );
        assert_eq!(
            parse_code("https://meet.moqqy.com/r/kfr-tmb-wad/?x=1#y").as_deref(),
            Some("kfr-tmb-wad")
        );
        assert_eq!(parse_code("kfr-tmb-wa"), None);
        assert_eq!(parse_code("kfr-tmb-wal"), None, "l is not a code letter");
        assert_eq!(parse_code("https://meet.moqqy.com/"), None);
    }

    #[test]
    fn servers_from_links() {
        assert_eq!(
            server_of_link("https://meet.moqqy.com/join/kfr-tmb-wad").as_deref(),
            Some("https://meet.moqqy.com")
        );
        assert_eq!(
            server_of_link("http://localhost:8787/join/x").as_deref(),
            Some("http://localhost:8787")
        );
        assert_eq!(server_of_link("kfr-tmb-wad"), None);
    }

    #[test]
    fn welcome_and_messages_parse() {
        let w: ServerMessage = serde_json::from_str(
            r#"{"type":"welcome","v":1,"room":"kfr-tmb-wad","self":{"id":"a1b2c3d4","name":"Ada","mic":true,"cam":false,"hand":false,"media":{},"mediaState":"off","metadata":null,"joinedAt":1765880000000},
            "namespace":"moqqy/meet/kfr-tmb-wad","prefix":"moqqy/meet/kfr-tmb-wad/a1b2c3d4","relay":"https://relay.example/token",
            "peers":[{"id":"00000001","name":"Bo","mic":true,"cam":true,"hand":false,"media":{"audio":1765880000123,"video":1765880004567},"mediaState":"connected","metadata":null,"joinedAt":1}],
            "chat":[{"id":3,"at":5,"kind":"join","from":"00000001","name":"Bo","text":""}],"resumeToken":"0123456789abcdef0123456789abcdef"}"#,
        )
        .unwrap();
        let ServerMessage::Welcome(w) = w else { panic!() };
        assert_eq!(w.me.id, "a1b2c3d4");
        assert_eq!(w.peers[0].media["video"], 1_765_880_004_567);
        assert!(w.peers[0].media_ok());
        let leave: ServerMessage =
            serde_json::from_str(r#"{"type":"leave","id":"00000001","away":true,"graceMs":15000}"#).unwrap();
        assert_eq!(
            leave,
            ServerMessage::Leave {
                id: "00000001".into(),
                away: true,
                grace_ms: Some(15000)
            }
        );
        let other: ServerMessage = serde_json::from_str(r#"{"type":"something-new","x":1}"#).unwrap();
        assert_eq!(other, ServerMessage::Unknown);
    }

    #[test]
    fn hello_carries_resume_only_when_resuming() {
        let me = SelfState {
            name: "Ada".into(),
            mic: true,
            media_state: "off".into(),
            ..Default::default()
        };
        let h = hello(&me, None);
        assert_eq!(h["type"], "hello");
        assert!(h.get("resume").is_none());
        let r = Resume {
            id: "a1b2c3d4".into(),
            token: "t".into(),
            joined_at: Some(5.0),
        };
        let h = hello(&me, Some(&r));
        assert_eq!(h["resume"], "a1b2c3d4");
        assert_eq!(h["resumeToken"], "t");
        assert_eq!(h["joinedAt"], 5.0);
    }

    #[test]
    fn names_are_cleaned() {
        assert_eq!(clean_name("  Ada \n Lovelace\u{200b} "), "Ada Lovelace");
        assert_eq!(clean_name(&"x".repeat(100)).len(), 60);
    }
}
