// Not run: compiled by tsc so a change that breaks the types for an app
// fails CI. Imports go through package.json's exports, as an app's would.

import { Room, MeetError, fitTiles, parseCode, type RemoteParticipant, type RemoteTrack, type ChatMessage } from "moqqy-meet";
import { MemoryServer, RoomCore, MemoryStorage, type RoomHost } from "moqqy-meet/server";
import { MeetRoom, createMeetHandler, createMeetRoom, verifyTurnstile } from "moqqy-meet/cloudflare";

async function client(grid: HTMLElement) {
  const code = parseCode("https://example.com/meet/KFR-TMB-WAD");
  const room = new Room({ url: `/api/meet/${code}/ws`, name: "Ada", metadata: { role: "host" }, camera: { bitrate: 600_000 } });
  const off = room.on("trackPublished", (track: RemoteTrack, p: RemoteParticipant) => {
    if (track.kind !== "audio") grid.append(track.attach());
    const name: string = p.name;
    void name;
  });
  room.on("participantUpdated", (p, changed) => {
    if (changed.includes("isCameraEnabled")) console.log(p.isCameraEnabled);
  });
  room.on("message", (m: ChatMessage) => console.log(m.kind === "text" ? m.text : m.name));
  room.on("disconnected", (reason) => {
    const r: "left" | "not-found" | "forbidden" | "removed" | "full" | "closed-by-server" | "unreachable" = reason;
    void r;
  });
  try {
    await room.join();
  } catch (e) {
    if (e instanceof MeetError && e.reason === "not-found") return;
  }
  await room.localParticipant.setMicrophoneEnabled(true);
  await room.localParticipant.setCameraEnabled(true, { deviceId: "abc" });
  room.localParticipant.videoTrack?.attach();
  room.sendMessage("hi");
  room.sendSignal({ emoji: "👋" }, { to: [...room.participants.values()][0] });
  const grid2 = fitTiles(room.participants.size + 1, 1280, 720, 8);
  if (grid2) console.log(grid2.cols, grid2.w);
  off();
  await room.leave();
}

async function server() {
  const rooms = new MemoryServer<{ send(t: string): void; close(c?: number, r?: string): void }>({ options: { maxParticipants: 8 } });
  const id = await rooms.create();
  if (id) await rooms.room(id).tick();
  const conns = new Set<string>();
  const host: RoomHost<string> = {
    connections: () => conns,
    getState: () => null,
    setState: () => {},
    send: () => {},
    close: () => {},
  };
  const core = new RoomCore({ storage: new MemoryStorage(), host });
  await core.create("kfr-tmb-wad");
}

const Custom = createMeetRoom({ namespacePrefix: "acme/calls" });
const handler = createMeetHandler<{ MEET_ROOM: any; RELAY: string; TURNSTILE_SECRET: string }>({
  relayUrl: (env) => env.RELAY,
  authorizeCreate: async (request, env) => verifyTurnstile(request.headers.get("X-Turnstile"), env.TURNSTILE_SECRET),
  authorizeJoin: async () => ({ name: "Verified Ada" }),
});

void client;
void server;
void Custom;
void MeetRoom;
void handler;
