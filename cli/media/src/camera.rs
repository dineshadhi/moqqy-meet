//! Cameras: the real ones (V4L2 on Linux, AVFoundation on macOS) and a
//! test picture, each giving I420 pictures with their capture time on a
//! thread of its own.

use crate::frame::now_micros;
use crate::image::I420;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// The rate a call asks cameras for; most give it or close to it.
pub const WANT_FPS: u32 = 30;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CameraInfo {
    /// What to pass to [`Camera::open`].
    pub id: String,
    pub name: String,
}

/// The test camera's id: a moving test picture, for trying a call without
/// a camera and for tests.
pub const TEST_CAMERA: &str = "test";

#[derive(Debug, thiserror::Error)]
pub enum CameraError {
    #[error("no camera called {0}")]
    NotFound(String),
    #[error("not allowed to use the camera: {0}")]
    Denied(String),
    #[error("the camera could not start: {0}")]
    Failed(String),
}

/// Every camera, real ones first, then the test picture.
pub fn cameras() -> Vec<CameraInfo> {
    let mut out = real::list();
    out.push(CameraInfo {
        id: TEST_CAMERA.into(),
        name: "Test picture".into(),
    });
    out
}

/// A camera that is running. Pictures go to the callback given to
/// [`Camera::open`] until it is dropped.
pub struct Camera {
    name: String,
    size: (u32, u32),
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

pub type OnFrame = Box<dyn FnMut(I420, u64) + Send>;

impl Camera {
    /// Starts a camera by id, asking for the size closest to `want` (width,
    /// height) that it offers. `on_frame` gets each picture and its capture
    /// time (Unix microseconds) on the camera's thread.
    pub fn open(id: &str, want: (u32, u32), on_frame: OnFrame) -> Result<Camera, CameraError> {
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let flag = stop.clone();
        let id_owned = id.to_string();
        let thread = std::thread::Builder::new()
            .name("camera".into())
            .spawn(move || {
                if id_owned == TEST_CAMERA {
                    test_picture(want, flag, ready_tx, on_frame);
                } else {
                    real::run(&id_owned, want, flag, ready_tx, on_frame);
                }
            })
            .map_err(|e| CameraError::Failed(e.to_string()))?;
        match ready_rx.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok((name, size))) => Ok(Camera {
                name,
                size,
                stop,
                thread: Some(thread),
            }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => {
                stop.store(true, Ordering::Relaxed);
                Err(CameraError::Failed("the camera did not start within 10 seconds".into()))
            }
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// The picture size the camera gives.
    pub fn size(&self) -> (u32, u32) {
        self.size
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            // A camera thread blocked on a device read wakes at its next
            // frame; do not hold the caller up for long.
            let deadline = Instant::now() + Duration::from_millis(500);
            while !t.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            if t.is_finished() {
                let _ = t.join();
            }
        }
    }
}

type Ready = std::sync::mpsc::Sender<Result<(String, (u32, u32)), CameraError>>;

/// The test picture, at the size asked for: colour bars with a bar that
/// moves, at 15 frames a second, so a viewer can see it is live.
fn test_picture(want: (u32, u32), stop: Arc<AtomicBool>, ready: Ready, mut on_frame: OnFrame) {
    let (w, h) = (want.0.clamp(64, 1920) & !1, want.1.clamp(36, 1080) & !1);
    let _ = ready.send(Ok(("Test picture".into(), (w, h))));
    let bars: [[u8; 3]; 7] = [
        [235, 235, 235],
        [235, 235, 16],
        [16, 235, 235],
        [16, 235, 16],
        [235, 16, 235],
        [235, 16, 16],
        [16, 16, 235],
    ];
    let mut rgb = vec![0u8; (w * h * 3) as usize];
    let start = Instant::now();
    let mut n = 0u64;
    while !stop.load(Ordering::Relaxed) {
        let shift = (n * 6 * u64::from(w) / 640 % u64::from(w)) as u32;
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 3) as usize;
                let colour = if y > h * 3 / 4 {
                    let on = (x + w - shift) % w < w / 16;
                    if on {
                        [235, 235, 235]
                    } else {
                        [16, 16, 16]
                    }
                } else {
                    bars[(x * 7 / w) as usize]
                };
                rgb[i..i + 3].copy_from_slice(&colour);
            }
        }
        on_frame(I420::from_rgb_like(w, h, &rgb, 3, false), now_micros());
        n += 1;
        let next = start + Duration::from_millis(n * 1000 / 15);
        if let Some(wait) = next.checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        }
    }
}

#[cfg(not(all(feature = "devices", any(target_os = "linux", target_os = "macos"))))]
mod real {
    use super::*;

    pub fn list() -> Vec<CameraInfo> {
        Vec::new()
    }

    pub fn run(id: &str, _want: (u32, u32), _stop: Arc<AtomicBool>, ready: Ready, _on_frame: OnFrame) {
        let _ = ready.send(Err(CameraError::NotFound(format!(
            "{id} (this build has only the test picture)"
        ))));
    }
}

#[cfg(all(feature = "devices", target_os = "linux"))]
mod real {
    use super::*;
    use linuxvideo::format::{PixFormat, PixelFormat};
    use linuxvideo::{BufType, CapabilityFlags, Device};

    const NV12: PixelFormat = PixelFormat::from_fourcc(*b"NV12");
    const YU12: PixelFormat = PixelFormat::from_fourcc(*b"YU12");
    /// Formats in the order a call prefers them: cheap to convert first.
    const PREFERRED: [PixelFormat; 7] = [
        PixelFormat::YUYV,
        NV12,
        YU12,
        PixelFormat::MJPG,
        PixelFormat::JPEG,
        PixelFormat::RGB3,
        PixelFormat::BGR3,
    ];

    pub fn list() -> Vec<CameraInfo> {
        let Ok(devices) = linuxvideo::list() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for device in devices.flatten() {
            let Ok(caps) = device.capabilities() else { continue };
            if !caps.device_capabilities().contains(CapabilityFlags::VIDEO_CAPTURE) {
                continue;
            }
            let Ok(path) = device.path() else { continue };
            out.push(CameraInfo {
                id: path.display().to_string(),
                name: caps.card().to_string(),
            });
        }
        out
    }

    pub fn run(id: &str, want: (u32, u32), stop: Arc<AtomicBool>, ready: Ready, mut on_frame: OnFrame) {
        let device = match Device::open(id) {
            Ok(d) => d,
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                let _ = ready.send(Err(CameraError::Denied(format!(
                    "{id} cannot be opened; add yourself to the video group (sudo usermod -aG video $USER) and log in again"
                ))));
                return;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let _ = ready.send(Err(CameraError::NotFound(id.into())));
                return;
            }
            Err(e) => {
                let _ = ready.send(Err(CameraError::Failed(format!("{id}: {e}"))));
                return;
            }
        };
        let name = device
            .capabilities()
            .map(|c| c.card().to_string())
            .unwrap_or_else(|_| id.to_string());
        let formats: Vec<PixelFormat> = device
            .formats(BufType::VIDEO_CAPTURE)
            .filter_map(|f| f.ok().map(|f| f.pixel_format()))
            .collect();
        // Above 640 wide, webcams give uncompressed pictures only slowly over
        // USB, so take their JPEGs first.
        let order: Vec<PixelFormat> = if want.0 > 640 {
            let jpeg = [PixelFormat::MJPG, PixelFormat::JPEG];
            jpeg.into_iter()
                .chain(PREFERRED.into_iter().filter(|f| !jpeg.contains(f)))
                .collect()
        } else {
            PREFERRED.to_vec()
        };
        let Some(format) = order.into_iter().find(|f| formats.contains(f)) else {
            let _ = ready.send(Err(CameraError::Failed(format!(
                "{name} gives no picture format this app reads ({formats:?})"
            ))));
            return;
        };
        let capture = match device.video_capture(PixFormat::new(want.0, want.1, format)) {
            Ok(c) => c,
            Err(e) => {
                let _ = ready.send(Err(CameraError::Failed(format!("{name}: {e}"))));
                return;
            }
        };
        let _ = capture.set_frame_interval(linuxvideo::Fract::new(1, WANT_FPS));
        let (w, h, stride, pixel) = {
            let f = capture.format();
            (f.width(), f.height(), f.bytes_per_line() as usize, f.pixel_format())
        };
        let mut stream = match capture.into_stream() {
            Ok(s) => s,
            Err(e) => {
                let _ = ready.send(Err(CameraError::Failed(format!("{name}: {e}"))));
                return;
            }
        };
        let _ = ready.send(Ok((name, (w & !1, h & !1))));
        while !stop.load(Ordering::Relaxed) {
            let result = stream.dequeue(|buf| {
                if buf.is_error() {
                    return Ok(None);
                }
                let at = now_micros();
                let data: &[u8] = &buf;
                Ok(convert(pixel, w, h, stride, data).map(|p| (p, at)))
            });
            match result {
                Ok(Some((picture, at))) => on_frame(picture, at),
                Ok(None) => {}
                Err(_) => break,
            }
        }
    }

    fn convert(pixel: PixelFormat, w: u32, h: u32, stride: usize, data: &[u8]) -> Option<I420> {
        let stride = if stride == 0 { w as usize } else { stride };
        match pixel {
            p if p == PixelFormat::YUYV => {
                (data.len() >= stride * h as usize).then(|| I420::from_yuyv(w, h, data, stride))
            }
            p if p == NV12 => {
                let y_len = stride * h as usize;
                (data.len() >= y_len * 3 / 2)
                    .then(|| I420::from_nv12(w, h, &data[..y_len], stride, &data[y_len..], stride))
            }
            p if p == YU12 => {
                let y_len = stride * h as usize;
                let c_len = (stride / 2) * (h as usize / 2);
                (data.len() >= y_len + 2 * c_len).then(|| {
                    I420::from_planes(
                        w,
                        h,
                        &data[..y_len],
                        stride,
                        &data[y_len..y_len + c_len],
                        stride / 2,
                        &data[y_len + c_len..],
                        stride / 2,
                    )
                })
            }
            p if p == PixelFormat::MJPG || p == PixelFormat::JPEG => I420::from_jpeg(data).ok(),
            p if p == PixelFormat::RGB3 => {
                (data.len() >= (w * h * 3) as usize).then(|| I420::from_rgb_like(w, h, data, 3, false))
            }
            p if p == PixelFormat::BGR3 => {
                (data.len() >= (w * h * 3) as usize).then(|| I420::from_rgb_like(w, h, data, 3, true))
            }
            _ => None,
        }
    }
}

#[cfg(all(feature = "devices", target_os = "macos"))]
mod real {
    use super::*;
    use nokhwa::pixel_format::RgbFormat;
    use nokhwa::utils::{
        ApiBackend, CameraFormat, CameraIndex, FrameFormat, RequestedFormat, RequestedFormatType, Resolution,
    };

    pub fn list() -> Vec<CameraInfo> {
        nokhwa::query(ApiBackend::AVFoundation)
            .unwrap_or_default()
            .into_iter()
            .map(|c| CameraInfo {
                id: c.index().to_string(),
                name: c.human_name(),
            })
            .collect()
    }

    fn index(id: &str) -> CameraIndex {
        match id.parse::<u32>() {
            Ok(n) => CameraIndex::Index(n),
            Err(_) => CameraIndex::String(id.to_string()),
        }
    }

    pub fn run(id: &str, want: (u32, u32), stop: Arc<AtomicBool>, ready: Ready, mut on_frame: OnFrame) {
        if !crate::permissions::status(crate::permissions::Kind::Camera).is_granted() {
            let _ = ready.send(Err(CameraError::Denied(crate::permissions::settings_hint(
                crate::permissions::Kind::Camera,
            ))));
            return;
        }
        let want = CameraFormat::new(Resolution::new(want.0, want.1), FrameFormat::NV12, WANT_FPS);
        let camera = nokhwa::Camera::new(
            index(id),
            RequestedFormat::new::<RgbFormat>(RequestedFormatType::Closest(want)),
        )
        .or_else(|_| nokhwa::Camera::new(index(id), RequestedFormat::new::<RgbFormat>(RequestedFormatType::None)));
        let mut camera = match camera {
            Ok(c) => c,
            Err(e) => {
                let _ = ready.send(Err(CameraError::Failed(e.to_string())));
                return;
            }
        };
        if let Err(e) = camera.open_stream() {
            let _ = ready.send(Err(CameraError::Failed(e.to_string())));
            return;
        }
        let name = camera.info().human_name();
        let res = camera.camera_format().resolution();
        let _ = ready.send(Ok((name, (res.width() & !1, res.height() & !1))));
        while !stop.load(Ordering::Relaxed) {
            let Ok(buf) = camera.frame() else {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            };
            let at = now_micros();
            let r = buf.resolution();
            let (w, h) = (r.width(), r.height());
            let data = buf.buffer();
            let picture = match buf.source_frame_format() {
                FrameFormat::YUYV if data.len() >= (w * h * 2) as usize => {
                    Some(I420::from_yuyv(w, h, data, w as usize * 2))
                }
                FrameFormat::NV12 if data.len() >= (w * h * 3 / 2) as usize => {
                    let y_len = (w * h) as usize;
                    Some(I420::from_nv12(
                        w,
                        h,
                        &data[..y_len],
                        w as usize,
                        &data[y_len..],
                        w as usize,
                    ))
                }
                FrameFormat::MJPEG => I420::from_jpeg(data).ok(),
                FrameFormat::RAWRGB if data.len() >= (w * h * 3) as usize => {
                    Some(I420::from_rgb_like(w, h, data, 3, false))
                }
                FrameFormat::RAWBGR if data.len() >= (w * h * 3) as usize => {
                    Some(I420::from_rgb_like(w, h, data, 3, true))
                }
                FrameFormat::GRAY if data.len() >= (w * h) as usize => {
                    let mut p = I420::black(w, h);
                    for row in 0..p.height as usize {
                        let width = p.width as usize;
                        p.y[row * width..row * width + width]
                            .copy_from_slice(&data[row * w as usize..row * w as usize + width]);
                    }
                    Some(p)
                }
                _ => None,
            };
            if let Some(p) = picture {
                on_frame(p, at);
            }
        }
        let _ = camera.stop_stream();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn test_picture_runs_until_dropped() {
        let got = Arc::new(Mutex::new(Vec::new()));
        let sink = got.clone();
        let camera = Camera::open(
            TEST_CAMERA,
            (640, 360),
            Box::new(move |p: I420, at: u64| sink.lock().unwrap().push((p.width, p.height, at))),
        )
        .unwrap();
        assert_eq!(camera.size(), (640, 360));
        std::thread::sleep(Duration::from_millis(250));
        drop(camera);
        let frames = got.lock().unwrap().len();
        assert!(frames >= 2, "{frames} frames");
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(got.lock().unwrap().len(), frames, "frames after drop");
        assert!(cameras().iter().any(|c| c.id == TEST_CAMERA));
    }
}
