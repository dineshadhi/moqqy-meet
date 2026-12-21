//! Microphones and speakers (through cpal: Core Audio on macOS, ALSA on
//! Linux), test ones that need no sound card, and the mixer that plays
//! everyone in a call at once. Everything inside is 48 kHz mono, as Opus.

use crate::frame::now_micros;
use crate::opus::SAMPLE_RATE;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// The test microphone's id: a quiet tone, for trying a call without one.
pub const TEST_MICROPHONE: &str = "test";
/// The test speaker's id: plays nothing, but takes the sound in time.
pub const TEST_SPEAKER: &str = "test";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioDeviceInfo {
    pub id: String,
    pub name: String,
    pub default: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum AudioError {
    #[error("no sound device called {0}")]
    NotFound(String),
    #[error("not allowed to use the microphone: {0}")]
    Denied(String),
    #[error("the sound device could not start: {0}")]
    Failed(String),
}

/// Microphones, the system's default first, then the test one.
pub fn microphones() -> Vec<AudioDeviceInfo> {
    let mut out = real::list(true);
    out.push(AudioDeviceInfo {
        id: TEST_MICROPHONE.into(),
        name: "Test tone".into(),
        default: out.is_empty(),
    });
    out
}

/// Speakers, the system's default first, then the test one.
pub fn speakers() -> Vec<AudioDeviceInfo> {
    let mut out = real::list(false);
    out.push(AudioDeviceInfo {
        id: TEST_SPEAKER.into(),
        name: "No sound (test)".into(),
        default: out.is_empty(),
    });
    out
}

/// Turns one sample rate into another by straight-line interpolation:
/// plenty for voice.
#[derive(Debug)]
pub struct Resampler {
    step: f64,
    pos: f64,
    last: f32,
}

impl Resampler {
    pub fn new(from: u32, to: u32) -> Resampler {
        Resampler {
            step: f64::from(from) / f64::from(to),
            pos: 0.0,
            last: 0.0,
        }
    }

    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if (self.step - 1.0).abs() < f64::EPSILON {
            out.extend_from_slice(input);
            return;
        }
        // pos is measured from the sample before input[0] (self.last).
        while self.pos < input.len() as f64 {
            let i = self.pos.floor() as usize;
            let frac = (self.pos - i as f64) as f32;
            let a = if i == 0 { self.last } else { input[i - 1] };
            let b = input[i];
            out.push(a + (b - a) * frac);
            self.pos += self.step;
        }
        self.pos -= input.len() as f64;
        if let Some(&l) = input.last() {
            self.last = l;
        }
    }
}

/// How loud a block is, 0.0 to 1.0, for level meters.
pub fn level(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let rms = (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt();
    // Speech peaks near 0.3 RMS; show that near the top.
    (rms * 3.0).min(1.0)
}

/// Mixes everyone's decoded sound for the speaker. Each source keeps a
/// short queue: enough to ride out network jitter, never more than a
/// fraction of a second behind.
#[derive(Default)]
pub struct Mixer {
    sources: Mutex<HashMap<String, Source>>,
    /// Samples handed to the speaker so far (for tests and meters).
    pub played: AtomicU64,
}

struct Source {
    queue: VecDeque<f32>,
    started: bool,
    volume: f32,
    level: f32,
    received: u64,
}

impl Default for Source {
    fn default() -> Source {
        Source {
            queue: VecDeque::new(),
            started: false,
            volume: 1.0,
            level: 0.0,
            received: 0,
        }
    }
}

/// Start playing a source once this much is queued (60 ms).
const START_SAMPLES: usize = 2880;
/// Drop the oldest sound past this much (300 ms), to catch up.
const MAX_SAMPLES: usize = 14_400;

impl Mixer {
    pub fn new() -> Arc<Mixer> {
        Arc::new(Mixer::default())
    }

    /// Adds decoded 48 kHz samples from one person.
    pub fn push(&self, source: &str, samples: &[f32]) {
        let mut sources = self.sources.lock().unwrap();
        let s = sources.entry(source.to_string()).or_default();
        s.queue.extend(samples.iter().copied());
        s.received += samples.len() as u64;
        if s.queue.len() > MAX_SAMPLES {
            let extra = s.queue.len() - START_SAMPLES;
            s.queue.drain(..extra);
        }
        s.level = s.level.max(level(samples));
    }

    pub fn remove(&self, source: &str) {
        self.sources.lock().unwrap().remove(source);
    }

    /// 0.0 (silent) to 1.0, on this side only.
    pub fn set_volume(&self, source: &str, volume: f32) {
        let mut sources = self.sources.lock().unwrap();
        let s = sources.entry(source.to_string()).or_default();
        s.volume = volume.clamp(0.0, 1.0);
    }

    /// How loud a source has been since the last call (and resets it).
    pub fn take_level(&self, source: &str) -> f32 {
        let mut sources = self.sources.lock().unwrap();
        sources.get_mut(source).map_or(0.0, |s| std::mem::take(&mut s.level))
    }

    /// Samples received from a source so far.
    pub fn received(&self, source: &str) -> u64 {
        self.sources.lock().unwrap().get(source).map_or(0, |s| s.received)
    }

    /// Fills `out` with the mix at 48 kHz.
    pub fn pull(&self, out: &mut [f32]) {
        out.fill(0.0);
        let mut sources = self.sources.lock().unwrap();
        for s in sources.values_mut() {
            if !s.started {
                if s.queue.len() < START_SAMPLES {
                    continue;
                }
                s.started = true;
            }
            for o in out.iter_mut() {
                match s.queue.pop_front() {
                    Some(v) => *o += v * s.volume,
                    None => {
                        // Ran dry: wait to build up a little again.
                        s.started = false;
                        break;
                    }
                }
            }
        }
        for o in out.iter_mut() {
            *o = o.clamp(-1.0, 1.0);
        }
        self.played.fetch_add(out.len() as u64, Ordering::Relaxed);
    }
}

pub type OnSamples = Box<dyn FnMut(&[f32], u64) + Send>;

/// A microphone that is running: 48 kHz mono blocks go to the callback
/// given to [`Microphone::open`], with their capture time, until it is
/// dropped.
pub struct Microphone {
    name: String,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Microphone {
    pub fn open(id: &str, on_samples: OnSamples) -> Result<Microphone, AudioError> {
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let flag = stop.clone();
        let id = id.to_string();
        let thread = std::thread::Builder::new()
            .name("microphone".into())
            .spawn(move || {
                if id == TEST_MICROPHONE {
                    test_tone(flag, ready_tx, on_samples)
                } else {
                    real::microphone(&id, flag, ready_tx, on_samples)
                }
            })
            .map_err(|e| AudioError::Failed(e.to_string()))?;
        let name = recv_ready(&ready_rx, &stop, thread)?;
        Ok(Microphone {
            name: name.0,
            stop,
            thread: name.1,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }
}

impl Drop for Microphone {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

type Ready = std::sync::mpsc::Sender<Result<String, AudioError>>;

fn recv_ready(
    rx: &std::sync::mpsc::Receiver<Result<String, AudioError>>,
    stop: &AtomicBool,
    thread: JoinHandle<()>,
) -> Result<(String, Option<JoinHandle<()>>), AudioError> {
    match rx.recv_timeout(Duration::from_secs(10)) {
        Ok(Ok(name)) => Ok((name, Some(thread))),
        Ok(Err(e)) => {
            let _ = thread.join();
            Err(e)
        }
        Err(_) => {
            stop.store(true, Ordering::Relaxed);
            Err(AudioError::Failed(
                "the sound device did not start within 10 seconds".into(),
            ))
        }
    }
}

/// A speaker that is running, playing a [`Mixer`] until dropped.
pub struct Speaker {
    name: String,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Speaker {
    pub fn open(id: &str, mixer: Arc<Mixer>) -> Result<Speaker, AudioError> {
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let flag = stop.clone();
        let id = id.to_string();
        let thread = std::thread::Builder::new()
            .name("speaker".into())
            .spawn(move || {
                if id == TEST_SPEAKER {
                    test_speaker(flag, ready_tx, mixer)
                } else {
                    real::speaker(&id, flag, ready_tx, mixer)
                }
            })
            .map_err(|e| AudioError::Failed(e.to_string()))?;
        let (name, thread) = recv_ready(&ready_rx, &stop, thread)?;
        Ok(Speaker { name, stop, thread })
    }

    pub fn name(&self) -> &str {
        &self.name
    }
}

impl Drop for Speaker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// A 440 Hz tone, quiet, in 10 ms blocks at real-time pace.
fn test_tone(stop: Arc<AtomicBool>, ready: Ready, mut on_samples: OnSamples) {
    let _ = ready.send(Ok("Test tone".into()));
    let block = (SAMPLE_RATE / 100) as usize;
    let start = Instant::now();
    let start_micros = now_micros();
    let mut n = 0u64;
    let mut buf = vec![0f32; block];
    while !stop.load(Ordering::Relaxed) {
        for (i, s) in buf.iter_mut().enumerate() {
            let t = (n as usize * block + i) as f32 / SAMPLE_RATE as f32;
            *s = (t * 440.0 * std::f32::consts::TAU).sin() * 0.2;
        }
        on_samples(&buf, start_micros + n * 10_000);
        n += 1;
        if let Some(wait) = (start + Duration::from_millis(n * 10)).checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        }
    }
}

/// Takes 10 ms from the mixer every 10 ms and throws it away.
fn test_speaker(stop: Arc<AtomicBool>, ready: Ready, mixer: Arc<Mixer>) {
    let _ = ready.send(Ok("No sound (test)".into()));
    let mut buf = vec![0f32; (SAMPLE_RATE / 100) as usize];
    let start = Instant::now();
    let mut n = 0u64;
    while !stop.load(Ordering::Relaxed) {
        mixer.pull(&mut buf);
        n += 1;
        if let Some(wait) = (start + Duration::from_millis(n * 10)).checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        }
    }
}

#[cfg(not(feature = "devices"))]
mod real {
    use super::*;

    pub fn list(_input: bool) -> Vec<AudioDeviceInfo> {
        Vec::new()
    }

    pub fn microphone(id: &str, _stop: Arc<AtomicBool>, ready: Ready, _on: OnSamples) {
        let _ = ready.send(Err(AudioError::NotFound(format!(
            "{id} (this build has only test devices)"
        ))));
    }

    pub fn speaker(id: &str, _stop: Arc<AtomicBool>, ready: Ready, _mixer: Arc<Mixer>) {
        let _ = ready.send(Err(AudioError::NotFound(format!(
            "{id} (this build has only test devices)"
        ))));
    }
}

#[cfg(feature = "devices")]
mod real {
    use super::*;
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{Device, SampleFormat, SizedSample, StreamConfig};
    use std::str::FromStr;

    /// The id of the system's default device.
    pub const DEFAULT: &str = "default";

    fn describe(d: &Device) -> String {
        d.description()
            .map(|d| d.name().to_string())
            .unwrap_or_else(|_| d.to_string())
    }

    pub fn list(input: bool) -> Vec<AudioDeviceInfo> {
        let host = cpal::default_host();
        let default = if input {
            host.default_input_device()
        } else {
            host.default_output_device()
        };
        let default_id = default.as_ref().and_then(|d| d.id().ok());
        let mut out = Vec::new();
        if let Some(d) = &default {
            out.push(AudioDeviceInfo {
                id: DEFAULT.into(),
                name: format!("System default ({})", describe(d)),
                default: true,
            });
        }
        let devices = if input {
            host.input_devices().map(|d| d.collect::<Vec<_>>())
        } else {
            host.output_devices().map(|d| d.collect::<Vec<_>>())
        };
        for d in devices.unwrap_or_default() {
            let Ok(id) = d.id() else { continue };
            if Some(&id) == default_id.as_ref() {
                continue;
            }
            out.push(AudioDeviceInfo {
                id: id.to_string(),
                name: describe(&d),
                default: false,
            });
        }
        out
    }

    fn find(id: &str, input: bool) -> Result<Device, AudioError> {
        let host = cpal::default_host();
        if id == DEFAULT || id.is_empty() {
            let d = if input {
                host.default_input_device()
            } else {
                host.default_output_device()
            };
            return d.ok_or_else(|| {
                AudioError::NotFound(if input {
                    "default microphone".into()
                } else {
                    "default speaker".into()
                })
            });
        }
        let parsed = cpal::DeviceId::from_str(id).map_err(|_| AudioError::NotFound(id.into()))?;
        host.device_by_id(&parsed)
            .ok_or_else(|| AudioError::NotFound(id.into()))
    }

    fn denied_or_failed(e: cpal::Error) -> AudioError {
        let text = e.to_string();
        if matches!(e.kind(), cpal::ErrorKind::PermissionDenied) {
            AudioError::Denied(text)
        } else {
            AudioError::Failed(text)
        }
    }

    pub fn microphone(id: &str, stop: Arc<AtomicBool>, ready: Ready, on_samples: OnSamples) {
        let device = match find(id, true) {
            Ok(d) => d,
            Err(e) => {
                let _ = ready.send(Err(e));
                return;
            }
        };
        let name = describe(&device);
        let supported = match device.default_input_config() {
            Ok(c) => c,
            Err(e) => {
                let _ = ready.send(Err(denied_or_failed(e)));
                return;
            }
        };
        let config = supported.config();
        let shared = Arc::new(Mutex::new((
            Resampler::new(config.sample_rate, SAMPLE_RATE),
            on_samples,
        )));
        let stream = match supported.sample_format() {
            SampleFormat::F32 => input::<f32>(&device, &config, shared),
            SampleFormat::I16 => input::<i16>(&device, &config, shared),
            SampleFormat::I32 => input::<i32>(&device, &config, shared),
            SampleFormat::U16 => input::<u16>(&device, &config, shared),
            SampleFormat::U8 => input::<u8>(&device, &config, shared),
            other => Err(AudioError::Failed(format!(
                "{name} gives {other} samples, which this app does not read"
            ))),
        };
        let stream = match stream {
            Ok(s) => s,
            Err(e) => {
                let _ = ready.send(Err(e));
                return;
            }
        };
        if let Err(e) = stream.play() {
            let _ = ready.send(Err(denied_or_failed(e)));
            return;
        }
        let _ = ready.send(Ok(name));
        while !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(50));
        }
        drop(stream);
    }

    type Shared = Arc<Mutex<(Resampler, OnSamples)>>;

    fn input<T: SizedSample + cpal::Sample>(
        device: &Device,
        config: &StreamConfig,
        shared: Shared,
    ) -> Result<cpal::Stream, AudioError>
    where
        f32: cpal::FromSample<T>,
    {
        let channels = usize::from(config.channels.max(1));
        let rate = config.sample_rate;
        let mut mono = Vec::new();
        let mut out = Vec::new();
        device
            .build_input_stream::<T, _, _>(
                *config,
                move |data: &[T], _| {
                    let frames = data.len() / channels;
                    let at = now_micros().saturating_sub(frames as u64 * 1_000_000 / u64::from(rate));
                    mono.clear();
                    for frame in data.chunks(channels) {
                        let sum: f32 = frame
                            .iter()
                            .map(|s| <f32 as cpal::FromSample<T>>::from_sample_(*s))
                            .sum();
                        mono.push(sum / channels as f32);
                    }
                    out.clear();
                    let mut guard = shared.lock().unwrap();
                    let (resampler, on_samples) = &mut *guard;
                    resampler.process(&mono, &mut out);
                    on_samples(&out, at);
                },
                |_| {},
                None,
            )
            .map_err(denied_or_failed)
    }

    pub fn speaker(id: &str, stop: Arc<AtomicBool>, ready: Ready, mixer: Arc<Mixer>) {
        let device = match find(id, false) {
            Ok(d) => d,
            Err(e) => {
                let _ = ready.send(Err(e));
                return;
            }
        };
        let name = describe(&device);
        let supported = match device.default_output_config() {
            Ok(c) => c,
            Err(e) => {
                let _ = ready.send(Err(denied_or_failed(e)));
                return;
            }
        };
        let config = supported.config();
        let stream = match supported.sample_format() {
            SampleFormat::F32 => output::<f32>(&device, &config, mixer),
            SampleFormat::I16 => output::<i16>(&device, &config, mixer),
            SampleFormat::I32 => output::<i32>(&device, &config, mixer),
            SampleFormat::U16 => output::<u16>(&device, &config, mixer),
            SampleFormat::U8 => output::<u8>(&device, &config, mixer),
            other => Err(AudioError::Failed(format!(
                "{name} takes {other} samples, which this app does not write"
            ))),
        };
        let stream = match stream {
            Ok(s) => s,
            Err(e) => {
                let _ = ready.send(Err(e));
                return;
            }
        };
        if let Err(e) = stream.play() {
            let _ = ready.send(Err(denied_or_failed(e)));
            return;
        }
        let _ = ready.send(Ok(name));
        while !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(50));
        }
        drop(stream);
    }

    fn output<T: SizedSample + cpal::FromSample<f32>>(
        device: &Device,
        config: &StreamConfig,
        mixer: Arc<Mixer>,
    ) -> Result<cpal::Stream, AudioError> {
        let channels = usize::from(config.channels.max(1));
        let rate = config.sample_rate;
        let mut resampler = Resampler::new(SAMPLE_RATE, rate);
        let mut pending: VecDeque<f32> = VecDeque::new();
        let mut mix = Vec::new();
        let mut converted = Vec::new();
        device
            .build_output_stream::<T, _, _>(
                *config,
                move |data: &mut [T], _| {
                    let frames = data.len() / channels;
                    while pending.len() < frames {
                        let need = (frames - pending.len()) * SAMPLE_RATE as usize / rate as usize + 2;
                        mix.resize(need.max(64), 0.0);
                        mixer.pull(&mut mix);
                        converted.clear();
                        resampler.process(&mix, &mut converted);
                        pending.extend(converted.iter().copied());
                    }
                    for frame in data.chunks_mut(channels) {
                        let v = pending.pop_front().unwrap_or(0.0);
                        for s in frame.iter_mut() {
                            *s = T::from_sample(v);
                        }
                    }
                },
                |_| {},
                None,
            )
            .map_err(denied_or_failed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resampler_keeps_length_and_shape() {
        let input: Vec<f32> = (0..4410).map(|i| (i as f32 / 44.1).sin()).collect();
        let mut r = Resampler::new(44_100, 48_000);
        let mut out = Vec::new();
        for chunk in input.chunks(441) {
            r.process(chunk, &mut out);
        }
        assert!((out.len() as i64 - 4800).abs() <= 2, "{}", out.len());
        // The same sine, one 48 kHz step apart.
        let want = (100.0f32 * 44_100.0 / 48_000.0 / 44.1).sin();
        assert!((out[100] - want).abs() < 0.05, "{} vs {want}", out[100]);
    }

    #[test]
    fn mixer_waits_for_a_little_then_plays_and_mixes() {
        let mixer = Mixer::new();
        let mut out = vec![0f32; 480];
        mixer.push("a", &vec![0.25; 1000]);
        mixer.pull(&mut out);
        assert!(out.iter().all(|&s| s == 0.0), "plays before 60 ms are queued");
        mixer.push("a", &vec![0.25; 2000]);
        mixer.push("b", &vec![0.5; 3000]);
        mixer.pull(&mut out);
        assert!(out.iter().all(|&s| (s - 0.75).abs() < 1e-6));
        mixer.set_volume("b", 0.0);
        mixer.pull(&mut out);
        assert!(out.iter().all(|&s| (s - 0.25).abs() < 1e-6));
        assert!(mixer.take_level("b") > 0.0);
        assert_eq!(mixer.take_level("b"), 0.0);
    }

    #[test]
    fn mixer_catches_up_when_far_behind() {
        let mixer = Mixer::new();
        mixer.push("a", &vec![0.1; 48_000]);
        let sources = mixer.sources.lock().unwrap();
        assert!(sources["a"].queue.len() <= MAX_SAMPLES);
    }

    #[test]
    fn test_devices_run() {
        let got = Arc::new(AtomicU64::new(0));
        let sink = got.clone();
        let mic = Microphone::open(
            TEST_MICROPHONE,
            Box::new(move |s: &[f32], _| {
                sink.fetch_add(s.len() as u64, Ordering::Relaxed);
            }),
        )
        .unwrap();
        let mixer = Mixer::new();
        let speaker = Speaker::open(TEST_SPEAKER, mixer.clone()).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        drop(mic);
        drop(speaker);
        assert!(got.load(Ordering::Relaxed) >= 4800);
        assert!(mixer.played.load(Ordering::Relaxed) >= 4800);
    }
}
