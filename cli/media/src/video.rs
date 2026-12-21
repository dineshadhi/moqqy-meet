//! Decoding whatever video codec a sender chose, and the VP8 encoder side
//! of a camera track.

use crate::frame::{Config, Frame, VideoCodec};
use crate::image::I420;
use crate::vpx::{Vp8Encoder, VpxDecoder};
use openh264::formats::YUVSource;

#[derive(Debug, thiserror::Error)]
pub enum DecodeError {
    #[error("{0} video cannot be played here")]
    Unsupported(String),
    #[error("{0}")]
    Codec(String),
}

enum Inner {
    Vpx(VpxDecoder),
    H264(Box<openh264::decoder::Decoder>),
}

/// Decodes one sender's video. Make it at a keyframe's config; make a new
/// one when the codec changes.
pub struct VideoDecoder {
    codec: VideoCodec,
    inner: Inner,
}

impl VideoDecoder {
    pub fn new(config: &Config) -> Result<VideoDecoder, DecodeError> {
        let codec = VideoCodec::from_codec_string(&config.codec)
            .ok_or_else(|| DecodeError::Unsupported(config.codec.clone()))?;
        let inner = match codec {
            VideoCodec::Vp8 => Inner::Vpx(VpxDecoder::new(false).map_err(|e| DecodeError::Codec(e.0))?),
            VideoCodec::Vp9 => Inner::Vpx(VpxDecoder::new(true).map_err(|e| DecodeError::Codec(e.0))?),
            VideoCodec::H264 => Inner::H264(Box::new(
                openh264::decoder::Decoder::new().map_err(|e| DecodeError::Codec(e.to_string()))?,
            )),
        };
        Ok(VideoDecoder { codec, inner })
    }

    pub fn codec(&self) -> VideoCodec {
        self.codec
    }

    /// Decodes a frame's data (Annex B for H.264). Gives the latest
    /// picture it completes, if any.
    pub fn decode(&mut self, data: &[u8]) -> Result<Option<I420>, DecodeError> {
        match &mut self.inner {
            Inner::Vpx(d) => Ok(d.decode(data).map_err(|e| DecodeError::Codec(e.0))?.pop()),
            Inner::H264(d) => {
                let Some(yuv) = d.decode(data).map_err(|e| DecodeError::Codec(e.to_string()))? else {
                    return Ok(None);
                };
                let (w, h) = yuv.dimensions();
                let (ys, us, vs) = yuv.strides();
                Ok(Some(I420::from_planes(
                    w as u32,
                    h as u32,
                    yuv.y(),
                    ys,
                    yuv.u(),
                    us,
                    yuv.v(),
                    vs,
                )))
            }
        }
    }
}

/// The VP8 codec string a config carries.
pub const VP8: &str = "vp8";

/// Encodes a camera into the frames of a video track: every keyframe
/// starts a group and carries `{ codec, width, height }`.
pub struct VideoEncoder {
    encoder: Vp8Encoder,
    fps: u32,
}

impl VideoEncoder {
    pub fn new(width: u32, height: u32, fps: u32, bitrate: u32, keyframe_ms: u32) -> Result<VideoEncoder, DecodeError> {
        let key_interval = (fps * keyframe_ms / 1000).max(1);
        Ok(VideoEncoder {
            encoder: Vp8Encoder::new(width, height, fps, bitrate, key_interval).map_err(|e| DecodeError::Codec(e.0))?,
            fps,
        })
    }

    pub fn size(&self) -> (u32, u32) {
        self.encoder.size()
    }

    /// Encodes a picture captured at `timestamp` (Unix microseconds),
    /// scaled to the encoder's size if needed.
    pub fn encode(&mut self, picture: &I420, timestamp: u64, force_key: bool) -> Result<Vec<Frame>, DecodeError> {
        let (w, h) = self.encoder.size();
        let scaled;
        let picture = if (picture.width, picture.height) == (w, h) {
            picture
        } else {
            scaled = picture.scale(w, h);
            &scaled
        };
        let packets = self
            .encoder
            .encode(
                picture,
                timestamp as i64,
                1_000_000 / u64::from(self.fps.max(1)),
                force_key,
            )
            .map_err(|e| DecodeError::Codec(e.0))?;
        Ok(packets
            .into_iter()
            .map(|p| Frame {
                keyframe: p.keyframe,
                timestamp: p.pts as u64,
                config: p.keyframe.then(|| Config::video(VP8, w, h)),
                data: p.data,
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn moving_picture(n: u32) -> I420 {
        let mut p = I420::black(320, 180);
        for y in 0..180 {
            for x in 0..320 {
                p.y[(y * 320 + x) as usize] = ((x + y + n * 4) % 220 + 16) as u8;
            }
        }
        p
    }

    #[test]
    fn vp8_round_trip() {
        let mut enc = VideoEncoder::new(320, 180, 30, 400_000, 2000).unwrap();
        let mut dec: Option<VideoDecoder> = None;
        let mut decoded = 0;
        for n in 0..20 {
            for frame in enc
                .encode(&moving_picture(n), 1_000_000 + u64::from(n) * 33_333, n == 0)
                .unwrap()
            {
                // Through the object format and back, as the relay carries it.
                let frame = Frame::unpack(&frame.pack()).unwrap();
                if let Some(config) = &frame.config {
                    assert_eq!(config.codec, "vp8");
                    assert_eq!((config.width, config.height), (Some(320), Some(180)));
                    dec = Some(VideoDecoder::new(config).unwrap());
                }
                if let Some(pic) = dec.as_mut().unwrap().decode(&frame.data).unwrap() {
                    assert_eq!((pic.width, pic.height), (320, 180));
                    let want = moving_picture(n);
                    let diff: u64 = pic.y.iter().zip(&want.y).map(|(a, b)| u64::from(a.abs_diff(*b))).sum();
                    assert!(diff / (320 * 180) < 12, "picture {n} differs by {}", diff / (320 * 180));
                    decoded += 1;
                }
            }
        }
        assert_eq!(decoded, 20);
    }

    #[test]
    fn h264_from_openh264_decodes() {
        // OpenH264's own encoder stands in for a browser sending H.264.
        let mut enc = openh264::encoder::Encoder::new().unwrap();
        let pic = moving_picture(0);
        let src = openh264::formats::YUVSlices::new((&pic.y, &pic.u, &pic.v), (320, 180), (320, 160, 160));
        let stream = enc.encode(&src).unwrap().to_vec();
        let mut dec = VideoDecoder::new(&Config::video("avc1.42E01F", 320, 180)).unwrap();
        let out = dec.decode(&stream).unwrap().expect("a picture");
        assert_eq!((out.width, out.height), (320, 180));
    }

    #[test]
    fn unknown_codecs_are_refused() {
        assert!(matches!(
            VideoDecoder::new(&Config::video("av01.0.04M.08", 2, 2)),
            Err(DecodeError::Unsupported(_))
        ));
    }
}
