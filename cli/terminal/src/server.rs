//! The meet server's HTTP routes: its settings, and making a call.

use serde::Deserialize;

pub const DEFAULT_SERVER: &str = "https://meet.moqqy.com";

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    pub title: String,
    /// Who may start a call: "open", "key", "turnstile" or "closed".
    pub create: String,
    /// Whether the server hands out a media relay.
    pub media: bool,
    #[serde(rename = "maxParticipants")]
    pub max_participants: u32,
}

#[derive(Debug, thiserror::Error)]
pub enum ServerError {
    #[error("{0}")]
    Http(String),
    #[error(
        "{server} asks for a browser check (Turnstile) before starting a call, which a terminal cannot do. \
         Start the call at {server} in a browser, then join it here with: moqqy-meet join <code>"
    )]
    NeedsBrowserCheck { server: String },
    #[error("{server} needs a key to start a call: pass it with --key or MOQQY_MEET_KEY")]
    NeedsKey { server: String },
    #[error("{server} does not let anyone start calls")]
    Closed { server: String },
    #[error("{0}")]
    Refused(String),
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(concat!("moqqy-meet-cli/", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .expect("a reqwest client")
}

fn api(server: &str, path: &str) -> String {
    format!("{}{path}", server.trim_end_matches('/'))
}

/// GET /api/config. Servers without it (the meet library on its own) give
/// a default.
pub async fn config(server: &str) -> Result<ServerConfig, ServerError> {
    let r = client()
        .get(api(server, "/api/config"))
        .send()
        .await
        .map_err(|e| ServerError::Http(format!("cannot reach {server}: {e}")))?;
    if !r.status().is_success() {
        return Ok(ServerConfig {
            create: "open".into(),
            media: true,
            ..ServerConfig::default()
        });
    }
    r.json()
        .await
        .map_err(|e| ServerError::Http(format!("{server} sent settings this app cannot read: {e}")))
}

/// POST /api/meet: makes a call and gives its code.
pub async fn create(server: &str, key: Option<&str>) -> Result<String, ServerError> {
    let settings = config(server).await?;
    match settings.create.as_str() {
        "turnstile" => return Err(ServerError::NeedsBrowserCheck { server: server.into() }),
        "key" if key.is_none() => return Err(ServerError::NeedsKey { server: server.into() }),
        "closed" => return Err(ServerError::Closed { server: server.into() }),
        _ => {}
    }
    let body = match key {
        Some(k) => serde_json::json!({ "key": k }),
        None => serde_json::json!({}),
    };
    let r = client()
        .post(api(server, "/api/meet"))
        .json(&body)
        .send()
        .await
        .map_err(|e| ServerError::Http(format!("cannot reach {server}: {e}")))?;
    let status = r.status();
    let answer: serde_json::Value = r.json().await.unwrap_or_default();
    if status.is_success() {
        if let Some(room) = answer.get("room").and_then(|v| v.as_str()) {
            return Ok(room.to_string());
        }
    }
    let why = answer
        .get("error")
        .and_then(|v| v.as_str())
        .unwrap_or("no reason given");
    Err(ServerError::Refused(format!(
        "{server} did not start a call ({status}): {why}"
    )))
}

/// A call's link, as the browser app shows it.
pub fn link(server: &str, room: &str) -> String {
    format!("{}/join/{room}", server.trim_end_matches('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links() {
        assert_eq!(
            link("https://meet.moqqy.com/", "kfr-tmb-wad"),
            "https://meet.moqqy.com/join/kfr-tmb-wad"
        );
    }
}
