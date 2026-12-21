# moqqy meet API

moqqy meet is a library for video call apps that run over Media over QUIC
(MoQ). It has two halves:

- **The browser client** (`moqqy/meet/index.js`): a `Room` that joins a call,
  publishes your camera, microphone and screen, subscribes to everyone
  else's, and keeps the list of people and the chat.
- **The room server** (`moqqy/meet/server/`): the logic for one call with no
  I/O of its own, a Cloudflare adapter (one Durable Object per call), and an
  in-memory server for Node and tests.

Pictures and sound never pass through the room server. Each person is given
a MoQ relay URL when they join, and media goes over WebTransport through that
relay. The server only carries who is in the call, what they publish, and the
chat, over one WebSocket per person.

The library lives in moqqy's repository at `web/src/meet`. This repository
keeps a copy in [`public/moqqy/`](../public/moqqy) (see
[`VENDOR.json`](../public/moqqy/VENDOR.json) for the commit). It is plain
JavaScript modules with TypeScript declarations (`index.d.ts`), so to use it,
copy the `moqqy/` folder into your app and import from it. No build step is
needed.

The app in [`public/`](../public) is a complete example built on this API.

## Contents

- [A minimal call](#a-minimal-call)
- [Room](#room)
- [Participants](#participants)
- [Tracks](#tracks)
- [Chat and app data](#chat-and-app-data)
- [Devices](#devices)
- [Meeting codes](#meeting-codes)
- [Call stats](#call-stats)
- [Errors and end reasons](#errors-and-end-reasons)
- [Room server on Cloudflare](#room-server-on-cloudflare)
- [Room server elsewhere](#room-server-elsewhere)
- [HTTP and WebSocket routes](#http-and-websocket-routes)

## A minimal call

```js
import { Room } from "./moqqy/meet/index.js";

const room = new Room({ url: "/api/meet/kfr-tmb-wad/ws", name: "Ada" });

room.on("participantJoined", (person) => {
  const tile = document.createElement("div");
  tile.id = person.id;
  person.videoTrack.attach(tile); // a canvas, drawn while their camera is on
  grid.append(tile);
});
room.on("participantLeft", (person) => document.getElementById(person.id)?.remove());
room.on("message", (m) => console.log(`${m.name}: ${m.text}`));
room.on("disconnected", (reason) => console.log("call ended:", reason));

await room.localParticipant.setCameraEnabled(true);
await room.localParticipant.setMicrophoneEnabled(true);
await room.join();
await room.startAudio(); // call from a click, where the browser blocks sound
```

Make the room first with `POST /api/meet` (see [routes](#http-and-websocket-routes)),
which answers with its code.

## Room

```ts
new Room(options: RoomOptions)
```

| Option | Meaning |
| --- | --- |
| `url` | The room's WebSocket URL: `ws`, `wss`, `http` or `https`, relative to the page is fine. |
| `name` | Your name in the call. |
| `metadata` | App data everyone sees: a JSON object of at most 1 KB. |
| `camera`, `screen` | Video encoding: `{ maxWidth, maxHeight, fps, bitrate, keyframeInterval }`. Defaults are `CAMERA_ENCODING` and `SCREEN_ENCODING`. |
| `audio` | Audio encoding: `{ bitrate }`. Default `AUDIO_ENCODING`. |
| `maxReconnects` | Failed connects in a row before giving up. Default 12. |
| `media` | Replace any of moqqy's media building blocks (`defaultMedia`), for tests or your own player. |
| `WebSocket`, `mediaDevices` | Replacements for the browser's own, for tests. |

### Properties

| Property | Meaning |
| --- | --- |
| `localParticipant` | You: a [`LocalParticipant`](#localparticipant). |
| `participants` | Everyone else: a `Map` from id to [`RemoteParticipant`](#remoteparticipant). |
| `messages` | The chat, oldest first. |
| `roomId` | The meeting code, once joined. |
| `namespace` | The room's media namespace, like `moqqy/meet/kfr-tmb-wad`. |
| `prefix` | Your own media namespace, like `moqqy/meet/kfr-tmb-wad/<id>`. |
| `relay` | The MoQ relay URL the server gave, or `null` when the call is chat only. |
| `connectionState` | `idle`, `connecting`, `connected`, `reconnecting` or `disconnected`. |
| `mediaState` | The relay connection: `off`, `connecting`, `connected`, `reconnecting`, `failed` or `unsupported`. `failed` means the relay can't be reached from this network (often QUIC or UDP 443 is blocked); the Room keeps retrying. |
| `mediaFailures` | Relay connection attempts that failed in a row. |
| `mediaError` | The last relay connection error, or `null` once connected. |
| `mediaSupported` | Whether this browser can send and receive media. |
| `audioBlocked` | Whether the browser is holding back sound until a click. |
| `mediaReconnects` | Times the relay connection came back after dropping in this call. |

### Methods

| Method | Meaning |
| --- | --- |
| `join()` | Joins. Rejects with a [`MeetError`](#errors-and-end-reasons) whose `reason` is an end reason. |
| `leave()` | Leaves, and stops the devices the Room opened. |
| `sendMessage(text)` | Sends a chat line. Returns whether it was sent. |
| `sendSignal(data, { to })` | Sends app data (JSON, at most 4 KB) to everyone else, or to one person. Not kept. |
| `startAudio()` | Starts sound. Call it from a click. |
| `getStats()` | The relay connection, what you send and what arrives from each person. See [Call stats](#call-stats). |

You can publish your camera and microphone before `join()`; they go out as
soon as the call connects.

### Events

`room.on(event, listener)` returns a function that removes the listener.
`once` and `off` work as usual.

| Event | Arguments | When |
| --- | --- | --- |
| `connectionStateChanged` | `state` | The WebSocket connects, drops or reconnects. |
| `mediaStateChanged` | `state` | The relay connection changes. |
| `disconnected` | `reason` | The call ended for good. See [end reasons](#errors-and-end-reasons). |
| `participantJoined` | `participant` | Someone joined. |
| `participantLeft` | `participant` | Someone left. |
| `participantUpdated` | `participant, changed` | Their name, metadata, hand, camera, microphone, published tracks, relay state (`mediaState`) or away mark (`isAway`) changed. `changed` lists the fields. |
| `trackPublished` | `track, participant` | They started publishing a track and the Room is subscribing. |
| `trackStarted` | `track, participant` | The first picture or sound arrived. |
| `trackUnpublished` | `track, participant` | They stopped publishing it. |
| `localTrackPublished` | `track` | One of your tracks went out. |
| `localTrackUnpublished` | `track` | One of your tracks stopped. |
| `message` | `message` | A chat line, including join and leave lines. |
| `signal` | `data, participant` | App data from `sendSignal`; `participant` is `null` when the server sent it. |
| `error` | `error` | Something went wrong that did not end the call, like a camera that failed. |

## Participants

Every participant has:

| Property | Meaning |
| --- | --- |
| `id` | Their id in this call (yours is `null` until you join). |
| `name`, `metadata` | What they set. |
| `handRaised` | Whether their hand is up. |
| `isMicrophoneEnabled`, `isCameraEnabled`, `isScreenShareEnabled` | What they send. |
| `joinedAt` | When they joined, in milliseconds since 1970. |
| `media` | Their published tracks: `{ audio?, video?, screen? }`, each the track's run number. |
| `mediaState` | Their own relay connection, as they report it (`null` from older clients). Anything but `connected` means you may not see or hear them. |
| `isAway` | Their connection to the room dropped and they may come back. They are removed if they don't return within the leave grace. |

and an `updated` event with the list of fields that changed.

### LocalParticipant

| Method | Meaning |
| --- | --- |
| `setMicrophoneEnabled(on, { deviceId, track })` | Opens and publishes the microphone, or mutes it. |
| `setCameraEnabled(on, { deviceId, track })` | Opens and publishes the camera, or stops it. |
| `setScreenShareEnabled(on, { track })` | Asks which screen to share and publishes it, or stops. |
| `switchCamera(deviceId)`, `switchMicrophone(deviceId)` | Moves to another device without leaving the call. |
| `publishTrack(kind, mediaStreamTrack)`, `unpublishTrack(kind)` | Lower level: publish any `MediaStreamTrack` as `audio`, `video` or `screen`. |
| `setName(name)`, `setMetadata(metadata)`, `setHandRaised(raised)` | Changes what everyone sees. |

Pass `{ track }` to hand the Room a `MediaStreamTrack` you opened yourself,
for example the one your preview already shows. The Room never stops a track
it did not open, so stop it yourself when you are done with it. Tracks the
Room opened (with `deviceId` or no options) are stopped when they are
replaced, turned off, or when you leave.

`audioTrack`, `videoTrack` and `screenTrack` are your [`LocalTrack`](#localtrack)s, or
`null`; `tracks` holds them by kind.

### RemoteParticipant

`audioTrack`, `videoTrack` and `screenTrack` are that person's
[`RemoteTrack`](#remotetrack)s. They exist for as long as the person is in
the call, whether or not anything is published, so you can attach them once.

## Tracks

### RemoteTrack

| Member | Meaning |
| --- | --- |
| `kind`, `source` | `audio`/`microphone`, `video`/`camera` or `screen`/`screen`. |
| `state` | `off`, `subscribing` or `live`. |
| `published`, `run` | Whether it is published, and its run number. |
| `attach(parent?)` | Camera and screen: the canvas the pictures are drawn into, appended to `parent` if given. The same canvas every time. |
| `detach()` | Takes the canvas out of the page. |
| `muted`, `volume` | Audio, on your side only. |
| `stats` | Decoder statistics while subscribed. |

Events: `published`, `started`, `unpublished`, `stats`.

Sound plays by itself once the Room is joined and `startAudio()` has run.

### LocalTrack

| Member | Meaning |
| --- | --- |
| `kind`, `source`, `mediaStreamTrack` | What it is. |
| `owned` | Whether the Room opened the device, and so stops it. |
| `published`, `run`, `stats` | While it goes out. |
| `attach(video?)`, `detach()` | Camera and screen: a muted inline `<video>` preview. |
| `stop()` | Stops the device. |

## Chat and app data

```ts
interface ChatMessage {
  id: number;
  at: number;              // milliseconds since 1970
  kind: "text" | "join" | "leave";
  from: string;            // the sender's id
  name: string;
  text: string;
}
```

`room.messages` holds recent chat when you join; after that each line comes as
a `message` event. The server keeps chat for 24 hours after the last person
leaves. Join and leave lines are written by the room, and a leave line only
appears if the person does not come back within 15 seconds.

`sendSignal` is for your own features, like reactions or a shared cursor: it is
delivered to people in the call now and never stored.

## Devices

| Export | Meaning |
| --- | --- |
| `openCamera({ deviceId, constraints })` | Opens a camera; resolves with its `MediaStreamTrack`. |
| `openMicrophone({ deviceId, constraints })` | Opens a microphone. |
| `openScreen({ constraints })` | Asks which screen to share. |
| `listDevices()` | `{ cameras, microphones, speakers }`. |
| `CAMERA_CONSTRAINTS`, `MICROPHONE_CONSTRAINTS`, `SCREEN_CONSTRAINTS` | The defaults these use. |
| `isMediaSupported()` | Whether this browser has WebTransport, WebCodecs and Web Audio. |

## Meeting codes

| Export | Meaning |
| --- | --- |
| `meetingCode()` | A new code like `kfr-tmb-wad`. |
| `parseCode(input)` | The code in what someone typed or pasted (a link, capitals, no dashes), or `null`. |
| `CODE_PATTERN`, `CODE_LETTERS` | What a code looks like. |

## Reconnecting

A Room reconnects by itself when its connection drops, with backoff, and
keeps its id, so others see the same person and no leave. It also notices a
connection that has stopped answering its keep-alive pings, and checks at once
when the browser reports a network change, such as a phone moving from Wi-Fi
to mobile data.

After a network change the server can still see the old connection as open
for a while. The Room proves the reconnect is its own with a secret token from
its last welcome, and the server then replaces the old connection rather than
adding the person a second time. Nobody, you included, sees you twice.

## Call stats

`await room.getStats()` returns what a stats view shows. Rates (bits and
frames per second, recent loss) are since the previous call, so call it
about once a second; the first call has `null` rates. A field the browser
does not report is `null`.

```js
const s = await room.getStats();
s.connection; // state, relayHost, draft, transport, relaySoftware, connectedForMs, reconnects,
              // rttMs, minRttMs, packetsSent, packetsLost, lossRate, recentLossRate,
              // sendRate (bits/s, the browser's estimate), queuedBytes, droppedGroups
s.send.video; // codec, width, height, fps, bitrate, frames, dropped, encodeQueue (also audio, screen)
s.receive;    // [{ id, name, tracks: { video, audio, screen } }], each with codec, width, height,
              // fps, bitrate, delayMs, lateGroups, skippedGroups, late, dropped, freezes, freezeMs, buffered
```

`delayMs` is capture to screen (or speaker): the capture time in each frame
against this device's clock, so it is off by however much the two clocks
disagree. A freeze is a gap of over 600 ms between pictures.

`findRelayLocation(room.relay)` finds the Cloudflare data center serving a
relay on Cloudflare, from the relay host's `/cdn-cgi/trace`. That is a
request of its own, not the call's connection: it nearly always reaches the
same data center, but it isn't guaranteed. If the relay's host won't answer
the page, it asks the page's own host instead and says so with
`source: "page"`. It resolves with `{ colo: "MAA", city: "Chennai", name:
"MAA, Chennai", source: "relay" }`, or `null`. `coloName(code)` gives the
same name for a code.

Chrome's WebTransport has no `getStats()` yet, so in Chrome the connection's
`rttMs`, loss and `sendRate` are `null`. `timeRelay(room.relay)` times a
round trip to the relay's host over HTTP instead (two requests for
`/cdn-cgi/trace`, timing the second): close to the call's round trip, but on
a connection of its own.

## Errors and end reasons

`join()` rejects, and `disconnected` fires, with one of these reasons:

| Reason | Meaning |
| --- | --- |
| `left` | You called `leave()`. |
| `not-found` | There is no such room. |
| `forbidden` | The server's join check refused you. |
| `removed` | The server took you out. |
| `full` | The room has as many people as it allows. |
| `replaced` | This Room's connection was replaced by a newer one of the same person. |
| `closed-by-server` | The server closed the connection for another reason. |
| `unreachable` | Connecting failed `maxReconnects` times in a row. |

Errors are `MeetError`s with a `reason`: an end reason, or `media`, `track`,
`subscribe`, `device` or a server error code.

## Room server on Cloudflare

`moqqy/meet/server/cloudflare.js` gives a Worker one Durable Object per call
and the routes a `Room` uses.

```js
import { createMeetHandler, createMeetRoom, verifyTurnstile } from "./moqqy/meet/server/cloudflare.js";

export const MeetRoom = createMeetRoom({ maxParticipants: 8 });

const meet = createMeetHandler({
  relayUrl: (env) => env.MOQ_RELAY_URL,
  authorizeCreate: async (request, env) => {
    const { turnstile } = await request.json(); // a copy of the request
    return verifyTurnstile(turnstile, env.TURNSTILE_SECRET_KEY, { action: "create-meeting" });
  },
});

export default {
  async fetch(request, env, ctx) {
    return (await meet(request, env, ctx)) ?? env.ASSETS.fetch(request);
  },
};
```

Bind the Durable Object as `MEET_ROOM` and give it a SQLite migration, as in
this repository's [`wrangler.jsonc`](../wrangler.jsonc).

### createMeetRoom(options)

Makes the Durable Object class. `options` can be a function of `env`.

| Option | Default | Meaning |
| --- | --- | --- |
| `maxParticipants` | 0 | People at once; 0 for no limit. |
| `namespacePrefix` | `moqqy/meet` | Media namespaces start with this, then the room id, then each person's id. |
| `leaveGraceMs` | 15 s | How long someone whose connection dropped stays listed as away, and how long before a leave shows in the chat. |
| `chatKeptMs` | 24 h | Chat is cleared this long after the last person leaves. |
| `roomKeptMs` | 30 days | A room nobody joins for this long is deleted. |

### createMeetHandler(options)

Answers the routes under `basePath`, and returns `null` for any other path.

| Option | Default | Meaning |
| --- | --- | --- |
| `binding` | `env.MEET_ROOM` | The Durable Object namespace, or a function of `env`. |
| `basePath` | `/api/meet` | Where the routes live. |
| `relayUrl(env, roomId, request)` | `env.MOQ_RELAY_URL` | The relay URL each person is given, or `null` for chat only. Everyone in the call can read it, so use a token you are happy to share with them. |
| `authorizeCreate(request, env, ctx)` | allow | Whether this request may make a room. |
| `authorizeJoin(request, env, roomId, ctx)` | allow | `false` to refuse, `true` to allow, or `{ name, metadata }` to fix who they are. |
| `roomIdPattern` | meeting codes | Which room ids are valid. |
| `customIds` | false | Whether `POST` may name its own room id with `{ "id": "..." }`. |
| `autoCreate` | false | Whether joining a room that does not exist makes it. |

### verifyTurnstile(token, secret, { ip, action })

Checks a Cloudflare Turnstile token, for an `authorizeCreate` that wants a bot
check. Resolves to `true` or `false`.

## Room server elsewhere

`moqqy/meet/server/index.js` has the room logic on its own:

- `RoomCore` runs one room. You pass in connections opening, their messages
  and their closing; it answers through a `RoomStorage` (the shape of a
  Durable Object's storage) and a `RoomHost` that sends to and closes
  connections.
- `MemoryServer` and `MemoryRoom` keep rooms in memory, for a Node server with
  the `ws` package or for tests. Call `room.tick()` from a timer to run
  clean-up.

## HTTP and WebSocket routes

With the default `basePath`:

| Route | Answer |
| --- | --- |
| `POST /api/meet` | Makes a room. Body is passed to `authorizeCreate`. Answers `{ "room": "kfr-tmb-wad" }`, or 403 when refused. |
| `GET /api/meet/<code>` | `{ "exists": true, "count": 2, "people": ["Ada", "Grace"] }`, or `{ "exists": false }`. |
| `GET /api/meet/<code>/ws` | The room's WebSocket, for `new Room({ url })`. |
