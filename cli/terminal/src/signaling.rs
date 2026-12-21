//! The room's WebSocket: hello and welcome, keep-alive pings, and
//! reconnecting with backoff (and resume) when the connection drops, as
//! the browser's signaling.js does.

use crate::protocol::{self, close_reason, Resume, SelfState, ServerMessage, Welcome};
use futures_util::{SinkExt, StreamExt};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::{sleep, timeout, Instant};
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::Message;

pub const PING: Duration = Duration::from_secs(25);
const WELCOME_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_FAILURES_BEFORE_WELCOME: u32 = 12;
const GIVE_UP: Duration = Duration::from_secs(600);

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// "connecting", "connected", "reconnecting".
    State(&'static str),
    /// After every (re)connect.
    Welcome(Box<Welcome>),
    Message(ServerMessage),
    /// The connection is over for good, with the protocol's reason.
    Ended(String),
}

pub enum Command {
    Send(serde_json::Value),
    Leave,
}

/// A running signalling connection. Drop or send `Leave` to end it.
pub struct Signaling {
    pub commands: mpsc::UnboundedSender<Command>,
    pub events: mpsc::UnboundedReceiver<Event>,
}

/// The room's WebSocket URL from a server address and a room code.
pub fn socket_url(server: &str, room: &str) -> Result<String, String> {
    let mut url = url::Url::parse(server).map_err(|e| format!("{server} is not a server address: {e}"))?;
    let scheme = match url.scheme() {
        "https" | "wss" => "wss",
        "http" | "ws" => "ws",
        other => return Err(format!("{other}: is not an http, https, ws or wss address")),
    };
    url.set_scheme(scheme)
        .map_err(|_| "cannot use that address".to_string())?;
    let base = url.path().trim_end_matches('/').to_string();
    url.set_path(&format!("{base}/api/meet/{room}/ws"));
    url.set_query(None);
    Ok(url.to_string())
}

/// Starts connecting. `me` is read for each hello, so it stays current
/// across reconnects.
pub fn start(url: String, me: Arc<Mutex<SelfState>>) -> Signaling {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    tokio::spawn(run(url, me, cmd_rx, ev_tx));
    Signaling {
        commands: cmd_tx,
        events: ev_rx,
    }
}

enum Outcome {
    /// Dropped: reconnect.
    Dropped,
    /// Over for good.
    Ended(String),
}

async fn run(
    url: String,
    me: Arc<Mutex<SelfState>>,
    mut commands: mpsc::UnboundedReceiver<Command>,
    events: mpsc::UnboundedSender<Event>,
) {
    let mut resume: Option<Resume> = None;
    let mut failures = 0u32;
    let mut failing_since: Option<Instant> = None;
    loop {
        let _ = events.send(Event::State(if resume.is_some() {
            "reconnecting"
        } else {
            "connecting"
        }));
        let outcome = once(
            &url,
            &me,
            &mut resume,
            &mut commands,
            &events,
            &mut failures,
            &mut failing_since,
        )
        .await;
        match outcome {
            Outcome::Ended(reason) => {
                let _ = events.send(Event::Ended(reason));
                return;
            }
            Outcome::Dropped => {
                failures += 1;
                let since = *failing_since.get_or_insert_with(Instant::now);
                let gives_up = if resume.is_none() {
                    failures > MAX_FAILURES_BEFORE_WELCOME
                } else {
                    failures > MAX_FAILURES_BEFORE_WELCOME && since.elapsed() >= GIVE_UP
                };
                if gives_up {
                    let _ = events.send(Event::Ended("unreachable".into()));
                    return;
                }
                let _ = events.send(Event::State(if resume.is_some() {
                    "reconnecting"
                } else {
                    "connecting"
                }));
                let backoff = Duration::from_millis((500u64 << failures.min(5)).min(8000));
                // A leave while waiting ends it at once.
                tokio::select! {
                    _ = sleep(backoff) => {}
                    c = commands.recv() => {
                        if matches!(c, None | Some(Command::Leave)) {
                            let _ = events.send(Event::Ended("left".into()));
                            return;
                        }
                    }
                }
            }
        }
    }
}

async fn once(
    url: &str,
    me: &Arc<Mutex<SelfState>>,
    resume: &mut Option<Resume>,
    commands: &mut mpsc::UnboundedReceiver<Command>,
    events: &mpsc::UnboundedSender<Event>,
    failures: &mut u32,
    failing_since: &mut Option<Instant>,
) -> Outcome {
    let connect = timeout(WELCOME_TIMEOUT, tokio_tungstenite::connect_async(url)).await;
    let mut ws = match connect {
        Ok(Ok((ws, _))) => ws,
        Ok(Err(tokio_tungstenite::tungstenite::Error::Http(response))) => {
            // The server refused the upgrade: a wrong address or no such room.
            if response.status().as_u16() == 404 {
                return Outcome::Ended("not-found".into());
            }
            if response.status().as_u16() == 403 {
                return Outcome::Ended("forbidden".into());
            }
            return Outcome::Dropped;
        }
        _ => return Outcome::Dropped,
    };
    let hello = protocol::hello(&me.lock().unwrap().clone(), resume.as_ref());
    if ws.send(Message::text(hello.to_string())).await.is_err() || ws.send(Message::text("ping")).await.is_err() {
        return Outcome::Dropped;
    }
    let mut welcomed = false;
    let welcome_deadline = Instant::now()
        + if resume.is_some() {
            Duration::from_secs(4)
        } else {
            WELCOME_TIMEOUT
        };
    let mut answers = false;
    let mut last_heard = Instant::now();
    let mut next_ping = Instant::now() + PING;
    loop {
        let deadline = if welcomed {
            next_ping
        } else {
            welcome_deadline.min(next_ping)
        };
        tokio::select! {
            msg = ws.next() => {
                let Some(Ok(msg)) = msg else { return Outcome::Dropped };
                last_heard = Instant::now();
                match msg {
                    Message::Text(text) => {
                        if text.as_str() == "pong" {
                            answers = true;
                            continue;
                        }
                        let Ok(m) = serde_json::from_str::<ServerMessage>(text.as_str()) else { continue };
                        match m {
                            ServerMessage::Welcome(w) => {
                                welcomed = true;
                                *failures = 0;
                                *failing_since = None;
                                *resume = Some(Resume {
                                    id: w.me.id.clone(),
                                    token: w.resume_token.clone().unwrap_or_default(),
                                    joined_at: w.me.joined_at,
                                });
                                let _ = events.send(Event::State("connected"));
                                let _ = events.send(Event::Welcome(w));
                            }
                            other => {
                                let _ = events.send(Event::Message(other));
                            }
                        }
                    }
                    Message::Close(frame) => {
                        let code = frame.map(|f| u16::from(f.code)).unwrap_or(1005);
                        return match close_reason(code) {
                            Some(reason) => Outcome::Ended(reason.into()),
                            None => Outcome::Dropped,
                        };
                    }
                    _ => {}
                }
            }
            c = commands.recv() => {
                match c {
                    Some(Command::Send(m)) => {
                        if welcomed && ws.send(Message::text(m.to_string())).await.is_err() {
                            return Outcome::Dropped;
                        }
                    }
                    None | Some(Command::Leave) => {
                        let _ = ws.close(Some(tokio_tungstenite::tungstenite::protocol::CloseFrame {
                            code: CloseCode::Normal,
                            reason: "bye".into(),
                        })).await;
                        return Outcome::Ended("left".into());
                    }
                }
            }
            _ = tokio::time::sleep_until(deadline) => {
                if !welcomed && Instant::now() >= welcome_deadline {
                    return Outcome::Dropped;
                }
                if Instant::now() >= next_ping {
                    if answers && last_heard.elapsed() > PING * 2 {
                        return Outcome::Dropped;
                    }
                    if ws.send(Message::text("ping")).await.is_err() {
                        return Outcome::Dropped;
                    }
                    next_ping = Instant::now() + PING;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn socket_urls() {
        assert_eq!(
            socket_url("https://meet.moqqy.com", "kfr-tmb-wad").unwrap(),
            "wss://meet.moqqy.com/api/meet/kfr-tmb-wad/ws"
        );
        assert_eq!(
            socket_url("http://127.0.0.1:8787/", "kfr-tmb-wad").unwrap(),
            "ws://127.0.0.1:8787/api/meet/kfr-tmb-wad/ws"
        );
        assert!(socket_url("ftp://x", "a").is_err());
    }
}
