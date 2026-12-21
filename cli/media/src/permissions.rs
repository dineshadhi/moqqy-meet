//! Asking for the camera and the microphone.
//!
//! On macOS the system keeps the answer per app, and for a command run in
//! a terminal the app is the terminal (Terminal, iTerm2, Ghostty, ...).
//! Asking shows the system's prompt for it; a "no" can only be undone in
//! System Settings. On Linux there is nothing to ask: the camera is a
//! device file that the user's groups allow or not, and sound goes through
//! the sound server.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Camera,
    Microphone,
}

impl Kind {
    pub fn noun(self) -> &'static str {
        match self {
            Kind::Camera => "camera",
            Kind::Microphone => "microphone",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Access {
    /// Allowed.
    Granted,
    /// Not asked yet: asking shows the system prompt.
    NotAsked,
    /// Refused by the user; only the system settings can change it.
    Denied,
    /// Blocked by the system (parental controls, a company profile).
    Restricted,
    /// No such device, or it cannot be opened, with why.
    Unavailable(String),
}

impl Access {
    pub fn is_granted(&self) -> bool {
        matches!(self, Access::Granted)
    }
}

/// Where to turn access back on, in words.
pub fn settings_hint(kind: Kind) -> String {
    if cfg!(target_os = "macos") {
        let pane = match kind {
            Kind::Camera => "Camera",
            Kind::Microphone => "Microphone",
        };
        format!(
            "Open System Settings > Privacy & Security > {pane}, turn on your terminal app, then quit and reopen the terminal."
        )
    } else if cfg!(target_os = "linux") {
        match kind {
            Kind::Camera => "Check that a camera is plugged in (ls /dev/video*) and that you are in the video group: sudo usermod -aG video $USER, then log out and in.".into(),
            Kind::Microphone => "Check that a microphone is plugged in and not muted in your sound settings (or alsamixer), and that you are in the audio group if your system needs it.".into(),
        }
    } else {
        format!("Check your system's {} settings.", kind.noun())
    }
}

/// Whether this program may use the device now. Never prompts.
pub fn status(kind: Kind) -> Access {
    platform::status(kind)
}

/// Asks for access, showing the system prompt where there is one, and
/// waits up to `timeout` for the answer.
pub fn request(kind: Kind, timeout: std::time::Duration) -> Access {
    platform::request(kind, timeout)
}

#[cfg(all(feature = "devices", target_os = "macos"))]
mod platform {
    use super::*;
    use block2::RcBlock;
    use objc2::runtime::Bool;
    use objc2_av_foundation::{
        AVAuthorizationStatus, AVCaptureDevice, AVMediaType, AVMediaTypeAudio, AVMediaTypeVideo,
    };
    use std::sync::mpsc;

    fn media_type(kind: Kind) -> Option<&'static AVMediaType> {
        // SAFETY: AVFoundation's media type constants are static strings.
        unsafe {
            match kind {
                Kind::Camera => AVMediaTypeVideo,
                Kind::Microphone => AVMediaTypeAudio,
            }
        }
    }

    pub fn status(kind: Kind) -> Access {
        let Some(media) = media_type(kind) else {
            return Access::Unavailable("AVFoundation is missing".into());
        };
        // SAFETY: called with one of the two media types it accepts.
        let s = unsafe { AVCaptureDevice::authorizationStatusForMediaType(media) };
        match s {
            AVAuthorizationStatus::Authorized => Access::Granted,
            AVAuthorizationStatus::Denied => Access::Denied,
            AVAuthorizationStatus::Restricted => Access::Restricted,
            _ => Access::NotAsked,
        }
    }

    pub fn request(kind: Kind, timeout: std::time::Duration) -> Access {
        let current = status(kind);
        if current != Access::NotAsked {
            return current;
        }
        let Some(media) = media_type(kind) else {
            return Access::Unavailable("AVFoundation is missing".into());
        };
        let (tx, rx) = mpsc::channel();
        let block = RcBlock::new(move |granted: Bool| {
            let _ = tx.send(granted.as_bool());
        });
        // SAFETY: a valid media type and a block that only sends on a
        // channel; AVFoundation calls it once, on any queue.
        unsafe { AVCaptureDevice::requestAccessForMediaType_completionHandler(media, &block) };
        match rx.recv_timeout(timeout) {
            Ok(true) => Access::Granted,
            Ok(false) => Access::Denied,
            Err(_) => status(kind),
        }
    }
}

#[cfg(not(all(feature = "devices", target_os = "macos")))]
mod platform {
    use super::*;

    pub fn status(kind: Kind) -> Access {
        match kind {
            Kind::Camera => camera_status(),
            Kind::Microphone => microphone_status(),
        }
    }

    pub fn request(kind: Kind, _timeout: std::time::Duration) -> Access {
        status(kind)
    }

    #[cfg(all(feature = "devices", target_os = "linux"))]
    fn camera_status() -> Access {
        let mut seen = 0;
        let mut refused = Vec::new();
        let Ok(dir) = std::fs::read_dir("/dev") else {
            return Access::Unavailable("/dev cannot be read".into());
        };
        let mut paths: Vec<_> = dir
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("video"))
            })
            .collect();
        paths.sort();
        for path in paths {
            seen += 1;
            match std::fs::OpenOptions::new().read(true).write(true).open(&path) {
                Ok(_) => return Access::Granted,
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => refused.push(path.display().to_string()),
                Err(_) => {}
            }
        }
        if !refused.is_empty() {
            Access::Denied
        } else if seen == 0 {
            Access::Unavailable("no camera found (nothing at /dev/video*)".into())
        } else {
            Access::Unavailable("no camera could be opened".into())
        }
    }

    #[cfg(not(all(feature = "devices", target_os = "linux")))]
    fn camera_status() -> Access {
        Access::Unavailable("this build has only the test picture".into())
    }

    #[cfg(feature = "devices")]
    fn microphone_status() -> Access {
        use cpal::traits::{DeviceTrait, HostTrait};
        match cpal::default_host().default_input_device() {
            Some(d) => match d.default_input_config() {
                Ok(_) => Access::Granted,
                Err(e) if matches!(e.kind(), cpal::ErrorKind::PermissionDenied) => Access::Denied,
                Err(e) => Access::Unavailable(e.to_string()),
            },
            None => Access::Unavailable("no microphone found".into()),
        }
    }

    #[cfg(not(feature = "devices"))]
    fn microphone_status() -> Access {
        Access::Unavailable("this build has only the test tone".into())
    }
}
