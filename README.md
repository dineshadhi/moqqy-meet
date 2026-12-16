# moqqy-meet

Build video call apps in the browser on [Media over QUIC](https://datatracker.ietf.org/wg/moq/about/). moqqy-meet gives you rooms, the people in them, their camera, microphone and screen tracks, chat and app messages, and the small server a room needs. How the call looks is up to your app.

It is built on [moqqy](https://github.com/dineshadhi/moqqy)'s browser client, the same code that runs the video calls at [moqqy.com/meet](https://moqqy.com/meet): MoQ Transport draft-18 over WebTransport, WebCodecs video and Opus audio, kept in step on playback. The room logic is moqqy.com/meet's, made into a library.

```js
import { Room } from "moqqy-meet";

const room = new Room({ url: "/api/meet/kfr-tmb-wad/ws", name: "Ada" });

room.on("trackPublished", (track, person) => {
  if (track.kind !== "audio") grid.append(track.attach()); // a <canvas>; audio plays by itself
});
room.on("participantLeft", (person) => removeTileFor(person.id));
room.on("message", (line) => showChat(line));

await room.join();
await room.localParticipant.setMicrophoneEnabled(true);
await room.localParticipant.setCameraEnabled(true);
```

## How a call works

- **Signalling** goes over one WebSocket to the room's server: who is in the call, their name, camera, microphone and raised hand, which tracks they publish, and the chat. The server is a Cloudflare Durable Object per room (`moqqy-meet/cloudflare`), or anything else built on the room logic in `moqqy-meet/server`.
- **Pictures and sound** go over Media over QUIC through a relay, never through your server. Each person publishes under `<prefix>/<room>/<person>` with the tracks `audio`, `video` and `screen`, and subscribes to the others' tracks as the room lists them. The server hands each person the relay URL when they join.

Turning a camera off ends its track, so the camera light goes off; turning it on again publishes a new run of the track, which everyone picks up. A muted microphone stays published and sends silence, so unmuting is instant. If the network drops, the Room reconnects and publishes again on its own; people see a reconnecting state, not a hang-up. The wire protocol is in [docs/protocol.md](docs/protocol.md).

## What you need

- **A browser with WebTransport and WebCodecs** to send and receive media (Chrome and Edge). In a browser without them a Room still joins, with chat and the people list, and `room.mediaState` is `"unsupported"`.
- **A MoQ relay** that speaks draft-18, such as Cloudflare's at `https://draft-18.cloudflare.mediaoverquic.com/<token>`. Without one, calls have chat and presence but no media.
- **A room server.** The quickest is a Cloudflare Worker with one Durable Object binding; it runs on the Workers free plan.

## Install

moqqy-meet is plain JavaScript modules with no dependencies and no build step. It is not on npm yet; until it is, install it from GitHub:

```sh
npm install github:dineshadhi/moqqy-meet
```

or copy `src/` and `vendor/` into your site and import `src/index.js`, as the [example](examples/basic) does.

## Quick start

### The server: a Cloudflare Worker

```js
// worker.js
import { MeetRoom, createMeetHandler } from "moqqy-meet/cloudflare";

export { MeetRoom };

const meet = createMeetHandler({
  relayUrl: (env) => env.MOQ_RELAY_URL, // the relay URL with its token, a secret
  authorizeCreate: async (request, env) => isSignedIn(request, env),
});

export default {
  async fetch(request, env, ctx) {
    return (await meet(request, env, ctx)) ?? env.ASSETS.fetch(request);
  },
};
```

```jsonc
// wrangler.jsonc
{
  "main": "worker.js",
  "durable_objects": { "bindings": [{ "name": "MEET_ROOM", "class_name": "MeetRoom" }] },
  "migrations": [{ "tag": "v1", "new_sqlite_classes": ["MeetRoom"] }]
}
```

That serves three routes:

| Route | What it does |
| --- | --- |
| `POST /api/meet` | Makes a room and answers `{ "room": "kfr-tmb-wad" }` (201). |
| `GET /api/meet/<room>` | `{ "exists": true, "count": 2, "people": ["Ada", "Bob"] }`, for a pre-join screen. |
| `GET /api/meet/<room>/ws` | Joins: the room's WebSocket, which a `Room` opens. |

### The page

```js
import { Room } from "moqqy-meet";

const { room: code } = await (await fetch("/api/meet", { method: "POST" })).json();
const room = new Room({ url: `/api/meet/${code}/ws`, name: "Ada" });
await room.join();
```

The [example app](examples/basic) is a complete call page in about 300 lines: start a call, share its link, tiles, mic, camera and screen buttons, chat. Run it with `npm run example` (needs wrangler, which `npx` fetches).

## The client API

### `new Room(options)`

| Option | |
| --- | --- |
| `url` | The room's WebSocket URL. `ws`, `wss`, `http` or `https`; relative to the page is fine. Required. |
| `name` | Your name, at most 60 characters. |
| `metadata` | App data everyone sees, a JSON object of at most 1 KB (a role, an avatar URL). |
| `camera`, `screen` | Encoding: `maxWidth`, `maxHeight`, `fps`, `bitrate`, `keyframeInterval`. Defaults: camera 960×540 at 30 fps and 900 kbit/s; screen 1920×1080 at 15 fps and 2 Mbit/s. |
| `audio` | `bitrate` (default 64 kbit/s, Opus). |
| `maxReconnects` | Failed connects in a row before giving up (default 12). |
| `media`, `WebSocket`, `mediaDevices` | Stand-ins for tests or custom codecs. |

**Methods**

- `join()`: resolves once you are in. Rejects with a `MeetError` whose `reason` says why: `"not-found"`, `"forbidden"`, `"full"`, `"removed"` or `"unreachable"`.
- `leave()`: leaves and releases the devices the Room opened.
- `sendMessage(text)`: a chat line to everyone, kept by the room. Returns false if not connected right now.
- `sendSignal(data, { to })`: any JSON (at most 4 KB) to everyone else, or to one person; not kept. For reactions, "please unmute", a shared cursor.
- `startAudio()`: call from a click if the browser held sound back (`room.audioBlocked`).

**Properties**: `localParticipant`, `participants` (a Map of id to `RemoteParticipant`), `messages` (the chat, oldest first), `roomId`, `connectionState`, `mediaState`, `relay`, `namespace`, `prefix`, `mediaSupported`, `audioBlocked`.

**Events** (`room.on(event, listener)` returns a function that removes the listener):

| Event | Arguments | When |
| --- | --- | --- |
| `connectionStateChanged` | `state` | `"connecting"`, `"connected"`, `"reconnecting"`, `"disconnected"` |
| `disconnected` | `reason` | The call is over for you: `"left"`, `"not-found"`, `"forbidden"`, `"removed"`, `"full"`, `"closed-by-server"`, `"unreachable"` |
| `mediaStateChanged` | `state` | `"off"`, `"connecting"`, `"connected"`, `"reconnecting"`, `"unsupported"` |
| `participantJoined` | `participant` | |
| `participantLeft` | `participant` | |
| `participantUpdated` | `participant, changed` | `changed` lists fields, like `["isCameraEnabled"]` |
| `trackPublished` | `track, participant` | Someone's camera, microphone or screen started; it is being subscribed to |
| `trackStarted` | `track, participant` | The first picture is drawn, or the sound is playing |
| `trackUnpublished` | `track, participant` | It stopped (camera off, they left, their connection dropped) |
| `localTrackPublished` | `track` | Your track is live for others |
| `localTrackUnpublished` | `track` | |
| `message` | `line` | A chat line: `{ id, at, kind: "text" \| "join" \| "leave", from, name, text }` |
| `signal` | `data, participant` | From `sendSignal` |
| `error` | `error` | Something failed that the Room got past: a device, a track, the media connection |

### You: `room.localParticipant`

- `setMicrophoneEnabled(on, { deviceId })`, `setCameraEnabled(on, { deviceId })`, `setScreenShareEnabled(on)`: turn devices on and off. Each also takes `{ track }`, your own `MediaStreamTrack`, instead of opening a device.
- `switchCamera(deviceId)`, `switchMicrophone(deviceId)`: move to another device, keeping it on.
- `publishTrack(kind, mediaStreamTrack)`, `unpublishTrack(kind)`: publish your own tracks as `"audio"`, `"video"` or `"screen"` (a canvas capture, a processed camera).
- `setName(name)`, `setMetadata(object)`, `setHandRaised(raised)`.
- `audioTrack`, `videoTrack`, `screenTrack`: your `LocalTrack`s while open. `videoTrack.attach()` gives a muted `<video>` preview.

Turn devices on after `join()` if you can: the call starts even when someone refuses camera access. Devices you turned on before joining are published once the media connection is up.

### Everyone else: `RemoteParticipant`

`id`, `name`, `metadata`, `handRaised`, `isMicrophoneEnabled`, `isCameraEnabled`, `isScreenShareEnabled`, `joinedAt`, and `audioTrack`, `videoTrack`, `screenTrack`. Each emits `updated (changed)`.

A person's three `RemoteTrack`s exist for as long as they are in the room, `"off"` while not published. When they turn their camera off and on, the same track goes off and comes back as a new run, drawn into the same canvas, so attaching it once is enough.

`RemoteTrack`: `kind`, `state` (`"off"`, `"subscribing"`, `"live"`), `stats`, `attach(parent?)` (the `<canvas>`; size it with CSS, `object-fit` works), `detach()`, and for audio `muted` and `volume` (0 to 1), on your side only. Events: `published`, `started`, `unpublished`.

### Devices, layout and codes

- `openCamera()`, `openMicrophone()`, `openScreen()`, `listDevices()`: with settings that suit calls, for a preview before joining or a device picker.
- `fitTiles(n, width, height, gap)` (also `moqqy-meet/layout`): the largest equal tiles for `n` people in an area, the maths moqqy.com/meet uses. Optional.
- `meetingCode()`, `parseCode(input)`: codes like `kfr-tmb-wad` (no i, l or o), and reading one from a pasted link or a code typed in capitals without dashes.

## The server API

### `createMeetHandler(options)` from `moqqy-meet/cloudflare`

Returns `(request, env, ctx) => Response | null`: a response for the room routes, null for anything else.

| Option | Default | |
| --- | --- | --- |
| `binding` | `env.MEET_ROOM` | The Durable Object namespace, or a function of `env`. |
| `basePath` | `"/api/meet"` | Where the routes live. |
| `relayUrl` | `env.MOQ_RELAY_URL` | `(env, roomId, request) =>` the relay URL to hand this person, or null for chat only. Everyone in a call can read the URL in their browser, so give it a token you are happy to share with them. |
| `authorizeCreate` | anyone | `(request, env) =>` whether this request may make a room. `verifyTurnstile(token, secret)` is there for a bot check. |
| `authorizeJoin` | anyone | `(request, env, roomId) =>` `false` to refuse, `true` to allow, or `{ name, metadata }` to allow with an identity the person cannot change (from your sign-in). |
| `roomIdPattern` | meeting codes | Which room ids are valid. |
| `customIds` | `false` | Whether `POST` may name its own room with `{ "id": "..." }`. |
| `autoCreate` | `false` | Whether joining a room that does not exist makes it. |

### `createMeetRoom(options)`

Makes the Durable Object class with other room settings; `MeetRoom` is the one with the defaults.

| Option | Default | |
| --- | --- | --- |
| `namespacePrefix` | `"moqqy/meet"` | Media namespaces start with this. Use your own so your calls do not share names with other apps on the same relay. |
| `maxParticipants` | `0` (no limit) | People in a room at once; the next is refused with `"full"`. |
| `leaveGraceMs` | 15 s | "Left" shows in the chat only if they do not come back this soon (a reload, a dropped network). |
| `chatKeptMs` | 24 h | The chat is cleared this long after the last person leaves. |
| `roomKeptMs` | 30 days | A room nobody joins for this long is deleted. |

To take someone out of a room from your Worker (a host's "remove" button, after your own check), ask the room's Durable Object; their client ends with `"removed"` and does not reconnect:

```js
const room = env.MEET_ROOM.get(env.MEET_ROOM.idFromName(roomId));
await room.fetch("https://room/remove", { method: "POST", body: JSON.stringify({ id: personId }) });
```

### Other runtimes: `moqqy-meet/server`

`RoomCore` is the room logic with no I/O of its own: it talks to a key-value `storage` with an alarm (the Durable Object storage shape) and a `host` that holds the connections. `MemoryServer` and `MemoryRoom` put it in memory, for a Node server or tests:

```js
import { WebSocketServer } from "ws";
import { MemoryServer } from "moqqy-meet/server";

const rooms = new MemoryServer();
const code = await rooms.create();
const wss = new WebSocketServer({ port: 8080 });
wss.on("connection", async (ws, request) => {
  const room = rooms.room(code); // pick the room from request.url in a real server
  if (!(await room.open(ws, { relay: process.env.MOQ_RELAY_URL }))) return;
  ws.on("message", (data) => room.message(ws, data.toString()));
  ws.on("close", () => room.closed(ws));
});
setInterval(() => rooms.rooms.forEach((r) => r.tick()), 1000);
```

## Developing

```sh
npm test               # unit and integration tests (Node 20+)
npm run typecheck      # the TypeScript declarations
node e2e/worker.mjs    # Room clients against the example Worker under wrangler dev
node e2e/example.mjs   # the example in headless Chrome, two people in a call
```

`e2e/example.mjs` checks media too when `MOQ_RELAY_URL` is set to a draft-18 relay URL with its token; CI does the same with the `MOQ_RELAY_URL` repository secret.

`vendor/moqqy/` is moqqy's browser client, copied unchanged from `web/public/js/moqqy` at the commit in `vendor/moqqy/VENDOR.json`. Change it in moqqy, then copy it here with `node scripts/sync-moqqy.mjs <path to a moqqy checkout>`; CI checks the copy against moqqy on GitHub.

## License

MIT or Apache-2.0, at your choice, like moqqy.
