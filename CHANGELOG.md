# Changelog

## 0.1.0 - 2026-12-21

The first version: a video call app to deploy on Cloudflare, and a terminal client.

- The terminal client is on crates.io: `cargo install moqqy-meet`. The package that was `moqqy-meet-cli` is now `moqqy-meet` (the command was already `moqqy-meet`), and its media crate is published as `moqqy-meet-media`, with the libvpx and libopus sources it builds. It uses moqqy-rs 0.3.0 from crates.io in place of a commit from moqqy's repository. Pushing a tag `moqqy-meet-vX.Y.Z` publishes both and makes a GitHub release.

- The terminal client sends a steady 30 frames a second and no longer blinks. It skipped any camera frame that came less than 33 ms after the last one, and cameras run a little early or late, so about every other frame was skipped and it sent about 20 a second; it now goes by each frame's capture time and allows a quarter frame early. In terminals with Kitty graphics (Kitty, Ghostty) each tile keeps one image and every new picture replaces it in place, where before each picture was a new image, which blinked and left the old pictures in the terminal's memory. The screen is redrawn 30 times a second (it was 15), and a picture is no longer taken for the previous one when it lands at the same memory address.

- The terminal client asks which meet server you use the first time (Enter for meet.moqqy.com) and saves it in `~/.config/moqqy/moqqy.conf`, under `[meet]`. `moqqy-meet server` shows or changes it; `--server` still picks another for one run.

- Stats in calls. In the browser, the Stats button puts a line on each tile (size, frame rate, bitrate, delay) and the relay's place and round trip at the top; hovering a tile, or tapping its line, shows everything: the relay's Cloudflare data center, host, software, MoQ draft and transport, round trip, lost packets, estimated send bandwidth, time connected, reconnects and what waits to be sent, then what you send (codec, size, frame rate, bitrate, frames dropped, encoder queue) and what arrives from each person (bitrate, frame rate, size, delay, late and skipped groups, freezes, buffering). In the terminal, `s` shows the same under each tile and in a side panel. The terminal names the data center from the relay's own answer on the call's connection when it carries one, and otherwise from the relay host's `/cdn-cgi/trace`; the browser always uses the trace, and both say which. Chrome reports no round trip or loss for a WebTransport connection, so the browser shows a round trip timed over HTTP to the relay's host, marked with ≈, and says that loss isn't reported. Uses moqqy's new connection stats (moqqy PR #68).

- `moqqy-meet` for the terminal (`cli/`): start and join calls from macOS and Linux terminals, in the same calls as the browser app. It asks for the camera and microphone in the terminal, has a lobby with a preview and mic level, shows everyone's video in the terminal (images where the terminal can show them, coloured blocks elsewhere) with chat, mute, camera and raised hands. Media goes through the moqqy crate in the browser app's format; libvpx and libopus are built from source.

- The terminal client sends 360p, 480p, 720p or 1080p, picked in the lobby or with `--resolution`, at the browser app's sizes and bit rates (it sent 640x360). It draws pictures at each tile's exact pixel size with a sharp filter, up to 30 times a second.

- Anyone can start a call: the Turnstile check and the key to start calls are gone, with their settings (`MEET_CREATE`, `MEET_CREATE_KEY`, `TURNSTILE_SITE_KEY`, `TURNSTILE_SECRET_KEY`). Those settings, if still set on a Worker, are ignored. This lets the terminal client start calls too.

- The joining page checks the network by opening the call's real relay session, in every browser, and warns only if it fails; joining uses that session for the call. The old check timed a token-less handshake and warned in Safari on networks where calls work. `/api/config` no longer has `relayOrigin`.

- The Deploy to Cloudflare page asks only for the relay token. Every other setting keeps its default and can be set later in the dashboard, where it stays across deploys. With nothing set, anyone who opens the page can start a call.

- The deploy page also offers the title, Moqqy Meet unless you type another.
- Call links are /join/<code>; old /r/<code> links still open the call.
- Picking 1080p on the joining page shows a note that it can add delay on slower connections.

- Choose a camera resolution before joining. Meet remembers the choice and uses it as the target for camera capture and encoding.

- Sync moqqy's network-recovery fix: replace stale media after a network switch
  or signaling recovery, bound startup attempts, and recover stalled incoming
  audio/video without releasing camera or microphone tracks. Add a browser
  offline/online recovery check; relay-enabled CI also checks resumed media.

- Update the vendored moqqy library to `6a1c1df30410`: fixes device cancellation
  during joining/leaving and replacement, microphone device selection, failed
  media startup cleanup, interrupted subscriptions, and concurrent room joins
  and chat writes. Includes the updated incremental stream reader.

- Start a call, share its link or code, join with a name: camera, microphone, screen sharing, raised hands and chat, with media over MoQ through a relay.
- Settings from Worker variables and secrets: title, button colour, which features are on, the most people in a call, and the relay namespace.
- Built on moqqy's meet library (`public/moqqy/meet/`), copied from moqqy and checked against it in CI.
- Deploys from GitHub Actions on every push to main, with settings from repository variables and secrets; this repository serves meet.moqqy.com.
- Tests: the settings and the Worker under Node, the Worker and Durable Object under `wrangler dev`, and two people in a call in headless Chrome.
