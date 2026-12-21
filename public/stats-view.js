// The words and numbers of the call's Stats view: one short line for each
// tile and the rows of the panel that opens on hover, from
// room.getStats(). Nothing here touches the page, so it is tested in Node.
//
// Copyright the moqqy authors. Licensed under MIT OR Apache-2.0.

import { codecName } from "./moqqy/media.js";

const DOT = " · ";

const known = (v) => v !== null && v !== undefined && Number.isFinite(v);

/** 850 kbps, 1.4 Mbps. */
export function bitrate(bps) {
  if (!known(bps)) return null;
  if (bps >= 1_000_000) return `${(bps / 1_000_000).toFixed(bps >= 10_000_000 ? 0 : 1)} Mbps`;
  return `${Math.round(bps / 1000)} kbps`;
}

/** 1:05 or 1:02:05. */
export function duration(ms) {
  if (!known(ms)) return null;
  const s = Math.floor(ms / 1000);
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const two = (n) => String(n).padStart(2, "0");
  return h ? `${h}:${two(m)}:${two(s % 60)}` : `${m}:${two(s % 60)}`;
}

const ms = (v) => (known(v) ? `${Math.round(v)} ms` : null);
const fps = (v) => (known(v) ? `${Math.round(v)} fps` : null);
const size = (t) => (t?.width && t?.height ? `${t.width}×${t.height}` : null);
const percent = (rate) => (known(rate) ? `${(rate * 100).toFixed(rate < 0.1 ? 1 : 0)}%` : null);
const codec = (c) => (!c ? null : c === "opus" ? "Opus" : codecName(c));
const bytes = (n) => (!known(n) ? null : n >= 1_048_576 ? `${(n / 1_048_576).toFixed(1)} MB` : n >= 1024 ? `${Math.round(n / 1024)} KB` : `${n} B`);
const line = (...parts) => parts.filter(Boolean).join(DOT);

/** Where the relay is, and how the answer was found. */
export function locationText(where) {
  if (!where) return null;
  return where.source === "relay" ? where.name : `${where.name}, likely`;
}

/** The note under the location: it comes from a request of its own. */
export function locationNote(where) {
  if (!where) return "Not known: the relay's host did not say.";
  return where.source === "relay"
    ? "From the relay's own host, in a request separate from the call. It nearly always reaches the same data center."
    : "The relay's host would not answer this page, so this is where your browser meets Cloudflare. The relay is most likely served from the same place.";
}

/** The line at the top of the call: where the relay is and the round trip. */
export function connectionLine(stats, where) {
  const c = stats?.connection;
  if (!c) return "";
  const rtt = c.rttSource === "http" && known(c.rttMs) ? `≈${ms(c.rttMs)}` : ms(c.rttMs);
  return line(locationText(where) ?? c.relayHost, rtt, known(c.recentLossRate) && c.recentLossRate > 0 ? `${percent(c.recentLossRate)} lost` : null);
}

/** The line on your own tile: what you send (the camera, or the screen). */
export function sendLine(stats, kind = "video") {
  const v = stats?.send?.[kind];
  const a = kind === "video" ? stats?.send?.audio : null;
  if (!v && !a) return kind === "video" && stats?.connection?.state === "connected" ? "nothing" : "";
  if (!v) return line("sound only", bitrate(a.bitrate));
  return line(size(v), fps(v.fps), bitrate(v.bitrate));
}

/** The line on someone's tile: what arrives from them, for one kind of track. */
export function receiveLine(person, kind = "video") {
  const t = person?.tracks?.[kind];
  const a = person?.tracks?.audio;
  if (!t) return a ? line("Sound only", bitrate(a.bitrate), ms(a.delayMs)) : "";
  return line(size(t), fps(t.fps), bitrate(t.bitrate), ms(t.delayMs));
}

/**
 * Rows for the relay connection. A row is [label, value], or { heading }
 * to start a group.
 */
export function connectionRows(stats, where) {
  const c = stats?.connection ?? {};
  return keep([
    { heading: "Relay" },
    ["Location", locationText(where) ?? "Not known"],
    ["", locationNote(where)],
    ["Host", c.relayHost],
    ["Software", c.relaySoftware],
    ["Protocol", line(c.draft ? `MoQ ${c.draft}` : null, c.transport)],
    ["State", c.state],
    ["Round trip", c.rttSource === "http" ? (known(c.rttMs) ? `≈${ms(c.rttMs)}, timed over HTTP to the relay's host` : null) : line(ms(c.rttMs), known(c.minRttMs) ? `lowest ${ms(c.minRttMs)}` : null)],
    ["", c.state === "connected" && !known(c.packetsSent) ? "This browser doesn't report the call connection's own round trip, loss or bandwidth." : null],
    ["Lost packets", known(c.packetsLost) ? line(`${c.packetsLost} of ${c.packetsSent}`, percent(c.lossRate), known(c.recentLossRate) ? `${percent(c.recentLossRate)} now` : null) : null],
    ["Send bandwidth", bitrate(c.sendRate) && `${bitrate(c.sendRate)} estimated`],
    ["Connected for", duration(c.connectedForMs)],
    ["Reconnects", known(c.reconnects) ? String(c.reconnects) : null],
    ["Waiting to send", bytes(c.queuedBytes)],
    ["Groups given up", known(c.droppedGroups) ? String(c.droppedGroups) : null],
  ]);
}

/** Rows for what you send, for the kinds asked for. */
export function sendRows(stats, kinds = ["video", "audio"]) {
  const rows = [];
  for (const kind of kinds) {
    const s = stats?.send?.[kind];
    if (!s) continue;
    rows.push({ heading: `You send: ${{ video: "Camera", screen: "Screen", audio: "Microphone" }[kind]}` });
    rows.push(["Codec", codec(s.codec)]);
    if (kind !== "audio") {
      rows.push(["Picture", line(size(s), fps(s.fps))]);
      rows.push(["Frames dropped", known(s.dropped) ? line(String(s.dropped), known(s.droppedPerSecond) && s.droppedPerSecond > 0 ? `${Math.round(s.droppedPerSecond)} a second now` : null) : null]);
      rows.push(["Encoder queue", known(s.encodeQueue) ? `${s.encodeQueue} frames` : null]);
    }
    rows.push(["Bitrate", bitrate(s.bitrate)]);
  }
  return keep(rows);
}

/** Your own tile's panel: the relay connection, then your camera and microphone. */
export function selfRows(stats, where) {
  return [...connectionRows(stats, where), ...sendRows(stats, ["video", "audio"])];
}

/** Drops rows with nothing to show; headings stay. */
function keep(rows) {
  return rows.filter((r) => r.heading || (r[1] !== null && r[1] !== undefined && r[1] !== ""));
}

/** Rows for someone's tile panel: what arrives from them. */
export function personRows(person, kinds = ["video", "audio"]) {
  const rows = [];
  for (const kind of kinds) {
    const t = person?.tracks?.[kind];
    if (!t) continue;
    rows.push({ heading: { video: "Camera", screen: "Screen", audio: "Sound" }[kind] });
    rows.push(["Codec", codec(t.codec)]);
    if (kind !== "audio") rows.push(["Picture", line(size(t), fps(t.fps))]);
    rows.push(["Bitrate", bitrate(t.bitrate)]);
    rows.push(["Delay", known(t.delayMs) ? `${ms(t.delayMs)} capture to ${kind === "audio" ? "speaker" : "screen"}` : null]);
    if (kind !== "audio") {
      rows.push(["Late groups", known(t.lateGroups) ? String(t.lateGroups) : null]);
      rows.push(["Skipped groups", known(t.skippedGroups) ? String(t.skippedGroups) : null]);
      rows.push(["Freezes", known(t.freezes) ? line(String(t.freezes), t.freezeMs ? `${(t.freezeMs / 1000).toFixed(1)} s in all` : null) : null]);
      rows.push(["Buffered", known(t.buffered) ? `${t.buffered} pictures` : null]);
    } else {
      rows.push(["Late packets", known(t.late) ? String(t.late) : null]);
    }
  }
  if (!rows.length) rows.push(["Nothing arriving", "No camera or sound from them right now."]);
  return keep(rows);
}

/** A note for every panel: how delay is measured. */
export const DELAY_NOTE = "Delay compares the sender's clock with yours, so clocks that disagree shift it.";
