//! The call's media connection: one MoQ session to the relay, through the
//! moqqy crate, that publishes this person's tracks under their own
//! namespace and subscribes to everyone else's, as room.js does.
//!
//! The session reconnects on its own. After each connect it sends
//! [`MoqEvent::Connected`], and the call starts a new run of each track
//! (a run's groups start at its run number, a clock time in ms).

use moqqy::coding::TrackNamespace;
use moqqy::io::ClientOptions;
use moqqy::message::SubscriptionFilter;
use moqqy::pubsub::{Publisher, PublisherEvent, Subscriber, SubscriberEvent};
use moqqy::session::SessionEvent;
use moqqy::tokio::Client;
use rustls_pki_types::CertificateDer;
use std::collections::{BTreeMap, HashMap};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::{sleep, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Audio,
    Video,
}

impl Kind {
    pub fn track(self) -> &'static str {
        match self {
            Kind::Audio => moqqy_meet_media::frame::AUDIO_TRACK,
            Kind::Video => moqqy_meet_media::frame::VIDEO_TRACK,
        }
    }

    pub fn priority(self) -> u8 {
        match self {
            Kind::Audio => moqqy_meet_media::frame::AUDIO_PRIORITY,
            Kind::Video => moqqy_meet_media::frame::VIDEO_PRIORITY,
        }
    }

    pub fn from_track(name: &str) -> Option<Kind> {
        match name {
            "audio" => Some(Kind::Audio),
            "video" => Some(Kind::Video),
            _ => None,
        }
    }
}

/// One subscription: a person's track, at one run.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SubKey {
    pub peer: String,
    pub kind: Kind,
    pub run: u64,
}

#[derive(Debug)]
pub enum MoqCommand {
    /// Starts a new run of a track: its next frame opens group `run`.
    StartRun {
        kind: Kind,
        run: u64,
    },
    /// Ends a track's run (camera off).
    EndRun {
        kind: Kind,
    },
    /// One object. `new_group` starts the next group (ignored for the
    /// first frame of a run, which opens the run's own group).
    Frame {
        kind: Kind,
        new_group: bool,
        payload: Vec<u8>,
    },
    Subscribe {
        key: SubKey,
        namespace: String,
    },
    Unsubscribe {
        key: SubKey,
    },
    Close,
}

#[derive(Debug)]
pub enum MoqEvent {
    /// "connecting", "connected", "reconnecting" or "failed" (still
    /// trying), as the protocol's mediaState.
    State(&'static str, Option<String>),
    /// A session is ready: start runs of what is on.
    Connected(ConnectInfo),
    /// The connection's numbers, about once a second.
    Stats(crate::stats::Sample),
    /// Someone subscribed to one of our tracks: send a keyframe (video) or
    /// start a group (audio) now.
    Subscribed(Kind),
    Object {
        key: SubKey,
        group: u64,
        payload: bytes::Bytes,
    },
}

/// What the relay said about itself when the session opened.
#[derive(Debug, Clone)]
pub struct ConnectInfo {
    pub webtransport: bool,
    pub software: Option<String>,
    /// The data center in the CONNECT response's cf-ray, if the relay is
    /// behind Cloudflare and sent one.
    pub ray_colo: Option<String>,
}

pub struct MoqOptions {
    pub relay: String,
    pub prefix: String,
    pub extra_roots: Vec<CertificateDer<'static>>,
}

/// Starts the media connection task.
pub fn start(options: MoqOptions) -> (mpsc::Sender<MoqCommand>, mpsc::UnboundedReceiver<MoqEvent>) {
    let (cmd_tx, cmd_rx) = mpsc::channel(256);
    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    tokio::spawn(run(options, cmd_rx, ev_tx));
    (cmd_tx, ev_rx)
}

struct Wanted {
    namespace: String,
    /// The live request id on the current session.
    id: Option<u64>,
    /// When to try again after a refusal or an end.
    retry_at: Option<Instant>,
}

async fn run(options: MoqOptions, mut commands: mpsc::Receiver<MoqCommand>, events: mpsc::UnboundedSender<MoqEvent>) {
    let mut wanted: BTreeMap<SubKey, Wanted> = BTreeMap::new();
    let mut failures = 0u32;
    let mut ever = false;
    loop {
        let _ = events.send(MoqEvent::State(
            if failures > 0 {
                "failed"
            } else if ever {
                "reconnecting"
            } else {
                "connecting"
            },
            None,
        ));
        let client_options = ClientOptions {
            extra_roots: options.extra_roots.clone(),
            implementation: Some(concat!("moqqy-meet-cli/", env!("CARGO_PKG_VERSION")).into()),
            ..ClientOptions::default()
        };
        let client = tokio::select! {
            c = Client::connect(&options.relay, client_options, Duration::from_secs(10)) => c,
            stop = drain_until_ready(&mut commands, &mut wanted) => {
                if stop { return; }
                continue;
            }
        };
        let client = match client {
            Ok(c) => c,
            Err(e) => {
                failures += 1;
                let _ = events.send(MoqEvent::State("failed", Some(e.to_string())));
                let backoff = Duration::from_millis((1500u64 << failures.min(3)).min(8000));
                tokio::select! {
                    _ = sleep(backoff) => {}
                    stop = drain_until_ready(&mut commands, &mut wanted) => if stop { return },
                }
                continue;
            }
        };
        failures = 0;
        ever = true;
        match session(client, &options, &mut commands, &events, &mut wanted).await {
            Ended::Closed => return,
            Ended::Lost(why) => {
                let _ = events.send(MoqEvent::State("reconnecting", Some(why)));
                sleep(Duration::from_millis(500)).await;
            }
        }
    }
}

/// While not connected: keep the wanted subscriptions current and drop
/// media. Returns true on Close.
async fn drain_until_ready(commands: &mut mpsc::Receiver<MoqCommand>, wanted: &mut BTreeMap<SubKey, Wanted>) -> bool {
    loop {
        match commands.recv().await {
            None | Some(MoqCommand::Close) => return true,
            Some(MoqCommand::Subscribe { key, namespace }) => {
                wanted.insert(
                    key,
                    Wanted {
                        namespace,
                        id: None,
                        retry_at: None,
                    },
                );
            }
            Some(MoqCommand::Unsubscribe { key }) => {
                wanted.remove(&key);
            }
            Some(_) => {}
        }
    }
}

enum Ended {
    Closed,
    Lost(String),
}

async fn session(
    mut client: Client,
    options: &MoqOptions,
    commands: &mut mpsc::Receiver<MoqCommand>,
    events: &mpsc::UnboundedSender<MoqEvent>,
    wanted: &mut BTreeMap<SubKey, Wanted>,
) -> Ended {
    let id = client.id();
    let mut publisher = Publisher::new(TrackNamespace::from_path(&options.prefix));
    publisher.add_track(Kind::Audio.track(), Kind::Audio.priority());
    publisher.add_track(Kind::Video.track(), Kind::Video.priority());
    let mut subscriber = Subscriber::new();
    {
        let (s, ep) = client.session();
        if let Err(e) = publisher.announce(s, ep) {
            return Ended::Lost(e.to_string());
        }
    }
    // Run state per track: Some(run) until its first frame is written.
    let mut fresh: HashMap<Kind, u64> = HashMap::new();
    let mut live: HashMap<Kind, bool> = HashMap::new();
    let mut by_id: HashMap<u64, SubKey> = HashMap::new();
    for w in wanted.values_mut() {
        w.id = None;
        w.retry_at = Some(Instant::now());
    }
    let _ = events.send(MoqEvent::State("connected", None));
    let _ = events.send(MoqEvent::Connected(ConnectInfo {
        webtransport: client.is_webtransport(),
        software: client.peer_implementation(),
        ray_colo: crate::stats::colo_from_headers(client.response_headers()),
    }));
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    let mut sampled = Instant::now() - Duration::from_secs(1);
    loop {
        tokio::select! {
            event = client.next_event() => {
                let event = match event {
                    Ok(e) => e,
                    Err(e) => return Ended::Lost(e.to_string()),
                };
                if let SessionEvent::Closed { reason } = &event {
                    return Ended::Lost(reason.clone());
                }
                match publisher.handle(&mut client, id, &event) {
                    Some(PublisherEvent::Subscribed { track, .. }) => {
                        if let Some(kind) = std::str::from_utf8(&track).ok().and_then(Kind::from_track) {
                            let _ = events.send(MoqEvent::Subscribed(kind));
                        }
                    }
                    Some(PublisherEvent::AnnounceRefused { reason, .. }) => {
                        return Ended::Lost(format!("the relay refused this person's namespace: {reason}"));
                    }
                    _ => {}
                }
                match subscriber.handle(id, &event) {
                    Some(SubscriberEvent::Object { id: rid, group, payload, .. }) => {
                        if let Some(key) = by_id.get(&rid) {
                            let _ = events.send(MoqEvent::Object { key: key.clone(), group, payload });
                        }
                    }
                    Some(SubscriberEvent::Refused { id: rid, .. }) | Some(SubscriberEvent::Ended { id: rid, .. }) => {
                        // Not published yet, or the relay ended it: try again
                        // while the run is still listed.
                        if let Some(key) = by_id.remove(&rid) {
                            if let Some(w) = wanted.get_mut(&key) {
                                w.id = None;
                                w.retry_at = Some(Instant::now() + Duration::from_millis(1500));
                            }
                        }
                    }
                    _ => {}
                }
                if client.flush().await.is_err() {
                    return Ended::Lost("the network stopped".into());
                }
            }
            command = commands.recv() => {
                let Some(command) = command else { return close(client).await };
                match command {
                    MoqCommand::Close => return close(client).await,
                    MoqCommand::StartRun { kind, run } => {
                        fresh.insert(kind, run);
                        live.insert(kind, true);
                    }
                    MoqCommand::EndRun { kind } => {
                        fresh.remove(&kind);
                        live.insert(kind, false);
                        publisher.end_track(&mut client, kind.track().as_bytes());
                    }
                    MoqCommand::Frame { kind, new_group, payload } => {
                        if !live.get(&kind).copied().unwrap_or(false) {
                            continue;
                        }
                        let track = kind.track().as_bytes();
                        let result = if let Some(run) = fresh.remove(&kind) {
                            publisher
                                .start_group(&mut client, track, run)
                                .and_then(|()| publisher.write(&mut client, track, false, Default::default(), payload))
                        } else {
                            publisher.write(&mut client, track, new_group, Default::default(), payload)
                        };
                        if result.is_err() {
                            continue;
                        }
                    }
                    MoqCommand::Subscribe { key, namespace } => {
                        wanted.insert(key, Wanted { namespace, id: None, retry_at: Some(Instant::now()) });
                    }
                    MoqCommand::Unsubscribe { key } => {
                        if let Some(Wanted { id: Some(rid), .. }) = wanted.remove(&key) {
                            by_id.remove(&rid);
                            let (s, ep) = client.session();
                            let _ = subscriber.unsubscribe(s, ep, rid);
                        }
                    }
                }
                subscribe_due(&mut client, &mut subscriber, wanted, &mut by_id);
                if client.flush().await.is_err() {
                    return Ended::Lost("the network stopped".into());
                }
            }
            _ = tick.tick() => {
                if sampled.elapsed() >= Duration::from_secs(1) {
                    sampled = Instant::now();
                    if let Some(s) = client.stats() {
                        let _ = events.send(MoqEvent::Stats(crate::stats::Sample {
                            rtt: s.rtt,
                            min_rtt: s.min_rtt,
                            sent_packets: s.sent_packets,
                            lost_packets: s.lost_packets,
                            retransmitted_bytes: s.retransmitted_bytes,
                            send_rate: s.estimated_send_rate,
                            queued_bytes: client.queued_bytes(),
                        }));
                    }
                }
                subscribe_due(&mut client, &mut subscriber, wanted, &mut by_id);
                if client.flush().await.is_err() {
                    return Ended::Lost("the network stopped".into());
                }
            }
        }
    }
}

fn subscribe_due(
    client: &mut Client,
    subscriber: &mut Subscriber,
    wanted: &mut BTreeMap<SubKey, Wanted>,
    by_id: &mut HashMap<u64, SubKey>,
) {
    let now = Instant::now();
    for (key, w) in wanted.iter_mut() {
        if w.id.is_some() || w.retry_at.is_some_and(|t| t > now) {
            continue;
        }
        let (s, ep) = client.session();
        match subscriber.subscribe(
            s,
            ep,
            TrackNamespace::from_path(&w.namespace),
            key.kind.track(),
            SubscriptionFilter::NextGroupStart,
        ) {
            Ok(rid) => {
                w.id = Some(rid);
                w.retry_at = None;
                by_id.insert(rid, key.clone());
            }
            Err(_) => w.retry_at = Some(now + Duration::from_secs(1)),
        }
    }
}

async fn close(client: Client) -> Ended {
    let _ = client.close(0, "left").await;
    Ended::Closed
}
