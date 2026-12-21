//! Cameras, microphones, speakers and codecs for moqqy-meet in the terminal.
//!
//! The codecs are libvpx (VP8 out, VP8 and VP9 in), libopus and OpenH264
//! (H.264 in), built from source by build.rs. The media format is
//! moqqy's browser format (web/src/media.js and audio.js), so terminals and
//! browsers in one call play each other's tracks.

pub mod audio;
pub mod camera;
pub mod frame;
pub mod image;
pub mod opus;
pub mod permissions;
pub mod video;
pub mod vpx;
