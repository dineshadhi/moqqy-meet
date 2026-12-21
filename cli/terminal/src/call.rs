//! A call: the room's signalling, the media connection, this person's
//! encoders and everyone else's decoders, and the state the screen draws.

use crate::local::Local;
use crate::moq::{self, Kind, MoqCommand, MoqEvent, MoqOptions, SubKey};
use crate::protocol::{self, ChatLine, Person, SelfState, ServerMessage, Welcome};
use crate::signaling::{self, Command, Event};
use crate::stats;
use moqqy_meet_media::frame::{now_micros, Frame};
use moqqy_meet_media::image::{fit_size, I420};
use moqqy_meet_media::opus::{AudioFramer, Decoder as OpusDecoder};
use moqqy_meet_media::video::{VideoDecoder, VideoEncoder};
use rustls_pki_types::CertificateDer;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// The camera's frame rate as sent, as the browser sends it. The size and
/// bit rate come from the resolution picked in the lobby or --resolution.
pub const SEND_FPS: u32 = 30;
pub const KEYFRAME_MS: u32 = 2000;
pub const AUDIO_BITRATE: u32 = 64_000;

#[derive(Clone, Debug, Default)]
pub struct PersonView {
    pub person: Person,
    pub video: Option<Arc<I420>>,
    pub video_at: Option<Instant>,
    pub video_error: Option<String>,
    pub codec: Option<String>,
    pub level: f32,
    /// When they left on purpose or ran out of grace time.
    pub away_since: Option<Instant>,
    /// What arrives from them, for the stats view.
    pub video_stats: stats::Track,
    pub audio_stats: stats::Track,
}

#[derive(Clone, Debug)]
pub struct ChatEntry {
    pub kind: String,
    pub name: String,
    pub text: String,
    pub mine: bool,
}

/// What the screen shows.
#[derive(Clone, Debug, Default)]
pub struct View {
    pub room: String,
    pub link: String,
    /// "connecting", "connected", "reconnecting".
    pub connection: String,
    pub media_error: Option<String>,
    pub me: SelfState,
    pub my_id: String,
    /// Everyone else, in the order they joined.
    pub people: BTreeMap<String, PersonView>,
    pub order: Vec<String>,
    pub chat: Vec<ChatEntry>,
    pub unread: usize,
    pub ended: Option<String>,
    pub notice: Option<(String, Instant)>,
    pub sent_frames: u64,
    pub received_frames: u64,
    pub relay: Option<String>,
    /// The relay connection and what you send, for the stats view.
    pub net: stats::Net,
    pub send_video: stats::Track,
    pub send_audio: stats::Track,
}

impl View {
    pub fn notify(&mut self, text: impl Into<String>) {
        self.notice = Some((text.into(), Instant::now()));
    }
}

/// What the screen asks the call to do.
#[derive(Debug)]
pub enum Action {
    ToggleMic,
    ToggleCamera,
    ToggleHand,
    Chat(String),
    ChatSeen,
    Leave,
}

pub struct CallOptions {
    pub server: String,
    pub room: String,
    pub name: String,
    pub relay_roots: Vec<CertificateDer<'static>>,
    /// Use this relay instead of the one the server hands out (tests).
    pub relay_override: Option<String>,
}

pub struct Call {
    pub view: Arc<Mutex<View>>,
    pub actions: mpsc::UnboundedSender<Action>,
    pub done: tokio::task::JoinHandle<()>,
}

pub fn start(options: CallOptions, local: Arc<Mutex<Local>>) -> Result<Call, String> {
    let url = signaling::socket_url(&options.server, &options.room)?;
    let (mic, cam) = {
        let l = local.lock().unwrap();
        (l.has_microphone() && !l.muted.load(Ordering::Relaxed), l.camera_on())
    };
    let me = Arc::new(Mutex::new(SelfState {
        name: protocol::clean_name(&options.name),
        mic,
        cam,
        hand: false,
        media: BTreeMap::new(),
        media_state: "off".into(),
    }));
    let view = Arc::new(Mutex::new(View {
        room: options.room.clone(),
        link: crate::server::link(&options.server, &options.room),
        connection: "connecting".into(),
        me: me.lock().unwrap().clone(),
        ..View::default()
    }));
    let (tx, rx) = mpsc::unbounded_channel();
    let sig = signaling::start(url, me.clone());
    let task = Task {
        options,
        local,
        me,
        view: view.clone(),
        sig: sig.commands,
        moq: None,
        welcome: None,
        subs: BTreeSet::new(),
        decoders: HashMap::new(),
        relay_url: None,
        last_run: 0,
        runs: HashMap::new(),
        video_tx: None,
        audio_tx: None,
        force_key: Arc::new(AtomicBool::new(false)),
        new_audio_group: Arc::new(AtomicBool::new(false)),
    };
    let done = tokio::spawn(task.run(sig.events, rx));
    Ok(Call {
        view,
        actions: tx,
        done,
    })
}

struct Task {
    options: CallOptions,
    local: Arc<Mutex<Local>>,
    me: Arc<Mutex<SelfState>>,
    view: Arc<Mutex<View>>,
    sig: mpsc::UnboundedSender<Command>,
    moq: Option<mpsc::Sender<MoqCommand>>,
    welcome: Option<Welcome>,
    subs: BTreeSet<SubKey>,
    decoders: HashMap<SubKey, Decoder>,
    /// The relay the media connection uses.
    relay_url: Option<String>,
    last_run: u64,
    /// Runs being published now.
    runs: HashMap<Kind, u64>,
    video_tx: Option<std::thread::JoinHandle<()>>,
    audio_tx: Option<std::thread::JoinHandle<()>>,
    force_key: Arc<AtomicBool>,
    new_audio_group: Arc<AtomicBool>,
}

impl Task {
    async fn run(mut self, mut sig: mpsc::UnboundedReceiver<Event>, mut actions: mpsc::UnboundedReceiver<Action>) {
        let mut moq_events: Option<mpsc::UnboundedReceiver<MoqEvent>> = None;
        let mut tick = tokio::time::interval(Duration::from_millis(500));
        loop {
            tokio::select! {
                e = sig.recv() => match e {
                    Some(e) => if self.on_signal(e, &mut moq_events) { break },
                    None => break,
                },
                e = async { moq_events.as_mut().unwrap().recv().await }, if moq_events.is_some() => {
                    match e {
                        Some(e) => self.on_moq(e).await,
                        None => moq_events = None,
                    }
                }
                a = actions.recv() => match a {
                    Some(Action::Leave) | None => {
                        let _ = self.sig.send(Command::Leave);
                    }
                    Some(a) => self.on_action(a).await,
                },
                _ = tick.tick() => self.on_tick(),
            }
        }
        self.stop_media().await;
    }

    fn send(&self, m: serde_json::Value) {
        let _ = self.sig.send(Command::Send(m));
    }

    fn send_update(&self) {
        let me = self.me.lock().unwrap().clone();
        self.view.lock().unwrap().me = me.clone();
        self.send(protocol::update(&me));
    }

    /// Returns true when the call is over.
    fn on_signal(&mut self, e: Event, moq_events: &mut Option<mpsc::UnboundedReceiver<MoqEvent>>) -> bool {
        match e {
            Event::State(s) => self.view.lock().unwrap().connection = s.into(),
            Event::Welcome(w) => {
                let first = self.welcome.is_none();
                let prefix_changed = self.welcome.as_ref().is_some_and(|old| old.prefix != w.prefix);
                {
                    let mut v = self.view.lock().unwrap();
                    v.my_id = w.me.id.clone();
                    v.room = w.room.clone();
                    v.relay = w.relay.clone();
                    if first {
                        v.chat = w.chat.iter().map(|c| chat_entry(c, &w.me.id)).collect();
                    }
                    let ids: BTreeSet<String> = w.peers.iter().map(|p| p.id.clone()).collect();
                    v.people.retain(|id, _| ids.contains(id));
                    v.order.retain(|id| ids.contains(id));
                    for p in &w.peers {
                        upsert(&mut v, p.clone());
                    }
                }
                let relay = self.options.relay_override.clone().or(w.relay.clone());
                if let (true, Some(relay)) = (first || prefix_changed, relay.clone()) {
                    if let Some(tx) = self.moq.take() {
                        let _ = tx.try_send(MoqCommand::Close);
                    }
                    self.relay_url = Some(relay.clone());
                    {
                        let mut v = self.view.lock().unwrap();
                        v.net.relay_host = url::Url::parse(&relay)
                            .ok()
                            .and_then(|u| u.host_str().map(str::to_string));
                        v.net.location = None;
                    }
                    let (tx, rx) = moq::start(MoqOptions {
                        relay,
                        prefix: w.prefix.clone(),
                        extra_roots: self.options.relay_roots.clone(),
                    });
                    self.start_encoders(tx.clone());
                    self.moq = Some(tx);
                    *moq_events = Some(rx);
                    self.subs.clear();
                    self.decoders.clear();
                } else if relay.is_none() {
                    self.view.lock().unwrap().media_error = Some("This call has no media relay: chat only.".into());
                }
                self.welcome = Some(*w);
                // Our state may have changed while reconnecting.
                self.send_update();
                self.sync_subscriptions();
            }
            Event::Message(m) => self.on_message(m),
            Event::Ended(reason) => {
                self.view.lock().unwrap().ended = Some(reason);
                return true;
            }
        }
        false
    }

    fn on_message(&mut self, m: ServerMessage) {
        let my_id = self.view.lock().unwrap().my_id.clone();
        match m {
            ServerMessage::Join { peer, back } => {
                if peer.id == my_id {
                    return;
                }
                let mut v = self.view.lock().unwrap();
                if !back && !v.people.contains_key(&peer.id) {
                    v.notify(format!("{} joined", display(&peer.name)));
                }
                upsert(&mut v, peer);
            }
            ServerMessage::Update { peer } => {
                if peer.id == my_id {
                    return;
                }
                let mut v = self.view.lock().unwrap();
                let raised = peer.hand && v.people.get(&peer.id).is_some_and(|p| !p.person.hand);
                if raised {
                    v.notify(format!("{} raised their hand", display(&peer.name)));
                }
                upsert(&mut v, peer);
            }
            ServerMessage::Leave { id, away, grace_ms } => {
                let mut v = self.view.lock().unwrap();
                if away {
                    if let Some(p) = v.people.get_mut(&id) {
                        p.person.away = true;
                        p.person.grace_ms = grace_ms;
                        p.away_since = Some(Instant::now());
                    }
                } else if let Some(p) = v.people.remove(&id) {
                    v.order.retain(|x| x != &id);
                    v.notify(format!("{} left", display(&p.person.name)));
                }
            }
            ServerMessage::Chat { message } => {
                let mut v = self.view.lock().unwrap();
                let entry = chat_entry(&message, &my_id);
                if entry.kind == "text" && !entry.mine {
                    v.unread += 1;
                }
                v.chat.push(entry);
                if v.chat.len() > 500 {
                    v.chat.remove(0);
                }
            }
            ServerMessage::Error { code, message } => {
                self.view
                    .lock()
                    .unwrap()
                    .notify(if message.is_empty() { code } else { message });
            }
            _ => {}
        }
        self.sync_subscriptions();
    }

    /// Subscribes to every run that people publish, and lets go of runs
    /// that ended, as room.js does.
    fn sync_subscriptions(&mut self) {
        let Some(w) = &self.welcome else { return };
        let Some(moq) = &self.moq else { return };
        let want: BTreeSet<SubKey> = {
            let v = self.view.lock().unwrap();
            v.people
                .values()
                .filter(|p| p.person.media_ok())
                .flat_map(|p| {
                    p.person.media.iter().filter_map(|(track, run)| {
                        Kind::from_track(track).map(|kind| SubKey {
                            peer: p.person.id.clone(),
                            kind,
                            run: *run,
                        })
                    })
                })
                .collect()
        };
        for key in self.subs.difference(&want).cloned().collect::<Vec<_>>() {
            let _ = moq.try_send(MoqCommand::Unsubscribe { key: key.clone() });
            self.decoders.remove(&key);
            if key.kind == Kind::Audio && !want.iter().any(|k| k.peer == key.peer && k.kind == Kind::Audio) {
                self.local.lock().unwrap().mixer.remove(&key.peer);
            }
            if key.kind == Kind::Video && !want.iter().any(|k| k.peer == key.peer && k.kind == Kind::Video) {
                if let Some(p) = self.view.lock().unwrap().people.get_mut(&key.peer) {
                    p.video = None;
                    p.video_at = None;
                }
            }
        }
        for key in want.difference(&self.subs).cloned().collect::<Vec<_>>() {
            let namespace = format!("{}/{}", w.namespace, key.peer);
            let _ = moq.try_send(MoqCommand::Subscribe {
                key: key.clone(),
                namespace,
            });
            // A new run starts its numbers afresh.
            if let Some(p) = self.view.lock().unwrap().people.get_mut(&key.peer) {
                match key.kind {
                    Kind::Video => p.video_stats.reset(),
                    Kind::Audio => p.audio_stats.reset(),
                }
            }
            let queued = Arc::new(AtomicUsize::new(0));
            let tx = match key.kind {
                Kind::Video => spawn_video_decoder(key.peer.clone(), self.view.clone(), queued.clone()),
                Kind::Audio => spawn_audio_decoder(
                    key.peer.clone(),
                    self.local.lock().unwrap().mixer.clone(),
                    self.view.clone(),
                    queued.clone(),
                ),
            };
            self.decoders.insert(key, Decoder { tx, queued });
        }
        self.subs = want;
    }

    fn new_run(&mut self) -> u64 {
        self.last_run = (now_micros() / 1000).max(self.last_run + 1);
        self.last_run
    }

    async fn on_moq(&mut self, e: MoqEvent) {
        match e {
            MoqEvent::State(state, error) => {
                self.me.lock().unwrap().media_state = state.into();
                {
                    let mut v = self.view.lock().unwrap();
                    if state == "connected" {
                        v.media_error = None;
                    } else if let Some(e) = error {
                        v.media_error = Some(e);
                    }
                }
                if state != "connected" {
                    self.view.lock().unwrap().net.connected_at = None;
                    // What was published on the lost session is gone.
                    self.runs.clear();
                    self.me.lock().unwrap().media.clear();
                }
                self.send_update();
            }
            MoqEvent::Connected(info) => {
                self.on_connected(info);
                self.start_runs().await;
            }
            MoqEvent::Stats(sample) => {
                let queued_frames = self.moq.as_ref().map_or(0, |m| m.max_capacity() - m.capacity());
                let mut v = self.view.lock().unwrap();
                v.net.update(&sample);
                v.net.queued_frames = queued_frames;
            }
            MoqEvent::Subscribed(Kind::Video) => self.force_key.store(true, Ordering::Relaxed),
            MoqEvent::Subscribed(Kind::Audio) => self.new_audio_group.store(true, Ordering::Relaxed),
            MoqEvent::Object { key, group, payload } => {
                let fresh = {
                    let mut v = self.view.lock().unwrap();
                    match v.people.get_mut(&key.peer) {
                        Some(p) => match key.kind {
                            Kind::Video => p.video_stats.object(group, payload.len()),
                            Kind::Audio => p.audio_stats.object(group, payload.len()),
                        },
                        None => true,
                    }
                };
                if let (true, Some(d)) = (fresh, self.decoders.get(&key)) {
                    if d.tx.try_send((group, payload)).is_ok() {
                        d.queued.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
        }
    }

    /// A media session opened: what the relay said about itself, and where
    /// it is. The cf-ray of the call's own connection names the data center
    /// when the relay is behind Cloudflare; otherwise the relay's host is
    /// asked for /cdn-cgi/trace, once per relay.
    fn on_connected(&mut self, info: moq::ConnectInfo) {
        let ask = {
            let mut v = self.view.lock().unwrap();
            v.net.connected(Instant::now());
            v.net.transport = Some(if info.webtransport { "WebTransport" } else { "QUIC" });
            v.net.software = info.software;
            match info.ray_colo {
                Some(colo) => {
                    v.net.location = Some(stats::Location {
                        colo,
                        source: stats::Source::Connection,
                    });
                    false
                }
                None => v.net.location.is_none(),
            }
        };
        if let (true, Some(relay)) = (ask, self.relay_url.clone()) {
            let view = self.view.clone();
            tokio::spawn(async move {
                let Some(colo) = stats::trace(&relay).await else { return };
                let mut v = view.lock().unwrap();
                if v.net.location.is_none() {
                    v.net.location = Some(stats::Location {
                        colo,
                        source: stats::Source::Trace,
                    });
                }
            });
        }
    }

    /// Publishes a run of every track that is on: audio whenever there is a
    /// microphone (silence while muted), video while the camera is on.
    async fn start_runs(&mut self) {
        let (has_mic, cam_on) = {
            let l = self.local.lock().unwrap();
            (l.has_microphone(), l.camera_on())
        };
        if has_mic {
            self.start_run(Kind::Audio).await;
        }
        if cam_on {
            self.start_run(Kind::Video).await;
        }
        self.send_update();
    }

    async fn start_run(&mut self, kind: Kind) {
        let Some(moq) = self.moq.clone() else { return };
        let run = self.new_run();
        match kind {
            Kind::Video => self.force_key.store(true, Ordering::Relaxed),
            Kind::Audio => self.new_audio_group.store(true, Ordering::Relaxed),
        }
        let _ = moq.send(MoqCommand::StartRun { kind, run }).await;
        self.runs.insert(kind, run);
        self.me.lock().unwrap().media.insert(kind.track().into(), run);
    }

    async fn end_run(&mut self, kind: Kind) {
        if self.runs.remove(&kind).is_some() {
            if let Some(moq) = &self.moq {
                let _ = moq.send(MoqCommand::EndRun { kind }).await;
            }
        }
        self.me.lock().unwrap().media.remove(kind.track());
    }

    async fn on_action(&mut self, a: Action) {
        match a {
            Action::ToggleMic => {
                let (has_mic, muted) = {
                    let l = self.local.lock().unwrap();
                    (l.has_microphone(), l.muted.load(Ordering::Relaxed))
                };
                if !has_mic {
                    self.view
                        .lock()
                        .unwrap()
                        .notify("There is no microphone. Pick one in the lobby, or start with --mic.");
                    return;
                }
                self.local.lock().unwrap().muted.store(!muted, Ordering::Relaxed);
                self.me.lock().unwrap().mic = muted;
                self.send_update();
            }
            Action::ToggleCamera => {
                let on = self.local.lock().unwrap().camera_on();
                if on {
                    self.end_run(Kind::Video).await;
                    let local = self.local.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        let mut l = local.lock().unwrap();
                        let id = l.choice.camera.clone();
                        let _ = l.set_camera(None);
                        l.choice.camera = id;
                    })
                    .await;
                    self.me.lock().unwrap().cam = false;
                } else {
                    let local = self.local.clone();
                    let opened = tokio::task::spawn_blocking(move || {
                        let mut l = local.lock().unwrap();
                        let id = l.choice.camera.clone().unwrap_or_else(|| {
                            moqqy_meet_media::camera::cameras()
                                .first()
                                .map(|c| c.id.clone())
                                .unwrap_or_default()
                        });
                        l.set_camera(Some(id))
                    })
                    .await
                    .unwrap_or_else(|e| Err(e.to_string()));
                    match opened {
                        Ok(()) => {
                            if self.me.lock().unwrap().media_state == "connected" {
                                self.start_run(Kind::Video).await;
                            }
                            self.me.lock().unwrap().cam = true;
                        }
                        Err(e) => {
                            self.view
                                .lock()
                                .unwrap()
                                .notify(format!("The camera did not start: {e}"));
                            return;
                        }
                    }
                }
                self.send_update();
            }
            Action::ToggleHand => {
                let mut me = self.me.lock().unwrap();
                me.hand = !me.hand;
                drop(me);
                self.send_update();
            }
            Action::Chat(text) => {
                let text = text.trim();
                if !text.is_empty() {
                    self.send(protocol::chat(text));
                }
            }
            Action::ChatSeen => self.view.lock().unwrap().unread = 0,
            Action::Leave => {}
        }
    }

    fn on_tick(&mut self) {
        let mixer = self.local.lock().unwrap().mixer.clone();
        let mut v = self.view.lock().unwrap();
        // Drop people still away well after their grace time, in case the
        // server's leave never arrives.
        let gone: Vec<String> = v
            .people
            .values()
            .filter(|p| {
                p.away_since
                    .is_some_and(|t| t.elapsed() > Duration::from_millis(p.person.grace_ms.unwrap_or(15_000) + 5_000))
            })
            .map(|p| p.person.id.clone())
            .collect();
        for id in gone {
            v.people.remove(&id);
            v.order.retain(|x| x != &id);
        }
        for p in v.people.values_mut() {
            p.level = mixer.take_level(&p.person.id).max(p.level * 0.5);
        }
        let now = Instant::now();
        for (key, d) in &self.decoders {
            if let Some(p) = v.people.get_mut(&key.peer) {
                let t = match key.kind {
                    Kind::Video => &mut p.video_stats,
                    Kind::Audio => &mut p.audio_stats,
                };
                t.buffered = d.queued.load(Ordering::Relaxed);
            }
        }
        for p in v.people.values_mut() {
            p.video_stats.tick(now);
            p.audio_stats.tick(now);
        }
        v.send_video.tick(now);
        v.send_audio.tick(now);
        if v.notice
            .as_ref()
            .is_some_and(|(_, at)| at.elapsed() > Duration::from_secs(4))
        {
            v.notice = None;
        }
    }

    /// Starts the threads that encode the camera and the microphone and
    /// hand frames to the media connection.
    fn start_encoders(&mut self, moq: mpsc::Sender<MoqCommand>) {
        let (vtx, vrx) = std::sync::mpsc::sync_channel::<(Arc<I420>, u64)>(2);
        let (atx, arx) = std::sync::mpsc::sync_channel::<(Vec<f32>, u64)>(64);
        let resolution = {
            let l = self.local.lock().unwrap();
            l.route(Some(vtx), Some(atx));
            l.choice.resolution
        };
        let (send_width, send_height) = resolution.size();
        let force_key = self.force_key.clone();
        let view = self.view.clone();
        let vmoq = moq.clone();
        self.video_tx = Some(std::thread::spawn(move || {
            let mut encoder: Option<VideoEncoder> = None;
            let mut pacer = Pacer::new(SEND_FPS);
            while let Ok((picture, at)) = vrx.recv() {
                let key = force_key.load(Ordering::Relaxed);
                if !pacer.take(at, key) {
                    continue;
                }
                let (w, h) = fit_size(picture.width, picture.height, send_width, send_height);
                if encoder.as_ref().is_none_or(|e| e.size() != (w, h)) {
                    match VideoEncoder::new(w, h, SEND_FPS, resolution.bitrate(), KEYFRAME_MS) {
                        Ok(e) => encoder = Some(e),
                        Err(e) => {
                            view.lock()
                                .unwrap()
                                .notify(format!("The video encoder did not start: {e}"));
                            return;
                        }
                    }
                }
                let Some(enc) = encoder.as_mut() else { continue };
                force_key.store(false, Ordering::Relaxed);
                let Ok(frames) = enc.encode(&picture, at, key) else {
                    continue;
                };
                for f in frames {
                    let new_group = f.keyframe;
                    let codec = f.config.as_ref().map(|c| c.codec.clone());
                    let payload = f.pack();
                    let size = payload.len() as u64;
                    if vmoq
                        .try_send(MoqCommand::Frame {
                            kind: Kind::Video,
                            new_group,
                            payload,
                        })
                        .is_ok()
                    {
                        let mut v = view.lock().unwrap();
                        v.sent_frames += 1;
                        v.send_video.frames += 1;
                        v.send_video.bytes += size;
                        v.send_video.width = w;
                        v.send_video.height = h;
                        if codec.is_some() {
                            v.send_video.codec = codec;
                        }
                    } else {
                        view.lock().unwrap().send_video.dropped += 1;
                        if new_group {
                            // A lost keyframe would leave viewers stuck: ask again.
                            force_key.store(true, Ordering::Relaxed);
                        }
                    }
                }
            }
        }));
        let new_group = self.new_audio_group.clone();
        let view = self.view.clone();
        self.audio_tx = Some(std::thread::spawn(move || {
            let Ok(mut framer) = AudioFramer::new(AUDIO_BITRATE) else {
                return;
            };
            while let Ok((samples, at)) = arx.recv() {
                if new_group.swap(false, Ordering::Relaxed) {
                    framer.start_group();
                }
                let Ok(out) = framer.push(&samples, at) else { continue };
                for o in out {
                    let payload = o.frame.pack();
                    let size = payload.len() as u64;
                    let cmd = MoqCommand::Frame {
                        kind: Kind::Audio,
                        new_group: o.new_group,
                        payload,
                    };
                    if moq.blocking_send(cmd).is_err() {
                        return;
                    }
                    let mut v = view.lock().unwrap();
                    v.send_audio.frames += 1;
                    v.send_audio.bytes += size;
                    v.send_audio.codec.get_or_insert_with(|| "opus".into());
                }
            }
        }));
    }

    async fn stop_media(&mut self) {
        self.local.lock().unwrap().route(None, None);
        if let Some(moq) = self.moq.take() {
            let _ = moq.send(MoqCommand::Close).await;
            // Let the close reach the relay.
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        self.decoders.clear();
    }
}

fn display(name: &str) -> String {
    if name.is_empty() {
        "Someone".into()
    } else {
        name.to_string()
    }
}

fn chat_entry(c: &ChatLine, my_id: &str) -> ChatEntry {
    ChatEntry {
        kind: c.kind.clone(),
        name: display(&c.name),
        text: c.text.clone(),
        mine: c.from.as_deref() == Some(my_id),
    }
}

fn upsert(v: &mut View, peer: Person) {
    let id = peer.id.clone();
    if !v.order.contains(&id) {
        v.order.push(id.clone());
    }
    let entry = v.people.entry(id).or_default();
    entry.away_since = if peer.away {
        entry.away_since.or(Some(Instant::now()))
    } else {
        None
    };
    entry.person = peer;
}

/// A person's track decoder, and how many objects wait for it.
struct Decoder {
    tx: std::sync::mpsc::SyncSender<(u64, bytes::Bytes)>,
    queued: Arc<AtomicUsize>,
}

/// Capture to now, in ms, by the sender's clock and this one.
fn delay_ms(timestamp: u64) -> i64 {
    (now_micros() as i64 - timestamp as i64) / 1000
}

/// Decodes one person's video run, keeping their latest picture.
fn spawn_video_decoder(
    peer: String,
    view: Arc<Mutex<View>>,
    queued: Arc<AtomicUsize>,
) -> std::sync::mpsc::SyncSender<(u64, bytes::Bytes)> {
    let (tx, rx) = std::sync::mpsc::sync_channel::<(u64, bytes::Bytes)>(120);
    std::thread::spawn(move || {
        let mut decoder: Option<VideoDecoder> = None;
        let mut codec = String::new();
        let mut group = None;
        let mut waiting_for_key = true;
        let dropped = |view: &Arc<Mutex<View>>| {
            if let Some(p) = view.lock().unwrap().people.get_mut(&peer) {
                p.video_stats.dropped += 1;
            }
        };
        while let Ok((g, payload)) = rx.recv() {
            queued.fetch_sub(1, Ordering::Relaxed);
            let Ok(frame) = Frame::unpack(&payload) else {
                dropped(&view);
                continue;
            };
            if group.is_some_and(|old| g < old) {
                continue;
            }
            if group != Some(g) {
                group = Some(g);
                waiting_for_key = true;
            }
            if waiting_for_key && !frame.keyframe {
                dropped(&view);
                continue;
            }
            if let (true, Some(config)) = (frame.keyframe, &frame.config) {
                if decoder.is_none() || codec != config.codec {
                    match VideoDecoder::new(config) {
                        Ok(d) => {
                            decoder = Some(d);
                            codec = config.codec.clone();
                            set_video_error(&view, &peer, None, Some(codec.clone()));
                        }
                        Err(e) => {
                            decoder = None;
                            set_video_error(&view, &peer, Some(e.to_string()), Some(config.codec.clone()));
                            continue;
                        }
                    }
                }
            }
            let Some(d) = decoder.as_mut() else { continue };
            waiting_for_key = false;
            match d.decode(&frame.data) {
                Ok(Some(picture)) => {
                    let mut v = view.lock().unwrap();
                    v.received_frames += 1;
                    if let Some(p) = v.people.get_mut(&peer) {
                        let now = Instant::now();
                        p.video_stats.picture(now, picture.width, picture.height);
                        p.video_stats.delay_ms = Some(delay_ms(frame.timestamp));
                        p.video_stats.codec = Some(codec.clone());
                        p.video = Some(Arc::new(picture));
                        p.video_at = Some(now);
                    }
                }
                Ok(None) => {}
                Err(_) => {
                    waiting_for_key = true;
                    dropped(&view);
                }
            }
        }
    });
    tx
}

fn set_video_error(view: &Arc<Mutex<View>>, peer: &str, error: Option<String>, codec: Option<String>) {
    if let Some(p) = view.lock().unwrap().people.get_mut(peer) {
        p.video_error = error;
        p.codec = codec;
    }
}

/// Decodes one person's audio run into the mixer.
fn spawn_audio_decoder(
    peer: String,
    mixer: Arc<moqqy_meet_media::audio::Mixer>,
    view: Arc<Mutex<View>>,
    queued: Arc<AtomicUsize>,
) -> std::sync::mpsc::SyncSender<(u64, bytes::Bytes)> {
    let (tx, rx) = std::sync::mpsc::sync_channel::<(u64, bytes::Bytes)>(200);
    std::thread::spawn(move || {
        let Ok(mut decoder) = OpusDecoder::new() else { return };
        let mut group = None;
        while let Ok((g, payload)) = rx.recv() {
            queued.fetch_sub(1, Ordering::Relaxed);
            if group.is_some_and(|old| g < old) {
                continue;
            }
            group = Some(g);
            let Ok(frame) = Frame::unpack(&payload) else { continue };
            if let Some(c) = &frame.config {
                if c.codec != "opus" {
                    continue;
                }
            }
            if let Ok(samples) = decoder.decode(&frame.data) {
                mixer.push(&peer, &samples);
                if let Some(p) = view.lock().unwrap().people.get_mut(&peer) {
                    p.audio_stats.frames += 1;
                    p.audio_stats.delay_ms = Some(delay_ms(frame.timestamp));
                    p.audio_stats.codec.get_or_insert_with(|| "opus".into());
                }
            } else if let Some(p) = view.lock().unwrap().people.get_mut(&peer) {
                p.audio_stats.dropped += 1;
            }
        }
    });
    tx
}

/// Picks which camera pictures to send, going by when each was captured,
/// so a camera at 30 a second sends all of them and a faster one is
/// thinned to 30. Cameras deliver a little early or late each time, so a
/// picture up to a quarter of a frame early still counts as on time;
/// a fixed gap from the last send dropped every other early one, which
/// sent about 20 a second from a 30 a second camera.
pub struct Pacer {
    period: u64,
    /// When the next picture is due, in capture time (microseconds).
    next: Option<u64>,
}

impl Pacer {
    pub fn new(fps: u32) -> Pacer {
        Pacer {
            period: 1_000_000 / u64::from(fps.max(1)),
            next: None,
        }
    }

    /// Whether to send the picture captured at `at`. `force` sends it
    /// whatever the time, for a keyframe someone is waiting on.
    pub fn take(&mut self, at: u64, force: bool) -> bool {
        let p = self.period;
        let base = match self.next {
            Some(next) => {
                let on_time = at + p / 4 >= next;
                // A clock that jumped back by more than a second starts afresh
                // rather than holding pictures back until it catches up.
                let jumped = at + 1_000_000 < next;
                if !on_time && !force && !jumped {
                    return false;
                }
                // Keep to the beat while pictures come on time; after a gap
                // (or a forced or jumped one) start the beat again from here.
                if on_time && at < next + p {
                    next
                } else {
                    at
                }
            }
            None => at,
        };
        self.next = Some(base + p);
        true
    }
}

#[cfg(test)]
mod pacer_tests {
    use super::Pacer;

    /// Sends from `times` (capture times in microseconds), as a count.
    fn sent(pacer: &mut Pacer, times: impl IntoIterator<Item = u64>) -> usize {
        times.into_iter().filter(|&t| pacer.take(t, false)).count()
    }

    /// A camera at 30 a second whose frames come up to 3 ms early or late.
    fn jittery_30(seconds: u64) -> Vec<u64> {
        let jitter = [0i64, 2_900, -2_800, 1_500, -3_000, 2_000, -1_200, 3_000, -2_500, 400];
        (0..seconds * 30)
            .map(|i| (1_000_000 + i * 1_000_000 / 30) as i64 + jitter[i as usize % jitter.len()])
            .map(|t| t as u64)
            .collect()
    }

    #[test]
    fn a_30_fps_camera_sends_every_frame_even_when_its_timing_wobbles() {
        assert_eq!(sent(&mut Pacer::new(30), jittery_30(10)), 300);
    }

    #[test]
    fn a_faster_camera_is_thinned_to_30() {
        let times = (0..600u64).map(|i| 1_000_000 + i * 1_000_000 / 60);
        let n = sent(&mut Pacer::new(30), times);
        assert!((299..=301).contains(&n), "{n}");
    }

    #[test]
    fn a_slower_camera_sends_every_frame() {
        let times = (0..150u64).map(|i| 1_000_000 + i * 1_000_000 / 15);
        assert_eq!(sent(&mut Pacer::new(30), times), 150);
    }

    #[test]
    fn a_forced_keyframe_goes_out_early_and_a_jumped_clock_does_not_stall() {
        let mut p = Pacer::new(30);
        assert!(p.take(100_000_000, false));
        assert!(!p.take(100_001_000, false));
        assert!(p.take(100_001_000, true));
        // The clock went back a minute: sending carries on.
        assert!(p.take(40_000_000, false));
        assert!(!p.take(40_001_000, false));
        assert!(p.take(40_033_000, false));
    }
}
