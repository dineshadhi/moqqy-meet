//! The meet server's HTTP route for making a call.

pub const DEFAULT_SERVER: &str = "https://meet.moqqy.com";

#[derive(Debug, thiserror::Error)]
pub enum ServerError {
    #[error("{0}")]
    Http(String),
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

/// POST /api/meet: makes a call and gives its code.
pub async fn create(server: &str) -> Result<String, ServerError> {
    let r = client()
        .post(api(server, "/api/meet"))
        .json(&serde_json::json!({}))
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
