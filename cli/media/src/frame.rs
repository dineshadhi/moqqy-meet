//! moqqy's browser media format (web/src/media.js and audio.js), so a
//! terminal and a browser in one call can play each other's tracks.
//!
//! Each object is one encoded frame with a small header:
//!
//! ```text
//! flags (u8)   bit 0: keyframe, bit 1: a config follows
//! timestamp    varint, microseconds since the Unix epoch at capture
//! [config]     varint length + UTF-8 JSON
//! frame        the rest: the encoded frame
//! ```
//!
//! A video group is one group of pictures and starts with a keyframe that
//! carries `{ codec, width, height }`. An audio group starts every second
//! (and when someone subscribes); every Opus packet is a keyframe and the
//! first of each group carries `{ codec, sampleRate, numberOfChannels }`.

use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

pub const FLAG_KEY: u8 = 0x01;
pub const FLAG_CONFIG: u8 = 0x02;
/// The longest config a reader accepts, as in media.js.
pub const MAX_CONFIG: usize = 4096;

/// The track names of web/src/meet.
pub const VIDEO_TRACK: &str = "video";
pub const AUDIO_TRACK: &str = "audio";
pub const SCREEN_TRACK: &str = "screen";
/// Audio goes ahead of video: a lower number is sent first (audio.js).
pub const AUDIO_PRIORITY: u8 = 64;
pub const VIDEO_PRIORITY: u8 = 128;
/// A new audio group every second, as audio.js starts them.
pub const AUDIO_GROUP_MICROS: u64 = 1_000_000;

/// The decoder config a keyframe carries. Video has width and height; audio
/// has sample rate and channels (and sometimes a base64 description).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    pub codec: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample_rate: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number_of_channels: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

impl Config {
    pub fn video(codec: &str, width: u32, height: u32) -> Config {
        Config {
            codec: codec.into(),
            width: Some(width),
            height: Some(height),
            ..Config::default()
        }
    }

    pub fn opus(sample_rate: u32, channels: u32) -> Config {
        Config {
            codec: "opus".into(),
            sample_rate: Some(sample_rate),
            number_of_channels: Some(channels),
            ..Config::default()
        }
    }
}

/// One frame as carried in an object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub keyframe: bool,
    /// Capture time, microseconds since the Unix epoch on the sender's clock.
    pub timestamp: u64,
    pub config: Option<Config>,
    pub data: Vec<u8>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum FrameError {
    #[error("the object is too short")]
    Short,
    #[error("the frame's config is not valid: {0}")]
    Config(String),
}

impl Frame {
    /// The object payload, byte for byte what media.js's packFrame makes.
    pub fn pack(&self) -> Vec<u8> {
        let config = self
            .config
            .as_ref()
            .map(|c| serde_json::to_vec(c).expect("a config always serializes"));
        let mut out = Vec::with_capacity(self.data.len() + 16 + config.as_ref().map_or(0, Vec::len));
        out.push((if self.keyframe { FLAG_KEY } else { 0 }) | (if config.is_some() { FLAG_CONFIG } else { 0 }));
        put_varint(&mut out, self.timestamp);
        if let Some(config) = config {
            put_varint(&mut out, config.len() as u64);
            out.extend_from_slice(&config);
        }
        out.extend_from_slice(&self.data);
        out
    }

    /// Reads a payload made by [`Frame::pack`] or media.js's packFrame.
    pub fn unpack(mut bytes: &[u8]) -> Result<Frame, FrameError> {
        if bytes.is_empty() {
            return Err(FrameError::Short);
        }
        let flags = bytes[0];
        bytes = &bytes[1..];
        let timestamp = get_varint(&mut bytes)?;
        let config = if flags & FLAG_CONFIG != 0 {
            let len = get_varint(&mut bytes)? as usize;
            if len > MAX_CONFIG {
                return Err(FrameError::Config("longer than 4096 bytes".into()));
            }
            if bytes.len() < len {
                return Err(FrameError::Short);
            }
            let (json, rest) = bytes.split_at(len);
            bytes = rest;
            Some(serde_json::from_slice(json).map_err(|e| FrameError::Config(e.to_string()))?)
        } else {
            None
        };
        Ok(Frame {
            keyframe: flags & FLAG_KEY != 0,
            timestamp,
            config,
            data: bytes.to_vec(),
        })
    }
}

/// A MoQ draft-18 varint: the first byte's leading ones give the length
/// (0xxxxxxx one byte, 10xxxxxx two, ... 11111110 eight, 11111111 nine).
pub fn put_varint(out: &mut Vec<u8>, v: u64) {
    let len = match v {
        0..0x80 => 1,
        0x80..0x4000 => 2,
        0x4000..0x20_0000 => 3,
        0x20_0000..0x1000_0000 => 4,
        0x1000_0000..0x8_0000_0000 => 5,
        0x8_0000_0000..0x400_0000_0000 => 6,
        0x400_0000_0000..0x2_0000_0000_0000 => 7,
        0x2_0000_0000_0000..0x100_0000_0000_0000 => 8,
        _ => 9,
    };
    match len {
        1 => out.push(v as u8),
        9 => {
            out.push(0xff);
            out.extend_from_slice(&v.to_be_bytes());
        }
        n => {
            let prefix = !(0xffu8 >> (n - 1));
            let top = if n == 8 { 0 } else { (v >> ((n - 1) * 8)) as u8 };
            out.push(prefix | top);
            out.extend_from_slice(&v.to_be_bytes()[8 - (n - 1)..]);
        }
    }
}

/// Reads a varint written by [`put_varint`].
pub fn get_varint(bytes: &mut &[u8]) -> Result<u64, FrameError> {
    let first = *bytes.first().ok_or(FrameError::Short)?;
    let len = (first.leading_ones() as usize + 1).min(9);
    if bytes.len() < len {
        return Err(FrameError::Short);
    }
    let mut v = match len {
        8 | 9 => 0,
        n => u64::from(first & (0xff >> n)),
    };
    for &b in &bytes[1..len] {
        v = (v << 8) | u64::from(b);
    }
    *bytes = &bytes[len..];
    Ok(v)
}

/// Microseconds since the Unix epoch, as media.js's nowMicros.
pub fn now_micros() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0)
}

/// Which decoder a codec string needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoCodec {
    Vp8,
    Vp9,
    H264,
}

impl VideoCodec {
    pub fn from_codec_string(codec: &str) -> Option<VideoCodec> {
        if codec == "vp8" {
            Some(VideoCodec::Vp8)
        } else if codec.starts_with("vp09") || codec == "vp9" {
            Some(VideoCodec::Vp9)
        } else if codec.starts_with("avc1") || codec.starts_with("avc3") {
            Some(VideoCodec::H264)
        } else {
            None
        }
    }

    /// The everyday name, as media.js's codecName.
    pub fn name(self) -> &'static str {
        match self {
            VideoCodec::Vp8 => "VP8",
            VideoCodec::Vp9 => "VP9",
            VideoCodec::H264 => "H.264",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_with_and_without_config() {
        let key = Frame {
            keyframe: true,
            timestamp: 1_765_880_000_123_456,
            config: Some(Config::video("vp8", 640, 360)),
            data: vec![1, 2, 3],
        };
        assert_eq!(Frame::unpack(&key.pack()).unwrap(), key);
        let delta = Frame {
            keyframe: false,
            timestamp: 5,
            config: None,
            data: vec![9; 100],
        };
        assert_eq!(Frame::unpack(&delta.pack()).unwrap(), delta);
    }

    /// Made by web/src/media.js's packFrame (node, Dec 2026).
    const BROWSER_VECTORS: [(&str, &str); 3] = [
        (
            "vp8 keyframe",
            "03fe06460efa1f9240287b22636f646563223a22767038222c227769647468223a3634302c22686569676874223a3336307d010203",
        ),
        (
            "opus first packet",
            "03fe06460efa1f9240387b22636f646563223a226f707573222c2273616d706c6552617465223a34383030302c226e756d6265724f664368616e6e656c73223a317dfcff",
        ),
        ("delta frame", "004d09"),
    ];

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn matches_the_browser_byte_for_byte() {
        let frames = [
            Frame {
                keyframe: true,
                timestamp: 1_765_880_000_123_456,
                config: Some(Config::video("vp8", 640, 360)),
                data: vec![1, 2, 3],
            },
            Frame {
                keyframe: true,
                timestamp: 1_765_880_000_123_456,
                config: Some(Config::opus(48000, 1)),
                data: vec![0xfc, 0xff],
            },
            Frame {
                keyframe: false,
                timestamp: 77,
                config: None,
                data: vec![9],
            },
        ];
        for ((what, bytes), frame) in BROWSER_VECTORS.iter().zip(&frames) {
            assert_eq!(frame.pack(), hex(bytes), "{what}");
            assert_eq!(&Frame::unpack(&hex(bytes)).unwrap(), frame, "{what}");
        }
    }

    #[test]
    fn config_json_uses_the_browser_field_names() {
        let json = serde_json::to_string(&Config::opus(48000, 1)).unwrap();
        assert_eq!(json, r#"{"codec":"opus","sampleRate":48000,"numberOfChannels":1}"#);
        let json = serde_json::to_string(&Config::video("vp8", 640, 360)).unwrap();
        assert_eq!(json, r#"{"codec":"vp8","width":640,"height":360}"#);
    }

    #[test]
    fn short_and_bad_payloads_are_errors() {
        assert_eq!(Frame::unpack(&[]), Err(FrameError::Short));
        assert_eq!(Frame::unpack(&[FLAG_CONFIG, 1, 10, b'{']), Err(FrameError::Short));
        assert!(matches!(
            Frame::unpack(&[FLAG_CONFIG, 1, 1, b'{']),
            Err(FrameError::Config(_))
        ));
    }

    #[test]
    fn varints_match_the_spec_lengths() {
        for (v, len) in [
            (0u64, 1),
            (127, 1),
            (128, 2),
            (16383, 2),
            (16384, 3),
            (1_765_880_000_123_456, 8),
            (u64::MAX, 9),
        ] {
            let mut out = Vec::new();
            put_varint(&mut out, v);
            assert_eq!(out.len(), len, "{v}");
            let mut slice = &out[..];
            assert_eq!(get_varint(&mut slice).unwrap(), v);
            assert!(slice.is_empty());
        }
    }

    #[test]
    fn codec_strings() {
        assert_eq!(VideoCodec::from_codec_string("vp8"), Some(VideoCodec::Vp8));
        assert_eq!(VideoCodec::from_codec_string("avc1.42E01F"), Some(VideoCodec::H264));
        assert_eq!(VideoCodec::from_codec_string("vp09.00.10.08"), Some(VideoCodec::Vp9));
        assert_eq!(VideoCodec::from_codec_string("av01.0.04M.08"), None);
    }
}
