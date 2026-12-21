// The words of the call's Stats view, from room.getStats() numbers.

import { test } from "node:test";
import assert from "node:assert/strict";
import { bitrate, connectionLine, connectionRows, duration, locationNote, personRows, receiveLine, selfRows, sendLine, sendRows } from "../public/stats-view.js";

const STATS = {
  connection: {
    state: "connected", relayHost: "relay.example", draft: "draft-18", transport: "WebTransport", relaySoftware: "relay/1",
    connectedForMs: 65_000, reconnects: 1, rttMs: 38.4, minRttMs: 30, packetsSent: 2000, packetsLost: 4, lossRate: 0.002,
    recentLossRate: 0, sendRate: 3_200_000, queuedBytes: 2048, droppedGroups: 0,
  },
  send: {
    video: { codec: "vp8", width: 960, height: 540, fps: 29.6, bitrate: 870_000, frames: 900, dropped: 2, droppedPerSecond: 0, encodeQueue: 1 },
    audio: { codec: "opus", bitrate: 64_000 },
  },
  receive: [
    { id: "b0b", name: "Bob", tracks: { video: { codec: "avc1.42E01F", width: 1280, height: 720, fps: 30, bitrate: 1_460_000, delayMs: 142, lateGroups: 0, skippedGroups: 1, freezes: 2, freezeMs: 1500, buffered: 1 }, audio: { codec: "opus", bitrate: 48_000, delayMs: 160, late: 3 } } },
  ],
};
const WHERE = { colo: "MAA", city: "Chennai", name: "MAA, Chennai", source: "relay" };

test("numbers read the way people say them", () => {
  assert.equal(bitrate(870_000), "870 kbps");
  assert.equal(bitrate(1_460_000), "1.5 Mbps");
  assert.equal(bitrate(12_000_000), "12 Mbps");
  assert.equal(bitrate(null), null);
  assert.equal(duration(65_000), "1:05");
  assert.equal(duration(3_725_000), "1:02:05");
});

test("each tile gets one short line", () => {
  assert.equal(connectionLine(STATS, WHERE), "MAA, Chennai · 38 ms");
  assert.equal(connectionLine(STATS, null), "relay.example · 38 ms", "the host while the place is not known");
  assert.equal(connectionLine({ connection: { ...STATS.connection, recentLossRate: 0.03 } }, WHERE), "MAA, Chennai · 38 ms · 3.0% lost");
  const chrome = { connection: { state: "connected", relayHost: "relay.example", rttMs: 41, rttSource: "http", packetsSent: null, packetsLost: null } };
  assert.equal(connectionLine(chrome, WHERE), "MAA, Chennai · ≈41 ms");
  const rows = connectionRows(chrome, WHERE);
  assert.equal(rows.find((r) => r[0] === "Round trip")[1], "≈41 ms, timed over HTTP to the relay's host");
  assert.ok(rows.some((r) => r[0] === "" && /doesn't report/.test(r[1])));
  assert.ok(!connectionRows(STATS, WHERE).some((r) => /doesn't report/.test(r[1] ?? "")));
  assert.equal(sendLine(STATS), "960×540 · 30 fps · 870 kbps");
  assert.equal(sendLine({ ...STATS, send: { audio: STATS.send.audio } }), "sound only · 64 kbps");
  assert.equal(sendLine({ connection: STATS.connection, send: {} }), "nothing");
  assert.equal(sendLine(STATS, "screen"), "");
  assert.equal(receiveLine(STATS.receive[0]), "1280×720 · 30 fps · 1.5 Mbps · 142 ms");
  assert.equal(receiveLine({ tracks: { audio: STATS.receive[0].tracks.audio } }), "Sound only · 48 kbps · 160 ms");
  assert.equal(receiveLine(undefined), "");
});

test("the panels hold everything, and say where the location came from", () => {
  const rows = selfRows(STATS, WHERE);
  const value = (label) => rows.find((r) => r[0] === label)?.[1];
  assert.equal(rows[0].heading, "Relay");
  assert.equal(value("Location"), "MAA, Chennai");
  assert.match(rows.find((r) => r[0] === "")[1], /separate from the call/);
  assert.equal(value("Protocol"), "MoQ draft-18 · WebTransport");
  assert.equal(value("Round trip"), "38 ms · lowest 30 ms");
  assert.equal(value("Lost packets"), "4 of 2000 · 0.2% · 0.0% now");
  assert.equal(value("Send bandwidth"), "3.2 Mbps estimated");
  assert.equal(value("Connected for"), "1:05");
  assert.equal(value("Reconnects"), "1");
  assert.equal(value("Waiting to send"), "2 KB");
  assert.ok(rows.some((r) => r.heading === "You send: Camera"));
  assert.equal(value("Codec"), "VP8");
  assert.equal(value("Frames dropped"), "2");
  assert.equal(value("Encoder queue"), "1 frames");
  assert.equal(sendRows(STATS, ["screen"]).length, 0);
  assert.match(locationNote({ ...WHERE, source: "page" }), /most likely/);
  assert.equal(connectionRows(STATS, { ...WHERE, source: "page" }).find((r) => r[0] === "Location")[1], "MAA, Chennai, likely");
  assert.equal(connectionRows(STATS, null).find((r) => r[0] === "Location")[1], "Not known");

  const theirs = personRows(STATS.receive[0]);
  const their = (label) => theirs.filter((r) => r[0] === label).map((r) => r[1]);
  assert.deepEqual(theirs.filter((r) => r.heading).map((r) => r.heading), ["Camera", "Sound"]);
  assert.deepEqual(their("Codec"), ["H.264", "Opus"]);
  assert.deepEqual(their("Delay"), ["142 ms capture to screen", "160 ms capture to speaker"]);
  assert.deepEqual(their("Skipped groups"), ["1"]);
  assert.deepEqual(their("Freezes"), ["2 · 1.5 s in all"]);
  assert.deepEqual(their("Late packets"), ["3"]);
  assert.deepEqual(personRows({ tracks: {} }), [["Nothing arriving", "No camera or sound from them right now."]]);
});
