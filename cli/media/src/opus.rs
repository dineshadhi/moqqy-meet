//! libopus: mono 48 kHz voice, 20 ms packets, as audio.js sends.

use std::ffi::{c_int, c_void};
use std::ptr::NonNull;

pub const SAMPLE_RATE: u32 = 48_000;
/// 20 ms at 48 kHz.
pub const FRAME_SAMPLES: usize = 960;
/// The most one packet can decode to (120 ms).
const MAX_FRAME: usize = 5760;

const OPUS_APPLICATION_VOIP: c_int = 2048;
const OPUS_SET_BITRATE_REQUEST: c_int = 4002;
const OPUS_SET_INBAND_FEC_REQUEST: c_int = 4012;
const OPUS_SET_PACKET_LOSS_PERC_REQUEST: c_int = 4014;
const OPUS_SET_COMPLEXITY_REQUEST: c_int = 4010;

extern "C" {
    fn opus_encoder_create(fs: i32, channels: c_int, application: c_int, error: *mut c_int) -> *mut c_void;
    fn opus_encoder_ctl(st: *mut c_void, request: c_int, ...) -> c_int;
    fn opus_encode_float(st: *mut c_void, pcm: *const f32, frame_size: c_int, data: *mut u8, max: i32) -> i32;
    fn opus_encoder_destroy(st: *mut c_void);
    fn opus_decoder_create(fs: i32, channels: c_int, error: *mut c_int) -> *mut c_void;
    fn opus_decode_float(
        st: *mut c_void,
        data: *const u8,
        len: i32,
        pcm: *mut f32,
        frame_size: c_int,
        fec: c_int,
    ) -> c_int;
    fn opus_decoder_destroy(st: *mut c_void);
}

#[derive(Debug, thiserror::Error)]
#[error("Opus error {0}")]
pub struct OpusError(pub i32);

/// A mono Opus encoder at 48 kHz.
pub struct Encoder {
    raw: NonNull<c_void>,
}

// SAFETY: the encoder's state is only reached through &mut self.
unsafe impl Send for Encoder {}

impl Encoder {
    pub fn new(bitrate: u32) -> Result<Encoder, OpusError> {
        let mut err = 0;
        // SAFETY: plain values in; the result is checked.
        let raw = unsafe { opus_encoder_create(SAMPLE_RATE as i32, 1, OPUS_APPLICATION_VOIP, &mut err) };
        let raw = NonNull::new(raw).ok_or(OpusError(err))?;
        // SAFETY: a live encoder, and each request takes one int.
        unsafe {
            opus_encoder_ctl(raw.as_ptr(), OPUS_SET_BITRATE_REQUEST, bitrate as c_int);
            opus_encoder_ctl(raw.as_ptr(), OPUS_SET_INBAND_FEC_REQUEST, 1 as c_int);
            opus_encoder_ctl(raw.as_ptr(), OPUS_SET_PACKET_LOSS_PERC_REQUEST, 5 as c_int);
            opus_encoder_ctl(raw.as_ptr(), OPUS_SET_COMPLEXITY_REQUEST, 8 as c_int);
        }
        Ok(Encoder { raw })
    }

    /// Encodes exactly [`FRAME_SAMPLES`] samples, -1.0 to 1.0.
    pub fn encode(&mut self, samples: &[f32]) -> Result<Vec<u8>, OpusError> {
        assert_eq!(samples.len(), FRAME_SAMPLES, "Opus takes 20 ms frames");
        let mut out = vec![0u8; 1500];
        // SAFETY: the input has frame_size samples and the output buffer has
        // `max` bytes.
        let n = unsafe {
            opus_encode_float(
                self.raw.as_ptr(),
                samples.as_ptr(),
                FRAME_SAMPLES as c_int,
                out.as_mut_ptr(),
                out.len() as i32,
            )
        };
        if n < 0 {
            return Err(OpusError(n));
        }
        out.truncate(n as usize);
        Ok(out)
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: made by opus_encoder_create and freed once.
        unsafe { opus_encoder_destroy(self.raw.as_ptr()) }
    }
}

/// A mono Opus decoder at 48 kHz (stereo packets are mixed down by libopus).
pub struct Decoder {
    raw: NonNull<c_void>,
}

// SAFETY: the decoder's state is only reached through &mut self.
unsafe impl Send for Decoder {}

impl Decoder {
    pub fn new() -> Result<Decoder, OpusError> {
        let mut err = 0;
        // SAFETY: plain values in; the result is checked.
        let raw = unsafe { opus_decoder_create(SAMPLE_RATE as i32, 1, &mut err) };
        Ok(Decoder {
            raw: NonNull::new(raw).ok_or(OpusError(err))?,
        })
    }

    /// Decodes one packet to mono samples at 48 kHz.
    pub fn decode(&mut self, packet: &[u8]) -> Result<Vec<f32>, OpusError> {
        let mut out = vec![0f32; MAX_FRAME];
        // SAFETY: the output buffer holds frame_size samples of one channel.
        let n = unsafe {
            opus_decode_float(
                self.raw.as_ptr(),
                packet.as_ptr(),
                packet.len() as i32,
                out.as_mut_ptr(),
                MAX_FRAME as c_int,
                0,
            )
        };
        if n < 0 {
            return Err(OpusError(n));
        }
        out.truncate(n as usize);
        Ok(out)
    }

    /// Fills in a lost 20 ms packet.
    pub fn conceal(&mut self) -> Vec<f32> {
        let mut out = vec![0f32; FRAME_SAMPLES];
        // SAFETY: a null packet asks for concealment of frame_size samples.
        let n = unsafe {
            opus_decode_float(
                self.raw.as_ptr(),
                std::ptr::null(),
                0,
                out.as_mut_ptr(),
                FRAME_SAMPLES as c_int,
                0,
            )
        };
        out.truncate(n.max(0) as usize);
        out
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: made by opus_decoder_create and freed once.
        unsafe { opus_decoder_destroy(self.raw.as_ptr()) }
    }
}

/// Turns microphone samples into the frames of an audio track, as
/// audio.js's AudioPublisher: one 20 ms Opus packet per object, all
/// keyframes; a group starts every second or when asked (a new
/// subscriber), and its first frame carries the config.
pub struct AudioFramer {
    encoder: Encoder,
    pending: Vec<f32>,
    /// Capture time of pending[0], Unix microseconds.
    pending_at: u64,
    group_start: Option<u64>,
    new_group: bool,
}

/// An audio frame and whether it starts a new group.
pub struct AudioOut {
    pub new_group: bool,
    pub frame: crate::frame::Frame,
}

impl AudioFramer {
    pub fn new(bitrate: u32) -> Result<AudioFramer, OpusError> {
        Ok(AudioFramer {
            encoder: Encoder::new(bitrate)?,
            pending: Vec::with_capacity(FRAME_SAMPLES * 2),
            pending_at: 0,
            group_start: None,
            new_group: true,
        })
    }

    /// Starts a new group at the next packet (someone subscribed).
    pub fn start_group(&mut self) {
        self.new_group = true;
    }

    /// Adds 48 kHz mono samples whose first was captured at `at`
    /// (Unix microseconds). Silence while muted keeps the track going.
    pub fn push(&mut self, samples: &[f32], at: u64) -> Result<Vec<AudioOut>, OpusError> {
        if self.pending.is_empty() {
            self.pending_at = at;
        }
        self.pending.extend_from_slice(samples);
        let mut out = Vec::new();
        while self.pending.len() >= FRAME_SAMPLES {
            let packet = self.encoder.encode(&self.pending[..FRAME_SAMPLES])?;
            let timestamp = self.pending_at;
            self.pending.drain(..FRAME_SAMPLES);
            self.pending_at += (FRAME_SAMPLES as u64 * 1_000_000) / u64::from(SAMPLE_RATE);
            let first = self.new_group
                || self
                    .group_start
                    .is_none_or(|start| timestamp.saturating_sub(start) >= crate::frame::AUDIO_GROUP_MICROS);
            if first {
                self.new_group = false;
                self.group_start = Some(timestamp);
            }
            out.push(AudioOut {
                new_group: first,
                frame: crate::frame::Frame {
                    keyframe: true,
                    timestamp,
                    config: first.then(|| crate::frame::Config::opus(SAMPLE_RATE, 1)),
                    data: packet,
                },
            });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(n: usize, start: usize) -> Vec<f32> {
        (start..start + n)
            .map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / SAMPLE_RATE as f32).sin() * 0.5)
            .collect()
    }

    #[test]
    fn opus_round_trip_keeps_the_tone() {
        let mut enc = Encoder::new(64_000).unwrap();
        let mut dec = Decoder::new().unwrap();
        let mut energy = 0.0;
        for i in 0..10 {
            let packet = enc.encode(&tone(FRAME_SAMPLES, i * FRAME_SAMPLES)).unwrap();
            let out = dec.decode(&packet).unwrap();
            assert_eq!(out.len(), FRAME_SAMPLES);
            if i > 3 {
                energy += out.iter().map(|s| s * s).sum::<f32>() / out.len() as f32;
            }
        }
        // A 0.5 sine has mean power 0.125.
        let mean = energy / 6.0;
        assert!((0.08..0.17).contains(&mean), "power {mean}");
        assert_eq!(dec.conceal().len(), FRAME_SAMPLES);
    }

    #[test]
    fn framer_groups_like_audio_js() {
        let mut framer = AudioFramer::new(64_000).unwrap();
        let start = 1_000_000_000u64;
        let mut frames = Vec::new();
        // 2.5 s in uneven blocks.
        let mut done = 0;
        while done < SAMPLE_RATE as usize * 5 / 2 {
            let n = 441;
            let at = start + (done as u64 * 1_000_000) / u64::from(SAMPLE_RATE);
            frames.extend(framer.push(&tone(n, done), at).unwrap());
            done += n;
        }
        assert_eq!(frames.len(), done / FRAME_SAMPLES);
        let starts: Vec<usize> = frames
            .iter()
            .enumerate()
            .filter(|(_, f)| f.new_group)
            .map(|(i, _)| i)
            .collect();
        assert_eq!(starts, vec![0, 50, 100]);
        for f in &frames {
            assert!(f.frame.keyframe);
            assert_eq!(f.frame.config.is_some(), f.new_group);
        }
        assert_eq!(frames[1].frame.timestamp - frames[0].frame.timestamp, 20_000);
        framer.start_group();
        let more = framer.push(&tone(FRAME_SAMPLES, done), 0).unwrap();
        assert!(more[0].new_group);
    }
}
