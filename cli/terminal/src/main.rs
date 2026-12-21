//! moqqy-meet in the terminal: start and join calls with your camera and
//! microphone, in the same calls as meet.moqqy.com in a browser.
#![forbid(unsafe_code)]

mod call;
mod local;
mod moq;
mod protocol;
mod server;
mod settings;
mod signaling;
mod stats;
mod tui;
mod video;

use clap::{Args, Parser, Subcommand};
use local::Local;
use moqqy_meet_media::{audio, camera};
use rustls_pki_types::{pem::PemObject, CertificateDer};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Parser)]
#[command(
    name = "moqqy-meet",
    version,
    about = "Start and join moqqy-meet video calls in the terminal",
    long_about = "Start and join moqqy-meet video calls in the terminal, with your camera and microphone. \
                  Calls are the same as in the browser app, so people in a browser and in a terminal see and hear each other."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Start a new call and join it.
    New(CallArgs),
    /// Join a call by its code (kfr-tmb-wad) or link.
    Join {
        /// The call's code, or its link (which also names the server).
        code: String,
        #[command(flatten)]
        args: CallArgs,
    },
    /// List cameras, microphones and speakers.
    Devices,
    /// Show the saved meet server, or save another (like meet.example.com).
    Server {
        /// The server to save. Without it, shows the saved one.
        address: Option<String>,
    },
}

#[derive(Args, Clone)]
struct CallArgs {
    /// Your name in the call.
    #[arg(long, env = "MOQQY_MEET_NAME")]
    name: Option<String>,
    /// The meet server for this run. Without it, the one saved in
    /// ~/.config/moqqy/moqqy.conf, which the first call asks for.
    #[arg(long, env = "MOQQY_MEET_SERVER")]
    server: Option<String>,
    /// Camera to use (an id from `moqqy-meet devices`, "test" or "off").
    #[arg(long)]
    camera: Option<String>,
    /// Microphone to use (an id from `moqqy-meet devices`, "test" or "off").
    #[arg(long)]
    mic: Option<String>,
    /// Speaker to use (an id from `moqqy-meet devices`, "test" or "off").
    #[arg(long)]
    speaker: Option<String>,
    /// Use the test picture, test tone and a silent speaker instead of
    /// real devices.
    #[arg(long)]
    test_devices: bool,
    /// The camera picture to send: 360, 480, 720 or 1080 (lines), as the
    /// browser app offers. 1080 sends the most data.
    #[arg(long, value_enum, default_value = "480")]
    resolution: local::Resolution,
    /// Join with the camera off.
    #[arg(long)]
    camera_off: bool,
    /// Join muted.
    #[arg(long)]
    muted: bool,
    /// How to draw pictures: "pixels" (the terminal's image protocol, where
    /// it has one), "blocks" (coloured half-blocks, any terminal) or
    /// "auto". Press p in a call to switch.
    #[arg(long, default_value = "auto", value_parser = ["auto", "pixels", "blocks"])]
    video: String,
    /// Skip the lobby and join at once.
    #[arg(long, short = 'y')]
    yes: bool,
    /// No screen: print what happens as JSON lines (for scripts and tests).
    #[arg(long)]
    no_ui: bool,
    /// With --no-ui: leave after this many seconds.
    #[arg(long, requires = "no_ui")]
    seconds: Option<u64>,
    /// With --no-ui: send this chat line once joined.
    #[arg(long, requires = "no_ui", hide = true)]
    say: Option<String>,
    /// Trust this PEM certificate for the relay too (a local relay).
    #[arg(long, hide = true)]
    relay_ca: Option<PathBuf>,
    /// Use this relay instead of the one the server hands out.
    #[arg(long, hide = true)]
    relay: Option<String>,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    // rustls can't choose between the two providers in the build by itself,
    // and the secure WebSocket to the meet server needs one.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("a Tokio runtime");
    match cli.command {
        Command::Devices => {
            devices();
            ExitCode::SUCCESS
        }
        Command::Server { address } => server_command(address),
        Command::New(args) => runtime.block_on(new_call(args)),
        Command::Join { code, args } => runtime.block_on(join(code, args)),
    }
}

fn devices() {
    println!("Cameras:");
    for c in camera::cameras() {
        println!("  {:<24} {}", c.id, c.name);
    }
    println!("Microphones:");
    for d in audio::microphones() {
        println!("  {:<24} {}{}", d.id, d.name, if d.default { " (default)" } else { "" });
    }
    println!("Speakers:");
    for d in audio::speakers() {
        println!("  {:<24} {}{}", d.id, d.name, if d.default { " (default)" } else { "" });
    }
}

fn fail(message: impl std::fmt::Display) -> ExitCode {
    eprintln!("moqqy-meet: {message}");
    ExitCode::FAILURE
}

/// `moqqy-meet server [address]`.
fn server_command(address: Option<String>) -> ExitCode {
    let Some(path) = settings::file() else {
        return fail("there is no home folder to keep settings in");
    };
    match address {
        Some(a) => match settings::clean_server(&a).and_then(|s| settings::save_server(&path, &s).map(|()| s)) {
            Ok(s) => {
                println!("Calls now use {s} (saved in {}).", path.display());
                ExitCode::SUCCESS
            }
            Err(e) => fail(e),
        },
        None => {
            match settings::saved_server(&path) {
                Some(s) => println!("{s} (saved in {})", path.display()),
                None => println!(
                    "No server saved yet: the next call asks, and offers {}.",
                    server::DEFAULT_SERVER
                ),
            }
            ExitCode::SUCCESS
        }
    }
}

/// The server for this run, asking the first time (see settings.rs).
fn pick_server(args: &mut CallArgs) -> Result<String, String> {
    let s = settings::server(args.server.take(), !args.no_ui)?;
    args.server = Some(s.clone());
    Ok(s)
}

async fn new_call(mut args: CallArgs) -> ExitCode {
    let server = match pick_server(&mut args) {
        Ok(s) => s,
        Err(e) => return fail(e),
    };
    let room = match server::create(&server).await {
        Ok(room) => room,
        Err(e) => return fail(e),
    };
    if args.no_ui {
        println!(
            "{}",
            serde_json::json!({ "event": "created", "room": room, "link": server::link(&server, &room) })
        );
    } else {
        eprintln!("Started a call: {}", server::link(&server, &room));
    }
    run(room, args).await
}

async fn join(code: String, mut args: CallArgs) -> ExitCode {
    let Some(room) = protocol::parse_code(&code) else {
        return fail(format!("{code} is not a call code (like kfr-tmb-wad) or a call link"));
    };
    // A link names its server; a bare code needs the saved one.
    if let Some(server) = protocol::server_of_link(&code) {
        args.server = Some(server);
    } else if let Err(e) = pick_server(&mut args) {
        return fail(e);
    }
    run(room, args).await
}

/// "off" for none, else the id given, else the first device.
fn pick(given: Option<&str>, test: bool, first: impl FnOnce() -> Option<String>) -> Option<String> {
    match given {
        Some("off" | "none") => None,
        Some(id) => Some(id.to_string()),
        None if test => Some("test".into()),
        None => first(),
    }
}

fn default_name() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .map(|n| {
            let mut c = n.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect())
                .unwrap_or_default()
        })
        .unwrap_or_else(|_| "Terminal".into())
}

async fn run(room: String, args: CallArgs) -> ExitCode {
    let mut relay_roots: Vec<CertificateDer<'static>> = Vec::new();
    if let Some(path) = &args.relay_ca {
        match CertificateDer::pem_file_iter(path).and_then(|i| i.collect::<Result<Vec<_>, _>>()) {
            Ok(roots) => relay_roots = roots,
            Err(e) => return fail(format!("cannot read {}: {e}", path.display())),
        }
    }
    let real_camera = || {
        camera::cameras()
            .into_iter()
            .find(|c| c.id != camera::TEST_CAMERA)
            .map(|c| c.id)
    };
    let real_mic = || {
        audio::microphones()
            .into_iter()
            .find(|d| d.id != audio::TEST_MICROPHONE)
            .map(|d| d.id)
    };
    let real_speaker = || {
        audio::speakers()
            .into_iter()
            .find(|d| d.id != audio::TEST_SPEAKER)
            .map(|d| d.id)
    };
    let choice = local::Choice {
        camera: pick(args.camera.as_deref(), args.test_devices, real_camera),
        microphone: pick(args.mic.as_deref(), args.test_devices, real_mic),
        speaker: pick(args.speaker.as_deref(), args.test_devices, real_speaker),
        resolution: args.resolution,
    };
    let name = args.name.clone().unwrap_or_else(default_name);
    let options = call::CallOptions {
        server: args.server.clone().unwrap_or_else(|| server::DEFAULT_SERVER.into()),
        room,
        name,
        relay_roots,
        relay_override: args.relay.clone(),
    };
    if args.no_ui {
        headless(options, choice, &args).await
    } else {
        tui::run(
            options,
            choice,
            tui::Start {
                skip_lobby: args.yes,
                camera_off: args.camera_off,
                muted: args.muted,
                video: match args.video.as_str() {
                    "blocks" => Some(video::Mode::Blocks),
                    "pixels" => Some(video::Mode::Pixels),
                    _ => None,
                },
            },
        )
        .await
    }
}

/// Joins with no screen, printing events as JSON lines.
async fn headless(options: call::CallOptions, choice: local::Choice, args: &CallArgs) -> ExitCode {
    let local = Arc::new(Mutex::new(Local::new()));
    {
        let mut l = local.lock().unwrap();
        l.muted.store(args.muted, std::sync::atomic::Ordering::Relaxed);
        l.choice.resolution = choice.resolution;
        let camera = if args.camera_off { None } else { choice.camera.clone() };
        for (what, result) in [
            ("camera", l.set_camera(camera)),
            ("microphone", l.set_microphone(choice.microphone.clone())),
            ("speaker", l.set_speaker(choice.speaker.clone())),
        ] {
            if let Err(e) = result {
                println!(
                    "{}",
                    serde_json::json!({ "event": "device-error", "device": what, "error": e })
                );
            }
        }
    }
    let call = match call::start(options, local.clone()) {
        Ok(c) => c,
        Err(e) => return fail(e),
    };
    let end = args
        .seconds
        .map(|s| tokio::time::Instant::now() + Duration::from_secs(s));
    let mut known = std::collections::BTreeMap::<String, (bool, bool)>::new();
    let mut connection = String::new();
    let mut media = String::new();
    let mut said = args.say.is_none();
    loop {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let v = call.view.lock().unwrap().clone();
        if v.connection != connection {
            connection = v.connection.clone();
            println!(
                "{}",
                serde_json::json!({ "event": "connection", "state": connection, "id": v.my_id, "room": v.room })
            );
            if connection == "connected" && !said {
                said = true;
                let _ = call
                    .actions
                    .send(call::Action::Chat(args.say.clone().unwrap_or_default()));
            }
        }
        if v.me.media_state != media {
            media = v.me.media_state.clone();
            println!(
                "{}",
                serde_json::json!({ "event": "media", "state": media, "error": v.media_error })
            );
        }
        for (id, p) in &v.people {
            let now = (p.video.is_some(), p.level > 0.01);
            if known.get(id) != Some(&now) {
                known.insert(id.clone(), now);
                println!(
                    "{}",
                    serde_json::json!({
                        "event": "person", "id": id, "name": p.person.name, "video": now.0, "sound": now.1,
                        "codec": p.codec, "size": p.video.as_ref().map(|v| [v.width, v.height]),
                    })
                );
            }
        }
        if let Some(reason) = &v.ended {
            println!("{}", serde_json::json!({ "event": "ended", "reason": reason }));
            return if reason == "left" {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            };
        }
        if end.is_some_and(|e| tokio::time::Instant::now() >= e) {
            let summary = serde_json::json!({
                "event": "summary",
                "sent": v.sent_frames,
                "received": v.received_frames,
                "played": local.lock().unwrap().mixer.played.load(std::sync::atomic::Ordering::Relaxed),
                "people": v.people.values().map(|p| serde_json::json!({
                    "id": p.person.id, "name": p.person.name, "video": p.video.is_some(), "codec": p.codec,
                    "heard": local.lock().unwrap().mixer.received(&p.person.id) > 0,
                })).collect::<Vec<_>>(),
                "chat": v.chat.iter().filter(|c| c.kind == "text").map(|c| format!("{}: {}", c.name, c.text)).collect::<Vec<_>>(),
                "stats": stats_json(&v),
            });
            println!("{summary}");
            let _ = call.actions.send(call::Action::Leave);
            let _ = tokio::time::timeout(Duration::from_secs(3), call.done).await;
            return ExitCode::SUCCESS;
        }
    }
}

/// What the stats view would show, for --no-ui runs and tests.
fn stats_json(v: &call::View) -> serde_json::Value {
    let track = |t: &stats::Track| {
        serde_json::json!({
            "codec": t.codec, "width": t.width, "height": t.height, "fps": t.fps, "bitrate": t.bitrate,
            "frames": t.frames, "bytes": t.bytes, "dropped": t.dropped, "delay_ms": t.delay_ms,
            "late_groups": t.late_groups, "skipped_groups": t.skipped_groups, "freezes": t.freezes,
            "buffered": t.buffered,
        })
    };
    let n = &v.net;
    serde_json::json!({
        "relay": {
            "host": n.relay_host, "transport": n.transport, "software": n.software,
            "location": n.location.as_ref().map(|l| serde_json::json!({
                "colo": l.colo, "name": l.name(),
                "source": match l.source { stats::Source::Connection => "connection", stats::Source::Trace => "trace" },
            })),
            "rtt_ms": n.rtt.map(|d| d.as_millis() as u64), "min_rtt_ms": n.min_rtt.map(|d| d.as_millis() as u64),
            "sent_packets": n.sent_packets, "lost_packets": n.lost_packets, "retransmitted_bytes": n.retransmitted_bytes,
            "send_rate": n.send_rate, "reconnects": n.reconnects,
            "connected_ms": n.connected_at.map(|t| t.elapsed().as_millis() as u64),
            "queued_bytes": n.queued_bytes, "queued_frames": n.queued_frames,
        },
        "send": { "video": track(&v.send_video), "audio": track(&v.send_audio) },
        "receive": v.people.values().map(|p| serde_json::json!({
            "name": p.person.name, "video": track(&p.video_stats), "audio": track(&p.audio_stats),
        })).collect::<Vec<_>>(),
    })
}
