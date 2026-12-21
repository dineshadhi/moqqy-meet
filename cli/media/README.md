# moqqy-meet-media

Cameras, microphones, speakers and codecs for
[moqqy-meet](https://github.com/dineshadhi/moqqy-meet) in the terminal:
VP8 and Opus in and out, VP9 and H.264 in, and the media format the
moqqy-meet browser app uses. It is the media half of the `moqqy-meet`
command, published so that `cargo install moqqy-meet` works; it isn't
meant as a general media library.

libvpx and libopus are built from the source this package carries, so a C
compiler and `make` are all it needs on macOS. On Linux, the `devices`
feature (on by default) also needs ALSA's headers (`libasound2-dev` on
Debian and Ubuntu, `alsa-lib-devel` on Fedora). `nasm` is optional; with
it, libvpx uses its fast x86 code.

Licensed under MIT or Apache-2.0, at your option. The bundled libvpx and
libopus keep their BSD-3-Clause licences; see NOTICE.
