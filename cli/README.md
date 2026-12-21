# moqqy-meet in the terminal

Start and join moqqy-meet calls from a terminal, with your camera and
microphone. A terminal and a browser can be in the same call: they see and
hear each other and share the chat.

```
moqqy-meet new                      # start a call and join it
moqqy-meet join kfr-tmb-wad         # join by code
moqqy-meet join https://meet.moqqy.com/join/kfr-tmb-wad
moqqy-meet devices                  # list cameras, microphones and speakers
```

Runs on macOS and Linux. Windows is not supported yet.

## Install

You need Rust (1.88 or newer), a C compiler and `make`. The video and
sound codecs (libvpx and libopus) are built from source as part of the
build, so there is nothing else to install on macOS. On Linux, install
ALSA's headers too (`sudo apt install libasound2-dev` on Debian and Ubuntu,
`sudo dnf install alsa-lib-devel` on Fedora). `nasm` is optional; with it,
libvpx is built with its fast x86 code.

```
git clone --recurse-submodules https://github.com/dineshadhi/moqqy-meet
cd moqqy-meet
cargo install --path cli/terminal
```

In a checkout made without `--recurse-submodules`, run
`git submodule update --init --recursive` first.

## A call

1. **Camera and microphone.** Before anything opens, the first screen says
   what the call needs and asks for it. On macOS, press Enter and answer
   the system prompt; macOS keeps the answer for your terminal app
   (Terminal, iTerm2, Ghostty, ...). If you said no before, the screen says
   where to turn it back on: System Settings > Privacy & Security > Camera
   (or Microphone), then reopen the terminal. On Linux it checks that the
   camera can be opened (you may need to be in the `video` group) and that
   there is a microphone.
2. **Lobby.** Your name, the camera, microphone and speaker to use, a live
   preview and a microphone level. Move with ↑↓, change a device with ←→,
   `m` mutes, Enter joins. `-y` skips the lobby.
3. **The call.** Everyone's picture in a grid, with their name, muted and
   raised-hand marks; the border turns green while someone speaks.

| Key | |
| --- | --- |
| `m` | mute or unmute |
| `v` | camera off or on |
| `h` | raise or lower your hand |
| `c` | open or close the chat (`i` to type, Enter sends, Esc stops typing) |
| `l` | copy the call's link (through the terminal, OSC 52) |
| `p` | pictures as images or as coloured blocks |
| `?` | all keys |
| `q` | leave |

### Pictures

Terminals that can show images (Kitty, Ghostty, WezTerm, iTerm2, and those
with Sixel) get real pixels. Every other terminal gets two coloured
half-blocks per character, in true colour where the terminal has it and
256 colours elsewhere (macOS Terminal). `--video blocks` or `--video pixels`
picks one; `p` switches during a call.

### Options

| Option | |
| --- | --- |
| `--name NAME` | your name (default: your user name) |
| `--server URL` | the meet server (default `https://meet.moqqy.com`, or `MOQQY_MEET_SERVER`) |
| `--key KEY` | for servers that need a key to start a call (`MOQQY_MEET_KEY`) |
| `--camera ID`, `--mic ID`, `--speaker ID` | a device from `moqqy-meet devices`, or `off` |
| `--camera-off`, `--muted` | join with the camera off, or muted |
| `--test-devices` | a test picture, a test tone and no sound out, instead of real devices |
| `--no-ui --seconds N` | no screen: print what happens as JSON lines, and leave after N seconds |

A server set up to start calls only after a Turnstile check (a browser
puzzle) cannot be asked from a terminal: start the call in a browser and
join it here.

## How it works

- **Signalling** is the meet protocol (`public/moqqy/meet/protocol.js`):
  JSON over the room's WebSocket, with keep-alive pings, and reconnecting
  with the same id after a network change.
- **Media** goes through the [moqqy](https://crates.io/crates/moqqy) crate:
  one MoQ session to the call's relay over WebTransport, a `Publisher` for
  your own `audio` and `video` tracks and a `Subscriber` for everyone
  else's. The objects are in the browser app's format
  (`public/moqqy/media.js` and `audio.js`), so browsers play them as they
  play each other: each video group starts with a keyframe that carries
  `{ codec, width, height }`, audio is a 20 ms Opus packet per object with a
  new group every second, and every object carries its capture time. Camera
  on and off are new runs of the track, as in the browser.
- **Codecs:** VP8 out (640x360 at 24 frames a second); VP8, VP9 and H.264
  in, so whatever a browser sends plays. libvpx and libopus are git
  submodules in `media/vendor`, built by `media/build.rs`; H.264 comes from
  OpenH264, built from source by its crate.
- **Devices:** cameras through V4L2 on Linux and AVFoundation on macOS,
  microphones and speakers through cpal (Core Audio, ALSA).

`terminal/` is the `moqqy-meet` command; `media/` holds the devices and
codecs.

## Tests

```
cd cli
cargo test
```

runs the unit tests and two terminals in one call, through the meet
library's room server (in Node) and the moqqy crate's relay on this
machine (`terminal/examples/test_relay.rs`). `node e2e/terminal.mjs` from
the repository root puts a terminal and the browser app in one call in
headless Chrome; CI runs it on every pull request.
