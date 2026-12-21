//! libvpx through src/shim/vpx_shim.c: a realtime VP8 encoder and a VP8 or
//! VP9 decoder.

use crate::image::I420;
use std::ffi::{c_char, c_int, c_ulong, c_void, CStr};
use std::ptr::NonNull;

extern "C" {
    fn mq_vp8_enc_new(
        width: c_int,
        height: c_int,
        fps: c_int,
        bitrate: c_int,
        threads: c_int,
        key_interval: c_int,
        err: *mut c_char,
        err_len: usize,
    ) -> *mut c_void;
    #[allow(clippy::too_many_arguments)]
    fn mq_vp8_enc_encode(
        e: *mut c_void,
        y: *const u8,
        y_stride: c_int,
        u: *const u8,
        u_stride: c_int,
        v: *const u8,
        v_stride: c_int,
        pts: i64,
        duration: c_ulong,
        force_key: c_int,
        err: *mut c_char,
        err_len: usize,
    ) -> c_int;
    fn mq_vp8_enc_next(e: *mut c_void, data: *mut *const u8, len: *mut usize, key: *mut c_int, pts: *mut i64) -> c_int;
    fn mq_vp8_enc_set_bitrate(e: *mut c_void, bitrate: c_int) -> c_int;
    fn mq_vp8_enc_free(e: *mut c_void);
    fn mq_vpx_dec_new(vp9: c_int, threads: c_int, err: *mut c_char, err_len: usize) -> *mut c_void;
    fn mq_vpx_dec_decode(d: *mut c_void, data: *const u8, len: usize, err: *mut c_char, err_len: usize) -> c_int;
    fn mq_vpx_dec_next(
        d: *mut c_void,
        width: *mut c_int,
        height: *mut c_int,
        planes: *mut *const u8,
        strides: *mut c_int,
    ) -> c_int;
    fn mq_vpx_dec_free(d: *mut c_void);
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct VpxError(pub String);

fn error(buf: &[c_char; 256]) -> VpxError {
    // SAFETY: the shim writes a NUL-terminated string into the buffer (it
    // starts zeroed, so it is terminated even when nothing was written).
    let text = unsafe { CStr::from_ptr(buf.as_ptr()) };
    VpxError(text.to_string_lossy().into_owned())
}

/// One encoded picture.
#[derive(Clone, Debug)]
pub struct Packet {
    pub keyframe: bool,
    pub data: Vec<u8>,
    /// The `pts` passed to encode.
    pub pts: i64,
}

/// A realtime VP8 encoder for one picture size.
pub struct Vp8Encoder {
    raw: NonNull<c_void>,
    width: u32,
    height: u32,
}

// SAFETY: the encoder's state is only reached through &mut self.
unsafe impl Send for Vp8Encoder {}

impl Vp8Encoder {
    /// `bitrate` in bits per second; a keyframe at least every
    /// `key_interval` pictures.
    pub fn new(width: u32, height: u32, fps: u32, bitrate: u32, key_interval: u32) -> Result<Vp8Encoder, VpxError> {
        let mut err = [0 as c_char; 256];
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(4)) as c_int;
        // SAFETY: plain values in, and an error buffer of the length given.
        let raw = unsafe {
            mq_vp8_enc_new(
                width as c_int,
                height as c_int,
                fps as c_int,
                (bitrate / 1000).max(50) as c_int,
                threads,
                key_interval as c_int,
                err.as_mut_ptr(),
                err.len(),
            )
        };
        let raw = NonNull::new(raw).ok_or_else(|| error(&err))?;
        Ok(Vp8Encoder { raw, width, height })
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn set_bitrate(&mut self, bitrate: u32) {
        // SAFETY: a live encoder.
        unsafe { mq_vp8_enc_set_bitrate(self.raw.as_ptr(), (bitrate / 1000).max(50) as c_int) };
    }

    /// Encodes a picture of the encoder's size. `pts` and `duration` in
    /// microseconds.
    pub fn encode(
        &mut self,
        picture: &I420,
        pts: i64,
        duration: u64,
        force_key: bool,
    ) -> Result<Vec<Packet>, VpxError> {
        if (picture.width, picture.height) != (self.width, self.height) {
            return Err(VpxError(format!(
                "picture is {}x{}, the encoder is {}x{}",
                picture.width, picture.height, self.width, self.height
            )));
        }
        let mut err = [0 as c_char; 256];
        // SAFETY: the planes are packed and as large as the encoder's size
        // needs (I420 keeps them so); libvpx reads them during the call only.
        let r = unsafe {
            mq_vp8_enc_encode(
                self.raw.as_ptr(),
                picture.y.as_ptr(),
                picture.width as c_int,
                picture.u.as_ptr(),
                (picture.width / 2) as c_int,
                picture.v.as_ptr(),
                (picture.width / 2) as c_int,
                pts,
                duration as c_ulong,
                c_int::from(force_key),
                err.as_mut_ptr(),
                err.len(),
            )
        };
        if r != 0 {
            return Err(error(&err));
        }
        let mut packets = Vec::new();
        loop {
            let (mut data, mut len, mut key, mut pts) = (std::ptr::null(), 0usize, 0, 0i64);
            // SAFETY: out-pointers to locals; the data stays valid until the
            // next encode, and is copied right away.
            let more = unsafe { mq_vp8_enc_next(self.raw.as_ptr(), &mut data, &mut len, &mut key, &mut pts) };
            if more != 1 {
                break;
            }
            // SAFETY: libvpx gave `len` bytes at `data`.
            let bytes = unsafe { std::slice::from_raw_parts(data, len) }.to_vec();
            packets.push(Packet {
                keyframe: key != 0,
                data: bytes,
                pts,
            });
        }
        Ok(packets)
    }
}

impl Drop for Vp8Encoder {
    fn drop(&mut self) {
        // SAFETY: made by mq_vp8_enc_new and freed once.
        unsafe { mq_vp8_enc_free(self.raw.as_ptr()) }
    }
}

/// A VP8 or VP9 decoder.
pub struct VpxDecoder {
    raw: NonNull<c_void>,
}

// SAFETY: the decoder's state is only reached through &mut self.
unsafe impl Send for VpxDecoder {}

impl VpxDecoder {
    pub fn new(vp9: bool) -> Result<VpxDecoder, VpxError> {
        let mut err = [0 as c_char; 256];
        // SAFETY: plain values in, and an error buffer of the length given.
        let raw = unsafe { mq_vpx_dec_new(c_int::from(vp9), 2, err.as_mut_ptr(), err.len()) };
        Ok(VpxDecoder {
            raw: NonNull::new(raw).ok_or_else(|| error(&err))?,
        })
    }

    /// Decodes one frame, giving the pictures it completes (one, or none).
    pub fn decode(&mut self, data: &[u8]) -> Result<Vec<I420>, VpxError> {
        let mut err = [0 as c_char; 256];
        // SAFETY: libvpx reads `data` during the call only.
        let r = unsafe {
            mq_vpx_dec_decode(
                self.raw.as_ptr(),
                data.as_ptr(),
                data.len(),
                err.as_mut_ptr(),
                err.len(),
            )
        };
        if r != 0 {
            return Err(error(&err));
        }
        let mut out = Vec::new();
        loop {
            let (mut w, mut h) = (0, 0);
            let mut planes = [std::ptr::null(); 3];
            let mut strides = [0 as c_int; 3];
            // SAFETY: out-pointers to locals of the sizes the shim fills.
            let r = unsafe {
                mq_vpx_dec_next(
                    self.raw.as_ptr(),
                    &mut w,
                    &mut h,
                    planes.as_mut_ptr(),
                    strides.as_mut_ptr(),
                )
            };
            if r == 0 {
                break;
            }
            if r < 0 {
                return Err(VpxError(
                    "the video uses a picture format other than 8-bit 4:2:0".into(),
                ));
            }
            let (w, h) = (w as usize, h as usize);
            let plane = |i: usize, rows: usize| {
                // SAFETY: libvpx's picture has `rows` rows of `stride` bytes
                // in each plane, valid until the next decode.
                unsafe { std::slice::from_raw_parts(planes[i], strides[i] as usize * rows) }
            };
            let (ch, cw) = (h.div_ceil(2), w.div_ceil(2));
            let _ = cw;
            out.push(I420::from_planes(
                w as u32,
                h as u32,
                plane(0, h),
                strides[0] as usize,
                plane(1, ch),
                strides[1] as usize,
                plane(2, ch),
                strides[2] as usize,
            ));
        }
        Ok(out)
    }
}

impl Drop for VpxDecoder {
    fn drop(&mut self) {
        // SAFETY: made by mq_vpx_dec_new and freed once.
        unsafe { mq_vpx_dec_free(self.raw.as_ptr()) }
    }
}
