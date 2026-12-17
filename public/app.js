// moqqy-meet: start a call, share its link, talk.
//
// Everything about the call comes from moqqy's meet library (./moqqy/meet,
// a copy of moqqy's web client). This file is the app around it: the
// views, the tiles and the buttons, shaped by the deployment's settings
// from /api/config (title, colour, which features are on, who may start
// a call).
//
// Copyright the moqqy authors. Licensed under MIT OR Apache-2.0.

import { Room, parseCode } from "./moqqy/meet/index.js";
import { fitTiles } from "./layout.js";

const $ = (id) => document.getElementById(id);
const VIEWS = ["home", "setup", "call", "end"];
let view = "home";
let code = null;
/** @type {Room | null} */
let room = null;
/** tile key ("self", "<id>", "<id>:screen") -> element */
const tiles = new Map();
/** The deployment's settings; GET /api/config replaces these. */
let config = { title: "Meet", accent: "", features: ["chat", "screen", "hand"], create: "open", turnstileSiteKey: "", maxParticipants: 0, media: false };
let turnstileToken = "";
const has = (feature) => config.features.includes(feature);

// --- Settings --------------------------------------------------------------

async function loadConfig() {
  const r = await fetch("/api/config").catch(() => null);
  if (r?.ok) config = { ...config, ...(await r.json()) };
  document.title = config.title;
  $("home-title").textContent = config.title;
  if (config.accent) document.documentElement.style.setProperty("--accent", config.accent);
  for (const el of document.querySelectorAll("[data-feature]")) el.hidden = !has(el.dataset.feature);
  $("call").classList.toggle("no-chat", !has("chat"));
  $("home-create").hidden = config.create === "closed";
  $("home-closed").hidden = config.create !== "closed";
  $("home-key").hidden = $("home-key-label").hidden = config.create !== "key";
  if (config.create === "turnstile" && config.turnstileSiteKey) loadTurnstile();
}

/** The Turnstile check people pass before starting a call. */
function loadTurnstile() {
  $("home-turnstile").hidden = false;
  $("home-new").disabled = true;
  window.onTurnstileLoad = () =>
    window.turnstile.render("#home-turnstile", {
      sitekey: config.turnstileSiteKey,
      action: "create-meeting",
      callback: (token) => {
        turnstileToken = token;
        $("home-new").disabled = false;
      },
      "expired-callback": () => {
        turnstileToken = "";
        $("home-new").disabled = true;
      },
    });
  const script = document.createElement("script");
  script.src = "https://challenges.cloudflare.com/turnstile/v0/api.js?onload=onTurnstileLoad&render=explicit";
  script.async = true;
  document.head.append(script);
}

function show(name) {
  view = name;
  for (const v of VIEWS) $(v).hidden = v !== name;
}

// --- Home and setup ----------------------------------------------------

async function route() {
  const match = location.pathname.match(/^\/r\/([^/]+)$/);
  if (!match) return show("home");
  code = parseCode(match[1]);
  if (!code) return end("No such call", "That link does not name a call.");
  if (code !== match[1]) history.replaceState(null, "", `/r/${code}`);
  const info = await fetch(`/api/meet/${code}`).then((r) => r.json()).catch(() => ({ exists: false }));
  if (!info.exists) return end("No such call", "This call does not exist. Check the code, or start a new call.");
  $("setup-code").textContent = code;
  $("setup-who").textContent = info.count ? `In the call: ${info.people.join(", ")}` : "Nobody is in the call yet.";
  $("setup-name").value = localStorage.getItem("meet.name") ?? "";
  show("setup");
  $("setup-name").focus();
}

$("home-new").onclick = async () => {
  const body = config.create === "key" ? { key: $("home-key").value } : config.create === "turnstile" ? { turnstile: turnstileToken } : {};
  const r = await fetch("/api/meet", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) }).catch(() => null);
  if (r?.status === 403) {
    if (config.create === "turnstile") window.turnstile?.reset();
    return homeError(config.create === "key" ? "That key is not right." : "Could not check you are a person. Try again.");
  }
  if (!r?.ok) return homeError("Could not start a call. Try again.");
  const { room: id } = await r.json();
  history.pushState(null, "", `/r/${id}`);
  route();
};

$("home-join").onsubmit = (e) => {
  e.preventDefault();
  const typed = parseCode($("home-code").value);
  if (!typed) return homeError("That is not a call code. Codes look like kfr-tmb-wad.");
  history.pushState(null, "", `/r/${typed}`);
  route();
};

function homeError(text) {
  $("home-error").textContent = text;
  $("home-error").hidden = false;
}

$("setup-go").onclick = () => join($("setup-name").value.trim() || "Guest");
$("setup-name").onkeydown = (e) => e.key === "Enter" && $("setup-go").click();
addEventListener("popstate", route);

// --- The call ------------------------------------------------------------

async function join(name) {
  localStorage.setItem("meet.name", name);
  room = new Room({ url: `/api/meet/${code}/ws`, name });

  room.on("connectionStateChanged", status);
  room.on("mediaStateChanged", status);
  room.on("participantJoined", (p) => remoteTile(p));
  room.on("participantUpdated", (p) => remoteTile(p));
  room.on("participantLeft", (p) => {
    removeTile(p.id);
    removeTile(`${p.id}:screen`);
  });
  room.on("trackPublished", (track, p) => {
    if (track.kind === "screen") screenTile(p);
    else if (track.kind === "video") track.attach(remoteTile(p));
  });
  room.on("trackUnpublished", (track, p) => {
    if (track.kind === "screen") removeTile(`${p.id}:screen`);
  });
  room.on("localTrackPublished", selfTile);
  room.on("localTrackUnpublished", selfTile);
  room.localParticipant.on("updated", selfTile);
  if (has("chat")) room.on("message", addChat);
  room.on("error", (e) => console.warn(e.message));
  room.on("disconnected", (reason) => {
    const text = {
      left: ["You left the call", ""],
      "not-found": ["No such call", "This call does not exist."],
      removed: ["You were removed", "Someone took you out of the call."],
      full: ["The call is full", "Try again later."],
      unreachable: ["Could not connect", "The call's server could not be reached."],
    }[reason] ?? ["The call ended", ""];
    end(...text);
  });

  show("call");
  selfTile();
  try {
    await room.join();
  } catch {
    return; // "disconnected" has shown why.
  }
  if (has("chat")) for (const m of room.messages) addChat(m);
  for (const p of room.participants.values()) remoteTile(p);
  // Turn devices on after joining, so the call starts even if a device is refused.
  await room.localParticipant.setMicrophoneEnabled(true).catch(() => {});
  await room.localParticipant.setCameraEnabled(true).catch(() => {});
  // This click joined the call, so sound may start.
  room.startAudio();
  controls();
}

function status() {
  if (!room) return;
  const media = { connected: "", connecting: " · connecting media", reconnecting: " · reconnecting media", unsupported: " · this browser cannot send video", off: "" }[room.mediaState];
  const relay = room.relay ? "" : " · chat only (no relay set)";
  $("status").textContent = `${code} · ${room.connectionState}${media ?? ""}${relay}`;
  $("ctl-sound").hidden = !room.audioBlocked;
}

function controls() {
  const me = room.localParticipant;
  $("ctl-mic").setAttribute("aria-pressed", String(me.isMicrophoneEnabled));
  $("ctl-cam").setAttribute("aria-pressed", String(me.isCameraEnabled));
  $("ctl-screen").setAttribute("aria-pressed", String(me.isScreenShareEnabled));
  $("ctl-hand").setAttribute("aria-pressed", String(me.handRaised));
  status();
}

$("ctl-mic").onclick = async () => {
  await room.localParticipant.setMicrophoneEnabled(!room.localParticipant.isMicrophoneEnabled).catch(() => {});
  controls();
};
$("ctl-cam").onclick = async () => {
  await room.localParticipant.setCameraEnabled(!room.localParticipant.isCameraEnabled).catch(() => {});
  controls();
};
$("ctl-screen").onclick = async () => {
  await room.localParticipant.setScreenShareEnabled(!room.localParticipant.isScreenShareEnabled).catch(() => {});
  controls();
};
$("ctl-hand").onclick = () => {
  room.localParticipant.setHandRaised(!room.localParticipant.handRaised);
  controls();
};
$("ctl-sound").onclick = async () => {
  await room.startAudio();
  status();
};
$("ctl-leave").onclick = () => room.leave();

$("chat-form").onsubmit = (e) => {
  e.preventDefault();
  if (room.sendMessage($("chat-input").value)) $("chat-input").value = "";
};

const shownChat = new Set();
function addChat(m) {
  // After a reconnect the room sends recent chat again; show each line once.
  if (shownChat.has(m.id)) return;
  shownChat.add(m.id);
  const li = document.createElement("li");
  if (m.kind === "text") {
    const who = document.createElement("b");
    who.textContent = m.name || "Guest";
    li.append(who, document.createTextNode(m.text));
  } else {
    li.className = "system";
    li.textContent = `${m.name || "Guest"} ${m.kind === "join" ? "joined" : "left"}`;
  }
  $("chat-list").append(li);
  li.scrollIntoView({ block: "end" });
}

function end(title, text) {
  for (const key of [...tiles.keys()]) removeTile(key);
  room = null;
  $("end-title").textContent = title;
  $("end-text").textContent = text;
  show("end");
}

// --- Tiles ---------------------------------------------------------------

function tile(key) {
  let el = tiles.get(key);
  if (!el) {
    el = document.createElement("div");
    el.className = "tile";
    el.dataset.key = key;
    el.innerHTML = `<div class="initial"></div><span class="label"></span>`;
    $("stage").append(el);
    tiles.set(key, el);
    layout();
  }
  return el;
}

function removeTile(key) {
  tiles.get(key)?.remove();
  if (tiles.delete(key)) layout();
}

function label(el, p, suffix = "") {
  el.querySelector(".label").textContent = `${p.name || "Guest"}${suffix}`;
  el.querySelector(".initial").textContent = (p.name || "?").slice(0, 1).toUpperCase();
  el.classList.toggle("speaking-off", !suffix && !p.isMicrophoneEnabled);
  el.classList.toggle("hand", !suffix && p.handRaised);
}

function selfTile() {
  if (!room) return;
  const me = room.localParticipant;
  const el = tile("self");
  label(el, me, " (you)");
  el.classList.toggle("speaking-off", !me.isMicrophoneEnabled);
  el.classList.toggle("hand", me.handRaised);
  const camera = me.videoTrack;
  const video = el.querySelector("video");
  if (camera && !video) el.prepend(camera.attach());
  if (!camera && video) video.remove();
  if (view === "call") controls();
}

function remoteTile(p) {
  const el = tile(p.id);
  label(el, p);
  // The camera's canvas stays in the tile; it is hidden while the camera is off.
  const canvas = p.videoTrack.attach();
  if (canvas.parentElement !== el) el.prepend(canvas);
  canvas.hidden = !p.isCameraEnabled;
  return el;
}

function screenTile(p) {
  const el = tile(`${p.id}:screen`);
  el.classList.add("screen");
  label(el, p, "'s screen");
  const canvas = p.screenTrack.attach();
  if (canvas.parentElement !== el) el.prepend(canvas);
}

/** Sizes every tile the same, as large as the stage allows. */
function layout() {
  const stage = $("stage");
  const grid = fitTiles(tiles.size, stage.clientWidth - 16, stage.clientHeight - 16, 8);
  if (!grid) return;
  for (const el of tiles.values()) {
    el.style.width = `${grid.w}px`;
    el.style.height = `${grid.h}px`;
  }
}
addEventListener("resize", layout);

// --- For the browser test (e2e/app.mjs) ----------------------------------

window.meetApp = {
  state() {
    const r = room;
    const me = r?.localParticipant;
    return {
      view,
      code,
      connected: r?.connectionState === "connected",
      mediaState: r?.mediaState ?? null,
      relay: !!r?.relay,
      namespace: r?.prefix ?? null,
      self: me ? { id: me.id, name: me.name, mic: me.isMicrophoneEnabled, cam: me.isCameraEnabled, hand: me.handRaised, media: me.media, sending: [...me.tracks.values()].filter((t) => t.published).map((t) => t.kind) } : null,
      peers: r
        ? [...r.participants.values()].map((p) => ({
            id: p.id,
            name: p.name,
            mic: p.isMicrophoneEnabled,
            cam: p.isCameraEnabled,
            hand: p.handRaised,
            video: p.videoTrack.state === "off" ? null : { state: p.videoTrack.state, frames: p.videoTrack.stats?.frames ?? 0 },
            audio: p.audioTrack.state === "off" ? null : { state: p.audioTrack.state, played: p.audioTrack.stats?.played ?? 0 },
          }))
        : [],
      chat: r ? r.messages.map((m) => ({ kind: m.kind, name: m.name, text: m.text })) : [],
      tiles: [...tiles.keys()],
      config,
    };
  },
};

await loadConfig();
route();
