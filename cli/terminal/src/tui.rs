//! The terminal screens: asking for the camera and microphone, the lobby
//! (name, devices, preview, mic level), the call (a grid of people, chat)
//! and the end.

use crate::call::{self, Action, CallOptions, View};
use crate::local::{Choice, Local, Resolution};
use crate::protocol;
use crate::stats;
use crate::video::{Mode, Video};
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use moqqy_meet_media::audio::{self, AudioDeviceInfo};
use moqqy_meet_media::camera::{self, CameraInfo};
use moqqy_meet_media::permissions::{self, Access, Kind};
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Margin, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Gauge, List, ListItem, Paragraph, Wrap};
use ratatui::{DefaultTerminal, Frame};
use std::process::ExitCode;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

pub struct Start {
    pub skip_lobby: bool,
    pub camera_off: bool,
    pub muted: bool,
    pub video: Option<Mode>,
}

const ACCENT: Color = Color::Rgb(124, 92, 255);
const OK: Color = Color::Green;
const WARN: Color = Color::Yellow;
const BAD: Color = Color::Red;
const DIM: Color = Color::DarkGray;

/// How often the screen is redrawn: 30 a second, so pictures can move
/// as fast as a camera sends them.
const DRAW_EVERY: Duration = Duration::from_millis(33);

/// Keys from a thread of their own, so the screen can redraw while waiting.
fn input() -> mpsc::UnboundedReceiver<Event> {
    let (tx, rx) = mpsc::unbounded_channel();
    std::thread::spawn(move || loop {
        match crossterm::event::poll(Duration::from_millis(100)) {
            Ok(true) => match crossterm::event::read() {
                Ok(e) => {
                    if tx.send(e).is_err() {
                        return;
                    }
                }
                Err(_) => return,
            },
            Ok(false) => {
                if tx.is_closed() {
                    return;
                }
            }
            Err(_) => return,
        }
    });
    rx
}

fn key(e: &Event) -> Option<KeyEvent> {
    match e {
        Event::Key(k) if k.kind != KeyEventKind::Release => Some(*k),
        _ => None,
    }
}

fn is_quit(k: &KeyEvent) -> bool {
    k.modifiers.contains(KeyModifiers::CONTROL) && matches!(k.code, KeyCode::Char('c') | KeyCode::Char('d'))
}

pub async fn run(options: CallOptions, choice: Choice, start: Start) -> ExitCode {
    let mut terminal = ratatui::init();
    let video = Video::detect(start.video);
    let mut events = input();
    let result = screens(&mut terminal, &mut events, video, options, choice, start).await;
    ratatui::restore();
    match result {
        Ok(Some(reason)) => {
            println!("{}", protocol::end_text(&reason));
            if reason == "left" {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Ok(None) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("moqqy-meet: {e}");
            ExitCode::FAILURE
        }
    }
}

async fn screens(
    terminal: &mut DefaultTerminal,
    events: &mut mpsc::UnboundedReceiver<Event>,
    mut video: Video,
    options: CallOptions,
    mut choice: Choice,
    start: Start,
) -> Result<Option<String>, String> {
    // 1. The camera and microphone, asked for here, in the terminal.
    if start.camera_off {
        choice.camera = None;
    }
    let Some(choice) = ask_permissions(terminal, events, choice).await? else {
        return Ok(None);
    };
    // 2. The lobby.
    let local = Arc::new(Mutex::new(Local::new()));
    local.lock().unwrap().muted.store(start.muted, Ordering::Relaxed);
    let mut lobby = Lobby::new(options.name.clone(), choice, &options);
    lobby.open_all(&local);
    if start.skip_lobby {
        if let Some(h) = lobby.opening.take() {
            let _ = h.join();
        }
    } else if !run_lobby(terminal, events, &mut video, &mut lobby, &local).await? {
        return Ok(None);
    }
    // 3. The call.
    let options = CallOptions {
        name: lobby.name.clone(),
        ..options
    };
    let call = call::start(options, local.clone())?;
    let reason = run_call(terminal, events, &mut video, call, &local).await?;
    // 4. The end.
    end_screen(terminal, events, &reason).await;
    Ok(Some(reason))
}

// ---------------------------------------------------------------------
// Permissions
// ---------------------------------------------------------------------

fn real(id: &Option<String>, test: &str) -> bool {
    id.as_deref().is_some_and(|i| i != test)
}

async fn ask_permissions(
    terminal: &mut DefaultTerminal,
    events: &mut mpsc::UnboundedReceiver<Event>,
    mut choice: Choice,
) -> Result<Option<Choice>, String> {
    let mut kinds = Vec::new();
    if real(&choice.camera, camera::TEST_CAMERA) {
        kinds.push(Kind::Camera);
    }
    if real(&choice.microphone, audio::TEST_MICROPHONE) {
        kinds.push(Kind::Microphone);
    }
    let check = |kinds: &[Kind]| kinds.iter().map(|k| (*k, permissions::status(*k))).collect::<Vec<_>>();
    let mut statuses = check(&kinds);
    if statuses.iter().all(|(_, a)| a.is_granted()) {
        return Ok(Some(choice));
    }
    let mut asking: Option<tokio::task::JoinHandle<Vec<(Kind, Access)>>> = None;
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    loop {
        let waiting = asking.is_some();
        terminal
            .draw(|f| draw_permissions(f, &statuses, waiting))
            .map_err(|e| e.to_string())?;
        tokio::select! {
            e = events.recv() => {
                let Some(e) = e else { return Ok(None) };
                let Some(k) = key(&e) else { continue };
                if is_quit(&k) || k.code == KeyCode::Char('q') || k.code == KeyCode::Esc {
                    return Ok(None);
                }
                if waiting {
                    continue;
                }
                match k.code {
                    KeyCode::Enter => {
                        if !statuses.iter().any(|(_, a)| matches!(a, Access::NotAsked)) {
                            // Nothing left to ask: go on with what is allowed.
                            break;
                        }
                        let kinds = kinds.clone();
                        asking = Some(tokio::task::spawn_blocking(move || {
                            kinds
                                .iter()
                                .map(|k| (*k, permissions::request(*k, Duration::from_secs(120))))
                                .collect()
                        }));
                    }
                    KeyCode::Char('r') => statuses = check(&kinds),
                    KeyCode::Char('s') => break,
                    _ => {}
                }
            }
            _ = tick.tick() => {
                if asking.as_ref().is_some_and(|h| h.is_finished()) {
                    if let Some(h) = asking.take() {
                        statuses = h.await.unwrap_or_else(|_| check(&kinds));
                    }
                    if statuses.iter().all(|(_, a)| a.is_granted()) {
                        break;
                    }
                } else if asking.is_none() {
                    // It may have been changed in System Settings meanwhile.
                    statuses = check(&kinds);
                }
            }
        }
    }
    for (kind, access) in &statuses {
        if !access.is_granted() {
            match kind {
                Kind::Camera => choice.camera = None,
                Kind::Microphone => choice.microphone = None,
            }
        }
    }
    Ok(Some(choice))
}

fn access_lines(kind: Kind, access: &Access) -> Vec<Line<'static>> {
    let name = match kind {
        Kind::Camera => "Camera",
        Kind::Microphone => "Microphone",
    };
    let (mark, colour, text) = match access {
        Access::Granted => ("✓", OK, "allowed".to_string()),
        Access::NotAsked => ("?", WARN, "not asked yet".to_string()),
        Access::Denied => ("✗", BAD, "turned off".to_string()),
        Access::Restricted => ("✗", BAD, "blocked by this computer's settings".to_string()),
        Access::Unavailable(why) => ("–", DIM, why.clone()),
    };
    let mut lines = vec![Line::from(vec![
        Span::styled(format!(" {mark} "), Style::new().fg(colour).bold()),
        Span::styled(format!("{name:<12}"), Style::new().bold()),
        Span::styled(text, Style::new().fg(colour)),
    ])];
    if matches!(access, Access::Denied | Access::Restricted) {
        lines.push(Line::from(Span::styled(
            format!("     {}", permissions::settings_hint(kind)),
            Style::new().fg(DIM),
        )));
    }
    lines
}

fn draw_permissions(f: &mut Frame, statuses: &[(Kind, Access)], waiting: bool) {
    let area = card(f.area(), 78, 18);
    f.render_widget(Clear, area);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(ACCENT))
        .title(Line::from(" moqqy-meet ").bold());
    let inner = block.inner(area);
    f.render_widget(block, area);
    let mut text = vec![
        Line::from("Before you join, the call needs your camera and microphone.").bold(),
        Line::from(""),
    ];
    if cfg!(target_os = "macos") {
        text.push(
            Line::from("macOS asks once, for your terminal app. Press Enter, then answer the system prompt.").fg(DIM),
        );
    } else {
        text.push(Line::from("This checks that the devices are there and that you may open them.").fg(DIM));
    }
    text.push(Line::from(""));
    for (kind, access) in statuses {
        text.extend(access_lines(*kind, access));
    }
    text.push(Line::from(""));
    if waiting {
        text.push(Line::from("Waiting for your answer in the system prompt…").fg(WARN));
    } else if statuses.iter().any(|(_, a)| matches!(a, Access::NotAsked)) {
        text.push(Line::from(vec![
            key_hint("Enter"),
            " allow   ".into(),
            key_hint("s"),
            " skip   ".into(),
            key_hint("q"),
            " quit".into(),
        ]));
    } else {
        text.push(Line::from(vec![
            key_hint("Enter"),
            " go on with what is allowed   ".into(),
            key_hint("r"),
            " check again   ".into(),
            key_hint("q"),
            " quit".into(),
        ]));
    }
    f.render_widget(
        Paragraph::new(text).wrap(Wrap { trim: false }),
        inner.inner(Margin::new(2, 1)),
    );
}

// ---------------------------------------------------------------------
// Lobby
// ---------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Name,
    Camera,
    Resolution,
    Microphone,
    Speaker,
    Join,
}

const FIELDS: [Field; 6] = [
    Field::Name,
    Field::Camera,
    Field::Resolution,
    Field::Microphone,
    Field::Speaker,
    Field::Join,
];

struct Lobby {
    name: String,
    field: Field,
    cameras: Vec<CameraInfo>,
    microphones: Vec<AudioDeviceInfo>,
    speakers: Vec<AudioDeviceInfo>,
    choice: Choice,
    room: String,
    link: String,
    status: Option<(String, Color)>,
    opening: Option<std::thread::JoinHandle<Vec<String>>>,
}

impl Lobby {
    fn new(name: String, choice: Choice, options: &CallOptions) -> Lobby {
        Lobby {
            name,
            field: Field::Join,
            cameras: camera::cameras(),
            microphones: audio::microphones(),
            speakers: audio::speakers(),
            choice,
            room: options.room.clone(),
            link: crate::server::link(&options.server, &options.room),
            status: None,
            opening: None,
        }
    }

    /// Opens the chosen devices on a thread (a camera can take seconds).
    fn open_all(&mut self, local: &Arc<Mutex<Local>>) {
        let local = local.clone();
        let choice = self.choice.clone();
        self.opening = Some(std::thread::spawn(move || {
            let mut l = local.lock().unwrap();
            let mut errors = Vec::new();
            let resized = l.choice.resolution != choice.resolution;
            l.choice.resolution = choice.resolution;
            if l.choice.camera != choice.camera || resized || (choice.camera.is_some() && !l.camera_on()) {
                if let Err(e) = l.set_camera(choice.camera.clone()) {
                    errors.push(format!("Camera: {e}"));
                    l.choice.camera = None;
                }
            }
            if l.choice.microphone != choice.microphone || (choice.microphone.is_some() && !l.has_microphone()) {
                if let Err(e) = l.set_microphone(choice.microphone.clone()) {
                    errors.push(format!("Microphone: {e}"));
                    l.choice.microphone = None;
                }
            }
            if l.choice.speaker != choice.speaker || l.speaker_name().is_none() {
                if let Err(e) = l.set_speaker(choice.speaker.clone()) {
                    errors.push(format!("Speaker: {e}"));
                    l.choice.speaker = None;
                }
            }
            errors
        }));
    }

    fn cycle(&mut self, step: i32) {
        fn next(ids: &[Option<String>], current: &Option<String>, step: i32) -> Option<String> {
            let at = ids.iter().position(|i| i == current).unwrap_or(0) as i32;
            let n = ids.len() as i32;
            ids[((at + step).rem_euclid(n)) as usize].clone()
        }
        match self.field {
            Field::Camera => {
                let ids: Vec<Option<String>> = self.cameras.iter().map(|c| Some(c.id.clone())).chain([None]).collect();
                self.choice.camera = next(&ids, &self.choice.camera, step);
            }
            Field::Resolution => {
                let all = Resolution::ALL;
                let at = all.iter().position(|r| *r == self.choice.resolution).unwrap_or(1) as i32;
                self.choice.resolution = all[(at + step).rem_euclid(all.len() as i32) as usize];
            }
            Field::Microphone => {
                let ids: Vec<Option<String>> = self
                    .microphones
                    .iter()
                    .map(|c| Some(c.id.clone()))
                    .chain([None])
                    .collect();
                self.choice.microphone = next(&ids, &self.choice.microphone, step);
            }
            Field::Speaker => {
                let ids: Vec<Option<String>> = self.speakers.iter().map(|c| Some(c.id.clone())).chain([None]).collect();
                self.choice.speaker = next(&ids, &self.choice.speaker, step);
            }
            _ => {}
        }
    }

    fn device_name(&self, field: Field) -> String {
        let name = |id: &Option<String>, list: Vec<(String, String)>| match id {
            None => "Off".to_string(),
            Some(id) => list.into_iter().find(|(i, _)| i == id).map_or(id.clone(), |(_, n)| n),
        };
        match field {
            Field::Camera => name(
                &self.choice.camera,
                self.cameras.iter().map(|c| (c.id.clone(), c.name.clone())).collect(),
            ),
            Field::Microphone => name(
                &self.choice.microphone,
                self.microphones
                    .iter()
                    .map(|c| (c.id.clone(), c.name.clone()))
                    .collect(),
            ),
            Field::Speaker => name(
                &self.choice.speaker,
                self.speakers.iter().map(|c| (c.id.clone(), c.name.clone())).collect(),
            ),
            _ => String::new(),
        }
    }
}

async fn run_lobby(
    terminal: &mut DefaultTerminal,
    events: &mut mpsc::UnboundedReceiver<Event>,
    video: &mut Video,
    lobby: &mut Lobby,
    local: &Arc<Mutex<Local>>,
) -> Result<bool, String> {
    let mut tick = tokio::time::interval(DRAW_EVERY);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        if lobby.opening.as_ref().is_some_and(|h| h.is_finished()) {
            let errors = lobby.opening.take().unwrap().join().unwrap_or_default();
            lobby.status = (!errors.is_empty()).then(|| (errors.join("  "), BAD));
            lobby.choice = local.lock().unwrap().choice.clone();
        }
        terminal
            .draw(|f| draw_lobby(f, lobby, local, video))
            .map_err(|e| e.to_string())?;
        tokio::select! {
            e = events.recv() => {
                let Some(e) = e else { return Ok(false) };
                let Some(k) = key(&e) else { continue };
                if is_quit(&k) || k.code == KeyCode::Esc {
                    return Ok(false);
                }
                let at = FIELDS.iter().position(|f| *f == lobby.field).unwrap_or(0);
                match k.code {
                    KeyCode::Up | KeyCode::BackTab => lobby.field = FIELDS[(at + FIELDS.len() - 1) % FIELDS.len()],
                    KeyCode::Down | KeyCode::Tab => lobby.field = FIELDS[(at + 1) % FIELDS.len()],
                    KeyCode::Left | KeyCode::Right if matches!(lobby.field, Field::Camera | Field::Resolution | Field::Microphone | Field::Speaker) => {
                        if lobby.opening.is_none() {
                            lobby.cycle(if k.code == KeyCode::Left { -1 } else { 1 });
                            lobby.status = Some(("Starting…".into(), DIM));
                            lobby.open_all(local);
                        }
                    }
                    KeyCode::Enter => {
                        if lobby.name.trim().is_empty() {
                            lobby.field = Field::Name;
                            lobby.status = Some(("Type your name first.".into(), WARN));
                        } else if lobby.opening.is_none() {
                            return Ok(true);
                        }
                    }
                    KeyCode::Backspace if lobby.field == Field::Name => {
                        lobby.name.pop();
                    }
                    KeyCode::Char(c) if lobby.field == Field::Name => {
                        if lobby.name.chars().count() < protocol::MAX_NAME {
                            lobby.name.push(c);
                        }
                    }
                    KeyCode::Char('q') => return Ok(false),
                    KeyCode::Char('m') => {
                        let l = local.lock().unwrap();
                        let was = l.muted.load(Ordering::Relaxed);
                        l.muted.store(!was, Ordering::Relaxed);
                    }
                    KeyCode::Char('p') => {
                        video.toggle();
                        terminal.clear().ok();
                    }
                    _ => {}
                }
            }
            _ = tick.tick() => {}
        }
    }
}

fn draw_lobby(f: &mut Frame, lobby: &Lobby, local: &Arc<Mutex<Local>>, video: &mut Video) {
    let area = f.area();
    let outer = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(ACCENT))
        .title(Line::from(format!(" moqqy-meet · {} ", lobby.room)).bold())
        .title_bottom(Line::from(" ↑↓ move · ←→ change · m mute · p picture mode · Enter join · Esc quit ").fg(DIM));
    let inner = outer.inner(area);
    f.render_widget(outer, area);
    let cols = Layout::new(
        Direction::Horizontal,
        [Constraint::Percentage(58), Constraint::Percentage(42)],
    )
    .split(inner);

    // The preview.
    let preview_block = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(" Preview ")
        .border_style(Style::new().fg(DIM));
    let preview_area = preview_block.inner(cols[0]);
    f.render_widget(preview_block, cols[0]);
    let (picture, muted, level) = {
        let l = local.lock().unwrap();
        let p = l.preview.lock().unwrap().clone();
        (p, l.muted.load(Ordering::Relaxed), l.mic_level())
    };
    match picture {
        Some(p) if lobby.choice.camera.is_some() => video.draw(f, preview_area, "lobby", &p),
        _ => placeholder(
            f,
            preview_area,
            &lobby.name,
            if lobby.choice.camera.is_some() {
                "Starting the camera…"
            } else {
                "Camera off"
            },
        ),
    }

    // The form.
    let form = cols[1].inner(Margin::new(2, 1));
    let mut lines: Vec<Line> = vec![
        Line::from("Ready to join?").bold().fg(ACCENT),
        Line::from(lobby.link.clone()).fg(DIM),
        Line::from(""),
    ];
    let row = |field: Field, label: &str, value: String| {
        let on = lobby.field == field;
        let marker = if on { "›" } else { " " };
        let value_style = if on {
            Style::new().fg(Color::White).bg(ACCENT)
        } else {
            Style::new()
        };
        let value = match field {
            Field::Name if on => format!("{value}▏"),
            Field::Camera | Field::Resolution | Field::Microphone | Field::Speaker if on => format!("◀ {value} ▶"),
            _ => value,
        };
        Line::from(vec![
            Span::styled(format!("{marker} "), Style::new().fg(ACCENT).bold()),
            Span::styled(format!("{label:<11}"), Style::new().fg(DIM)),
            Span::styled(value, value_style),
        ])
    };
    lines.push(row(Field::Name, "Name", lobby.name.clone()));
    lines.push(Line::from(""));
    lines.push(row(Field::Camera, "Camera", lobby.device_name(Field::Camera)));
    let sending = match lobby.choice.resolution {
        Resolution::P1080 => "1080p, the most data".to_string(),
        r => r.label().to_string(),
    };
    lines.push(row(Field::Resolution, "Sending", sending));
    lines.push(row(
        Field::Microphone,
        "Microphone",
        lobby.device_name(Field::Microphone),
    ));
    lines.push(row(Field::Speaker, "Speaker", lobby.device_name(Field::Speaker)));
    let used = lines.len() as u16 + 1;
    f.render_widget(Paragraph::new(lines), form);

    // The microphone level, the button and any problem.
    if form.height > used + 5 {
        let meter = Rect::new(form.x, form.y + used, form.width, 1);
        let label = if lobby.choice.microphone.is_none() {
            "no microphone"
        } else if muted {
            "muted (m to unmute)"
        } else {
            "mic level"
        };
        f.render_widget(
            Gauge::default()
                .ratio(if muted { 0.0 } else { f64::from(level).clamp(0.0, 1.0) })
                .label(label)
                .gauge_style(Style::new().fg(if level > 0.05 && !muted { OK } else { DIM })),
            meter,
        );
        let join = Rect::new(form.x, form.y + used + 2, form.width.min(24), 3);
        let on = lobby.field == Field::Join;
        let button = Paragraph::new(if lobby.opening.is_some() {
            "Starting…"
        } else {
            "Join call"
        })
        .alignment(Alignment::Center)
        .style(if on {
            Style::new().fg(Color::White).bg(ACCENT).bold()
        } else {
            Style::new().fg(ACCENT)
        })
        .block(
            Block::bordered()
                .border_type(BorderType::Rounded)
                .border_style(Style::new().fg(ACCENT)),
        );
        f.render_widget(button, join);
        if let Some((text, colour)) = &lobby.status {
            let at = Rect::new(
                form.x,
                form.y + used + 6,
                form.width,
                form.height.saturating_sub(used + 6),
            );
            f.render_widget(Paragraph::new(text.as_str()).fg(*colour).wrap(Wrap { trim: true }), at);
        }
    }
}

// ---------------------------------------------------------------------
// The call
// ---------------------------------------------------------------------

struct CallUi {
    chat_open: bool,
    typing: bool,
    draft: String,
    help: bool,
    /// The stats view: a line under each tile and a panel beside them.
    stats: bool,
}

async fn run_call(
    terminal: &mut DefaultTerminal,
    events: &mut mpsc::UnboundedReceiver<Event>,
    video: &mut Video,
    call: call::Call,
    local: &Arc<Mutex<Local>>,
) -> Result<String, String> {
    let mut ui = CallUi {
        chat_open: false,
        typing: false,
        draft: String::new(),
        help: false,
        stats: false,
    };
    let mut tick = tokio::time::interval(DRAW_EVERY);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut leaving: Option<Instant> = None;
    loop {
        let view = call.view.lock().unwrap().clone();
        if let Some(reason) = &view.ended {
            return Ok(reason.clone());
        }
        if leaving.is_some_and(|t| t.elapsed() > Duration::from_secs(3)) {
            return Ok("left".into());
        }
        terminal
            .draw(|f| draw_call(f, &view, &ui, local, video))
            .map_err(|e| e.to_string())?;
        tokio::select! {
            e = events.recv() => {
                let Some(e) = e else { return Ok("left".into()) };
                let Some(k) = key(&e) else { continue };
                if is_quit(&k) {
                    let _ = call.actions.send(Action::Leave);
                    leaving.get_or_insert_with(Instant::now);
                    continue;
                }
                if ui.typing {
                    match k.code {
                        KeyCode::Esc => ui.typing = false,
                        KeyCode::Enter => {
                            let text = std::mem::take(&mut ui.draft);
                            if !text.trim().is_empty() {
                                let _ = call.actions.send(Action::Chat(text));
                            }
                        }
                        KeyCode::Backspace => {
                            ui.draft.pop();
                        }
                        KeyCode::Char(c) if ui.draft.chars().count() < protocol::MAX_TEXT => ui.draft.push(c),
                        _ => {}
                    }
                    continue;
                }
                match k.code {
                    KeyCode::Char('m') => {
                        let _ = call.actions.send(Action::ToggleMic);
                    }
                    KeyCode::Char('v') => {
                        let _ = call.actions.send(Action::ToggleCamera);
                    }
                    KeyCode::Char('h') => {
                        let _ = call.actions.send(Action::ToggleHand);
                    }
                    KeyCode::Char('c') => {
                        ui.chat_open = !ui.chat_open;
                        ui.typing = ui.chat_open;
                        let _ = call.actions.send(Action::ChatSeen);
                    }
                    KeyCode::Char('i') | KeyCode::Enter if ui.chat_open => ui.typing = true,
                    KeyCode::Char('l') => {
                        copy_to_clipboard(&view.link);
                        call.view.lock().unwrap().notify(format!("Link copied: {}", view.link));
                    }
                    KeyCode::Char('p') => {
                        if video.can_use_pixels() {
                            video.toggle();
                            terminal.clear().ok();
                            call.view.lock().unwrap().notify(format!("Pictures now drawn with {}", video.describe()));
                        } else {
                            call.view.lock().unwrap().notify("This terminal shows no images, so pictures stay as blocks.");
                        }
                    }
                    KeyCode::Char('?') => ui.help = !ui.help,
                    KeyCode::Char('s') => ui.stats = !ui.stats,
                    KeyCode::Char('q') | KeyCode::Esc => {
                        if ui.help {
                            ui.help = false;
                        } else if ui.chat_open && k.code == KeyCode::Esc {
                            ui.chat_open = false;
                        } else {
                            let _ = call.actions.send(Action::Leave);
                            leaving.get_or_insert_with(Instant::now);
                        }
                    }
                    _ => {}
                }
            }
            _ = tick.tick() => {}
        }
    }
}

/// Copies through the terminal (OSC 52), which most terminals support,
/// over SSH too.
fn copy_to_clipboard(text: &str) {
    use std::io::Write;
    let mut out = std::io::stdout();
    let _ = write!(out, "\x1b]52;c;{}\x07", base64(text.as_bytes()));
    let _ = out.flush();
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(T[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn media_label(state: &str) -> (&'static str, Color) {
    match state {
        "connected" => ("media connected", OK),
        "connecting" => ("connecting media…", WARN),
        "reconnecting" => ("reconnecting media…", WARN),
        "failed" => ("relay unreachable, retrying", BAD),
        _ => ("no media", DIM),
    }
}

fn draw_call(f: &mut Frame, view: &View, ui: &CallUi, local: &Arc<Mutex<Local>>, video: &mut Video) {
    let area = f.area();
    let rows = Layout::new(
        Direction::Vertical,
        [Constraint::Length(1), Constraint::Min(3), Constraint::Length(1)],
    )
    .split(area);

    // Header.
    let people = view.people.len() + 1;
    let (media, media_colour) = media_label(&view.me.media_state);
    let conn = match view.connection.as_str() {
        "connected" => Span::raw(""),
        other => Span::styled(format!(" · {other}…"), Style::new().fg(WARN)),
    };
    let header = Line::from(vec![
        Span::styled(" moqqy-meet ", Style::new().fg(Color::White).bg(ACCENT).bold()),
        Span::raw(format!(" {} ", view.room)).bold(),
        Span::styled(format!("· {} · ", view.link), Style::new().fg(DIM)),
        Span::raw(format!("{people} {} · ", if people == 1 { "person" } else { "people" })),
        Span::styled(media, Style::new().fg(media_colour)),
        conn,
        if ui.stats && !stats::net_line(&view.net).is_empty() {
            Span::styled(
                format!(" · relay {}", stats::net_line(&view.net)),
                Style::new().fg(Color::Cyan),
            )
        } else {
            Span::raw("")
        },
    ]);
    f.render_widget(Paragraph::new(header), rows[0]);

    // Body: the grid, and the stats and chat beside it.
    let body = if ui.chat_open || ui.stats {
        let width = if ui.stats { 50 } else { 42 };
        let split = Layout::new(
            Direction::Horizontal,
            [Constraint::Min(20), Constraint::Length(width.min(area.width / 2))],
        )
        .split(rows[1]);
        match (ui.stats, ui.chat_open) {
            (true, true) => {
                let side = Layout::new(
                    Direction::Vertical,
                    [Constraint::Percentage(55), Constraint::Percentage(45)],
                )
                .split(split[1]);
                draw_stats(f, side[0], view);
                draw_chat(f, side[1], view, ui);
            }
            (true, false) => draw_stats(f, split[1], view),
            _ => draw_chat(f, split[1], view, ui),
        }
        split[0]
    } else {
        rows[1]
    };
    draw_grid(f, body, view, local, video, ui.stats);

    // Footer: keys, or the latest notice.
    let me = &view.me;
    let footer = if let Some((text, _)) = &view.notice {
        Line::from(Span::styled(format!(" {text}"), Style::new().fg(WARN)))
    } else {
        let unread = if view.unread > 0 && !ui.chat_open {
            format!(" ({})", view.unread)
        } else {
            String::new()
        };
        Line::from(vec![
            key_hint("m"),
            Span::raw(if me.mic { " mute  " } else { " unmute  " }),
            key_hint("v"),
            Span::raw(if me.cam { " camera off  " } else { " camera on  " }),
            key_hint("h"),
            Span::raw(if me.hand { " lower hand  " } else { " raise hand  " }),
            key_hint("c"),
            Span::raw(format!(" chat{unread}  ")),
            key_hint("s"),
            Span::raw(if ui.stats { " hide stats  " } else { " stats  " }),
            key_hint("l"),
            Span::raw(" copy link  "),
            key_hint("p"),
            Span::raw(format!(" {}  ", video.describe())),
            key_hint("?"),
            Span::raw(" keys  "),
            key_hint("q"),
            Span::raw(" leave"),
        ])
    };
    f.render_widget(Paragraph::new(footer), rows[2]);
    if ui.help {
        draw_help(f, area);
    }
}

fn key_hint(k: &str) -> Span<'static> {
    Span::styled(format!(" {k} "), Style::new().fg(Color::Black).bg(Color::Gray).bold())
}

/// Columns and rows for `n` tiles in `area`, keeping tiles near 16:9 on
/// screen (a cell is about twice as tall as it is wide).
fn grid(n: usize, area: Rect) -> (usize, usize) {
    let n = n.max(1);
    let mut best = (1, n, 0.0);
    for cols in 1..=n {
        let rows = n.div_ceil(cols);
        let w = f64::from(area.width) / cols as f64;
        let h = f64::from(area.height) / rows as f64 * 2.0;
        // The area of the largest 16:9 picture in a w x h tile.
        let pic_w = w.min(h * 16.0 / 9.0);
        let size = pic_w * pic_w * 9.0 / 16.0;
        if size > best.2 + 0.5 {
            best = (cols, rows, size);
        }
    }
    (best.0, best.1)
}

struct Tile {
    key: String,
    name: String,
    picture: Option<Arc<moqqy_meet_media::image::I420>>,
    note: String,
    mic: bool,
    hand: bool,
    speaking: bool,
    away: bool,
    /// The stats line under the tile, while the stats view is on.
    stats: Option<String>,
}

fn draw_grid(f: &mut Frame, area: Rect, view: &View, local: &Arc<Mutex<Local>>, video: &mut Video, show_stats: bool) {
    let (self_pic, mic_level, has_mic) = {
        let l = local.lock().unwrap();
        let p = l.preview.lock().unwrap().clone();
        (p, l.mic_level(), l.has_microphone())
    };
    let me = &view.me;
    let mut tiles = vec![Tile {
        key: "self".into(),
        name: format!("{} (you)", me.name),
        picture: if me.cam { self_pic } else { None },
        note: if me.cam {
            "Starting the camera…".into()
        } else {
            "Camera off".into()
        },
        mic: me.mic && has_mic,
        hand: me.hand,
        speaking: me.mic && mic_level > 0.08,
        away: false,
        stats: show_stats.then(|| send_line(view)),
    }];
    for id in &view.order {
        let Some(p) = view.people.get(id) else { continue };
        let person = &p.person;
        let note = if person.away {
            "Reconnecting…".to_string()
        } else if let Some(e) = &p.video_error {
            e.clone()
        } else if !person.media_ok() && person.media_state.is_some() {
            match person.media_state.as_deref() {
                Some("failed") => "Their media can't reach the relay".into(),
                Some("unsupported") => "Their browser can't send media".into(),
                _ => "Connecting media…".into(),
            }
        } else if person.cam {
            "Waiting for video…".into()
        } else {
            "Camera off".into()
        };
        tiles.push(Tile {
            key: id.clone(),
            name: if person.name.is_empty() {
                "Someone".into()
            } else {
                person.name.clone()
            },
            picture: if person.cam { p.video.clone() } else { None },
            note,
            mic: person.mic,
            hand: person.hand,
            speaking: p.level > 0.05,
            away: person.away,
            stats: show_stats.then(|| receive_line(p)),
        });
    }
    let (cols, rows) = grid(tiles.len(), area);
    let row_areas = Layout::new(Direction::Vertical, vec![Constraint::Ratio(1, rows as u32); rows]).split(area);
    let mut keys = Vec::new();
    for (r, row_area) in row_areas.iter().enumerate() {
        let in_row = (tiles.len() - r * cols).min(cols);
        let col_areas =
            Layout::new(Direction::Horizontal, vec![Constraint::Ratio(1, cols as u32); cols]).split(*row_area);
        // Centre a short last row.
        let offset = (cols - in_row) as u16 * col_areas[0].width / 2;
        for c in 0..in_row {
            let t = &tiles[r * cols + c];
            let mut a = col_areas[c];
            a.x += offset;
            draw_tile(f, a, t, video);
            keys.push(t.key.clone());
        }
    }
    video.retain(&keys);
}

fn draw_tile(f: &mut Frame, area: Rect, t: &Tile, video: &mut Video) {
    let mut title = vec![Span::raw(format!(" {} ", t.name)).bold()];
    if !t.mic {
        title.push(Span::styled(" muted ", Style::new().fg(BAD)));
    }
    if t.hand {
        title.push(Span::styled(" ✋ hand up ", Style::new().fg(WARN).bold()));
    }
    if t.away {
        title.push(Span::styled(" away ", Style::new().fg(DIM)));
    }
    let border = if t.hand {
        WARN
    } else if t.speaking {
        OK
    } else {
        DIM
    };
    let block = Block::new()
        .borders(Borders::ALL)
        .border_type(if t.speaking {
            BorderType::Thick
        } else {
            BorderType::Rounded
        })
        .border_style(Style::new().fg(border))
        .title(Line::from(title));
    let block = match t.stats.as_deref() {
        Some(line) if !line.is_empty() => block.title_bottom(Line::from(Span::styled(
            format!(" {line} "),
            Style::new().fg(Color::Cyan),
        ))),
        _ => block,
    };
    let inner = block.inner(area);
    f.render_widget(block, area);
    match &t.picture {
        Some(p) => video.draw(f, inner, &t.key, p),
        None => placeholder(f, inner, &t.name, &t.note),
    }
}

fn initials(name: &str) -> String {
    let i: String = name
        .split_whitespace()
        .filter_map(|w| w.chars().next())
        .take(2)
        .collect();
    if i.is_empty() {
        "?".into()
    } else {
        i.to_uppercase()
    }
}

fn placeholder(f: &mut Frame, area: Rect, name: &str, note: &str) {
    if area.height == 0 {
        return;
    }
    let text = Text::from(vec![
        Line::from(initials(name.trim_end_matches(" (you)"))).bold().fg(ACCENT),
        Line::from(""),
        Line::from(note.to_string()).fg(DIM),
    ]);
    let h = 3.min(area.height);
    let y = area.y + (area.height - h) / 2;
    f.render_widget(
        Paragraph::new(text)
            .alignment(Alignment::Center)
            .wrap(Wrap { trim: true }),
        Rect::new(area.x, y, area.width, h),
    );
}

/// The line under your tile: what you send.
fn send_line(view: &View) -> String {
    if view.me.cam && view.send_video.frames > 0 {
        format!("you send {}", stats::video_line(&view.send_video))
    } else if view.me.mic {
        match stats::bitrate(view.send_audio.bitrate) {
            Some(b) => format!("you send sound only · {b}"),
            None => String::new(),
        }
    } else {
        "you send nothing".into()
    }
}

/// The line under someone's tile: what arrives from them.
fn receive_line(p: &call::PersonView) -> String {
    if p.person.cam && p.video_stats.frames > 0 {
        stats::video_line(&p.video_stats)
    } else {
        let a = &p.audio_stats;
        let mut parts = vec!["sound only".to_string()];
        parts.extend(stats::bitrate(a.bitrate));
        parts.extend(a.delay_ms.map(|d| format!("{} ms", d.max(0))));
        if parts.len() == 1 {
            return String::new();
        }
        parts.join(" · ")
    }
}

fn row(label: &str, value: impl Into<String>) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("{label:<14} "), Style::new().fg(DIM)),
        Span::raw(value.into()),
    ])
}

fn heading(text: impl Into<String>) -> Line<'static> {
    Line::from(Span::styled(text.into(), Style::new().fg(ACCENT).bold()))
}

/// The track rows of one person or of what you send.
fn track_rows(lines: &mut Vec<Line<'static>>, label: &str, t: &stats::Track, video: bool, received: bool) {
    let mut first = Vec::new();
    first.extend(t.codec.as_deref().map(stats::codec_name));
    if video && t.width > 0 {
        first.push(format!("{}×{}", t.width, t.height));
    }
    if video {
        first.extend(t.fps.map(|f| format!("{f:.0} fps")));
    }
    first.extend(stats::bitrate(t.bitrate));
    lines.push(row(
        label,
        if first.is_empty() {
            "nothing yet".into()
        } else {
            first.join(" · ")
        },
    ));
    if received {
        if let Some(d) = t.delay_ms {
            lines.push(row("", format!("delay {} ms capture to decode", d.max(0))));
        }
        if video {
            lines.push(row(
                "",
                format!(
                    "groups {} late, {} skipped · freezes {}{}",
                    t.late_groups,
                    t.skipped_groups,
                    t.freezes,
                    if t.freeze_ms > 0 {
                        format!(" ({:.1} s)", t.freeze_ms as f64 / 1000.0)
                    } else {
                        String::new()
                    }
                ),
            ));
        } else if t.late_groups > 0 {
            lines.push(row("", format!("late groups {}", t.late_groups)));
        }
        lines.push(row(
            "",
            format!("waiting to decode {} · not decoded {}", t.buffered, t.dropped),
        ));
    } else if video {
        lines.push(row(
            "",
            format!("frames {} · dropped before sending {}", t.frames, t.dropped),
        ));
    }
}

/// The stats panel: the relay connection, what you send, what arrives.
fn draw_stats(f: &mut Frame, area: Rect, view: &View) {
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(DIM))
        .title(" Stats (s to hide) ");
    let inner = block.inner(area);
    f.render_widget(block, area);
    let n = &view.net;
    let mut lines = vec![heading("Relay")];
    match &n.location {
        Some(l) => {
            lines.push(row("Location", l.name()));
            lines.push(row("", l.note()));
        }
        None => lines.push(row("Location", "not known yet")),
    }
    if let Some(h) = &n.relay_host {
        lines.push(row("Host", h.clone()));
    }
    if let Some(sw) = &n.software {
        lines.push(row("Software", sw.clone()));
    }
    lines.push(row(
        "Protocol",
        format!(
            "MoQ {}{}",
            stats::DRAFT,
            n.transport.map(|t| format!(" · {t}")).unwrap_or_default()
        ),
    ));
    if let Some(rtt) = n.rtt {
        let low = n
            .min_rtt
            .map(|m| format!(" · lowest {}", stats::millis(m)))
            .unwrap_or_default();
        lines.push(row("Round trip", format!("{}{low}", stats::millis(rtt))));
    }
    if n.sent_packets > 0 {
        let now = n
            .recent_loss
            .map(|l| format!(" · {:.1}% now", l * 100.0))
            .unwrap_or_default();
        lines.push(row(
            "Lost packets",
            format!(
                "{} of {} ({:.1}%){now}",
                n.lost_packets,
                n.sent_packets,
                n.loss().unwrap_or(0.0) * 100.0
            ),
        ));
    }
    if let Some(r) = n.retransmitted_bytes {
        lines.push(row("Resent", stats::bytes(r as usize)));
    }
    if let Some(rate) = stats::bitrate(n.send_rate.map(|b| b as f64 * 8.0)) {
        lines.push(row("Send bandwidth", format!("{rate} estimated")));
    }
    if let Some(at) = n.connected_at {
        lines.push(row(
            "Connected for",
            format!(
                "{} · {} reconnect{}",
                stats::duration(at.elapsed()),
                n.reconnects,
                if n.reconnects == 1 { "" } else { "s" }
            ),
        ));
    }
    lines.push(row(
        "Queued to send",
        format!("{} frames · {}", n.queued_frames, stats::bytes(n.queued_bytes)),
    ));
    lines.push(Line::from(""));
    lines.push(heading("You send"));
    if view.me.cam {
        track_rows(&mut lines, "Camera", &view.send_video, true, false);
    }
    if view.me.mic {
        track_rows(&mut lines, "Microphone", &view.send_audio, false, false);
    }
    if !view.me.cam && !view.me.mic {
        lines.push(row("", "nothing"));
    }
    for id in &view.order {
        let Some(p) = view.people.get(id) else { continue };
        lines.push(Line::from(""));
        lines.push(heading(if p.person.name.is_empty() {
            "Someone".to_string()
        } else {
            p.person.name.clone()
        }));
        if p.person.cam {
            track_rows(&mut lines, "Camera", &p.video_stats, true, true);
        }
        if p.person.mic {
            track_rows(&mut lines, "Sound", &p.audio_stats, false, true);
        }
        if !p.person.cam && !p.person.mic {
            lines.push(row("", "no camera or sound"));
        }
    }
    lines.push(Line::from(""));
    lines.push(Line::from("Delay compares the sender's clock with yours.").fg(DIM));
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn draw_chat(f: &mut Frame, area: Rect, view: &View, ui: &CallUi) {
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(if ui.typing { ACCENT } else { DIM }))
        .title(" Chat ");
    let inner = block.inner(area);
    f.render_widget(block, area);
    let parts = Layout::new(Direction::Vertical, [Constraint::Min(1), Constraint::Length(3)]).split(inner);
    let width = parts[0].width.saturating_sub(1) as usize;
    let mut items: Vec<ListItem> = Vec::new();
    for c in &view.chat {
        let item = match c.kind.as_str() {
            "join" => ListItem::new(Line::from(format!("{} joined", c.name)).fg(DIM).italic()),
            "leave" => ListItem::new(Line::from(format!("{} left", c.name)).fg(DIM).italic()),
            _ => {
                let mut lines = vec![Line::from(Span::styled(
                    if c.mine { "You".to_string() } else { c.name.clone() },
                    Style::new()
                        .fg(if c.mine { ACCENT } else { Color::Cyan })
                        .add_modifier(Modifier::BOLD),
                ))];
                for l in wrap(&c.text, width.max(10)) {
                    lines.push(Line::from(l));
                }
                ListItem::new(lines)
            }
        };
        items.push(item);
    }
    // The newest at the bottom.
    let mut height = 0usize;
    let mut start = items.len();
    while start > 0 && height + items[start - 1].height() <= parts[0].height as usize {
        height += items[start - 1].height();
        start -= 1;
    }
    let shown: Vec<ListItem> = items.into_iter().skip(start).collect();
    if shown.is_empty() {
        f.render_widget(Paragraph::new("No messages yet.").fg(DIM), parts[0]);
    } else {
        f.render_widget(List::new(shown), parts[0]);
    }
    let input = Paragraph::new(if ui.typing {
        format!("{}▏", ui.draft)
    } else {
        "Press i to type".into()
    })
    .style(if ui.typing { Style::new() } else { Style::new().fg(DIM) })
    .block(
        Block::new()
            .borders(Borders::TOP)
            .border_style(Style::new().fg(DIM))
            .title(if ui.typing { " Enter send · Esc keys " } else { "" }),
    )
    .wrap(Wrap { trim: false });
    f.render_widget(input, parts[1]);
}

fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut out = Vec::new();
    for para in text.split('\n') {
        let mut line = String::new();
        for word in para.split(' ') {
            if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > width {
                out.push(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
        out.push(line);
    }
    out
}

fn draw_help(f: &mut Frame, area: Rect) {
    let a = card(area, 52, 16);
    f.render_widget(Clear, a);
    let lines = vec![
        Line::from("Keys").bold().fg(ACCENT),
        Line::from(""),
        Line::from("m      mute or unmute your microphone"),
        Line::from("v      turn your camera off or on"),
        Line::from("h      raise or lower your hand"),
        Line::from("c      open or close the chat (i to type)"),
        Line::from("l      copy the call's link"),
        Line::from("s      show or hide the stats"),
        Line::from("p      pictures as images or as blocks"),
        Line::from("q      leave the call"),
        Line::from(""),
        Line::from("Press ? or q to close this.").fg(DIM),
    ];
    f.render_widget(
        Paragraph::new(lines).block(
            Block::bordered()
                .border_type(BorderType::Rounded)
                .border_style(Style::new().fg(ACCENT)),
        ),
        a.inner(Margin::new(0, 0)),
    );
}

/// A box of at most w x h in the middle of `area`.
fn card(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width);
    let h = h.min(area.height);
    Rect::new(area.x + (area.width - w) / 2, area.y + (area.height - h) / 2, w, h)
}

async fn end_screen(terminal: &mut DefaultTerminal, events: &mut mpsc::UnboundedReceiver<Event>, reason: &str) {
    if reason == "left" {
        return;
    }
    let _ = terminal.draw(|f| {
        let a = card(f.area(), 60, 7);
        f.render_widget(Clear, a);
        f.render_widget(
            Paragraph::new(vec![
                Line::from(protocol::end_text(reason)).bold(),
                Line::from(""),
                Line::from("Press any key.").fg(DIM),
            ])
            .alignment(Alignment::Center)
            .block(
                Block::bordered()
                    .border_type(BorderType::Rounded)
                    .border_style(Style::new().fg(ACCENT)),
            ),
            a,
        );
    });
    let deadline = tokio::time::sleep(Duration::from_secs(30));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            e = events.recv() => match e {
                Some(e) if key(&e).is_some() => return,
                None => return,
                _ => {}
            },
            _ = &mut deadline => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stats_panel_shows_the_relay_what_you_send_and_what_arrives() {
        use ratatui::backend::TestBackend;
        let mut view = View::default();
        view.net.relay_host = Some("relay.example".into());
        view.net.transport = Some("WebTransport");
        view.net.software = Some("relay/1".into());
        view.net.location = Some(stats::Location {
            colo: "MAA".into(),
            source: stats::Source::Trace,
        });
        view.net.connected(Instant::now());
        view.net.update(&stats::Sample {
            rtt: Duration::from_millis(38),
            sent_packets: 2000,
            lost_packets: 4,
            send_rate: Some(400_000),
            ..stats::Sample::default()
        });
        view.me.cam = true;
        view.me.mic = true;
        view.send_video.codec = Some("vp8".into());
        view.send_video.width = 640;
        view.send_video.height = 360;
        view.send_video.fps = Some(24.0);
        view.send_video.bitrate = Some(700_000.0);
        let mut bo = call::PersonView::default();
        bo.person.name = "Bo".into();
        bo.person.cam = true;
        bo.video_stats.delay_ms = Some(140);
        bo.video_stats.skipped_groups = 2;
        view.people.insert("b0".into(), bo);
        view.order.push("b0".into());
        let mut terminal = ratatui::Terminal::new(TestBackend::new(50, 40)).unwrap();
        terminal.draw(|f| draw_stats(f, f.area(), &view)).unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content()
            .chunks(50)
            .map(|row| row.iter().map(|c| c.symbol()).collect::<String>() + "\n")
            .collect();
        for want in [
            "MAA, Chennai",
            "asked of the relay's host",
            "MoQ draft-18 · WebTransport",
            "38 ms",
            "4 of 2000 (0.2%)",
            "3.2 Mbps estimated",
            "VP8 · 640×360 · 24 fps · 700 kbps",
            "Bo",
            "delay 140 ms",
            "2 skipped",
        ] {
            assert!(text.contains(want), "{want:?} missing from:\n{text}");
        }
    }

    #[test]
    fn grids_put_people_side_by_side_on_wide_terminals() {
        let wide = Rect::new(0, 0, 200, 50);
        assert_eq!(grid(1, wide), (1, 1));
        assert_eq!(grid(2, wide), (2, 1));
        let (c, r) = grid(5, wide);
        assert!(c * r >= 5);
        let tall = Rect::new(0, 0, 80, 60);
        assert_eq!(grid(2, tall), (1, 2));
    }

    #[test]
    fn base64_like_the_standard() {
        assert_eq!(
            base64(b"https://meet.moqqy.com/join/kfr-tmb-wad"),
            "aHR0cHM6Ly9tZWV0Lm1vcXF5LmNvbS9qb2luL2tmci10bWItd2Fk"
        );
        assert_eq!(base64(b"ab"), "YWI=");
        assert_eq!(base64(b"a"), "YQ==");
    }

    #[test]
    fn chat_wraps_on_words() {
        assert_eq!(wrap("hello there friend", 11), vec!["hello there", "friend"]);
    }
}
