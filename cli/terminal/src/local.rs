//! This person's own devices: the camera, microphone and speaker that the
//! lobby opens for its preview and level meter, and that the call then
//! sends from and plays to.

use moqqy_meet_media::audio::{self, Microphone, Mixer, Speaker};
use moqqy_meet_media::camera::Camera;
use moqqy_meet_media::image::I420;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};

pub type VideoSink = SyncSender<(Arc<I420>, u64)>;
pub type AudioSink = SyncSender<(Vec<f32>, u64)>;

/// Which devices to use. `None` means none of that kind.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Choice {
    pub camera: Option<String>,
    pub microphone: Option<String>,
    pub speaker: Option<String>,
    pub resolution: Resolution,
}

/// The camera picture a call sends, as the browser app offers it: the
/// same sizes and bit rates, so a terminal looks as good to the others.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum Resolution {
    #[value(name = "360")]
    P360,
    #[default]
    #[value(name = "480")]
    P480,
    #[value(name = "720")]
    P720,
    #[value(name = "1080")]
    P1080,
}

impl Resolution {
    pub const ALL: [Resolution; 4] = [Resolution::P360, Resolution::P480, Resolution::P720, Resolution::P1080];

    /// The largest picture sent; the camera's shape is kept inside it.
    pub fn size(self) -> (u32, u32) {
        match self {
            Resolution::P360 => (640, 360),
            Resolution::P480 => (854, 480),
            Resolution::P720 => (1280, 720),
            Resolution::P1080 => (1920, 1080),
        }
    }

    pub fn bitrate(self) -> u32 {
        match self {
            Resolution::P360 => 450_000,
            Resolution::P480 => 700_000,
            Resolution::P720 => 1_500_000,
            Resolution::P1080 => 3_000_000,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Resolution::P360 => "360p",
            Resolution::P480 => "480p",
            Resolution::P720 => "720p",
            Resolution::P1080 => "1080p",
        }
    }
}

pub struct Local {
    pub choice: Choice,
    camera: Option<Camera>,
    microphone: Option<Microphone>,
    speaker: Option<Speaker>,
    pub mixer: Arc<Mixer>,
    /// The camera's latest picture, for the preview and your own tile.
    pub preview: Arc<Mutex<Option<Arc<I420>>>>,
    /// The microphone's level, 0.0 to 1.0, as f32 bits.
    mic_level: Arc<AtomicU32>,
    /// While true the microphone sends silence.
    pub muted: Arc<AtomicBool>,
    video_sink: Arc<Mutex<Option<VideoSink>>>,
    audio_sink: Arc<Mutex<Option<AudioSink>>>,
}

impl Local {
    pub fn new() -> Local {
        Local {
            choice: Choice::default(),
            camera: None,
            microphone: None,
            speaker: None,
            mixer: Mixer::new(),
            preview: Arc::new(Mutex::new(None)),
            mic_level: Arc::new(AtomicU32::new(0)),
            muted: Arc::new(AtomicBool::new(false)),
            video_sink: Arc::new(Mutex::new(None)),
            audio_sink: Arc::new(Mutex::new(None)),
        }
    }

    pub fn mic_level(&self) -> f32 {
        f32::from_bits(self.mic_level.load(Ordering::Relaxed))
    }

    pub fn speaker_name(&self) -> Option<&str> {
        self.speaker.as_ref().map(Speaker::name)
    }

    pub fn camera_on(&self) -> bool {
        self.camera.is_some()
    }

    pub fn has_microphone(&self) -> bool {
        self.microphone.is_some()
    }

    /// Opens (or closes, with None) the camera.
    pub fn set_camera(&mut self, id: Option<String>) -> Result<(), String> {
        self.camera = None;
        *self.preview.lock().unwrap() = None;
        self.choice.camera = id.clone();
        let Some(id) = id else { return Ok(()) };
        let preview = self.preview.clone();
        let sink = self.video_sink.clone();
        let camera = Camera::open(
            &id,
            self.choice.resolution.size(),
            Box::new(move |picture: I420, at: u64| {
                let picture = Arc::new(picture);
                *preview.lock().unwrap() = Some(picture.clone());
                if let Some(tx) = sink.lock().unwrap().as_ref() {
                    let _ = tx.try_send((picture, at));
                }
            }),
        )
        .map_err(|e| e.to_string())?;
        self.camera = Some(camera);
        Ok(())
    }

    pub fn set_microphone(&mut self, id: Option<String>) -> Result<(), String> {
        self.microphone = None;
        self.mic_level.store(0, Ordering::Relaxed);
        self.choice.microphone = id.clone();
        let Some(id) = id else { return Ok(()) };
        let level = self.mic_level.clone();
        let muted = self.muted.clone();
        let sink = self.audio_sink.clone();
        let mic = Microphone::open(
            &id,
            Box::new(move |samples: &[f32], at: u64| {
                let l = audio::level(samples);
                let old = f32::from_bits(level.load(Ordering::Relaxed));
                // Rise at once, fall slowly, like a meter.
                level.store(l.max(old * 0.85).to_bits(), Ordering::Relaxed);
                if let Some(tx) = sink.lock().unwrap().as_ref() {
                    let block = if muted.load(Ordering::Relaxed) {
                        vec![0.0; samples.len()]
                    } else {
                        samples.to_vec()
                    };
                    let _ = tx.try_send((block, at));
                }
            }),
        )
        .map_err(|e| e.to_string())?;
        self.microphone = Some(mic);
        Ok(())
    }

    pub fn set_speaker(&mut self, id: Option<String>) -> Result<(), String> {
        self.speaker = None;
        self.choice.speaker = id.clone();
        let Some(id) = id else { return Ok(()) };
        self.speaker = Some(Speaker::open(&id, self.mixer.clone()).map_err(|e| e.to_string())?);
        Ok(())
    }

    /// Where camera pictures and microphone blocks go during a call.
    pub fn route(&self, video: Option<VideoSink>, audio: Option<AudioSink>) {
        *self.video_sink.lock().unwrap() = video;
        *self.audio_sink.lock().unwrap() = audio;
    }
}

impl Default for Local {
    fn default() -> Local {
        Local::new()
    }
}
