// moqqy-meet in headless Chrome: two people in one call.
//
// Runs the app under `wrangler dev` (the real Worker and room
// Durable Object), then:
//
//   1. Ada starts a call from the home page and joins it.
//   2. Bob opens the call's link on a phone-sized screen, sees Ada is
//      there, and joins.
//   3. Each sees the other's tile; chat goes both ways; Ada's camera off,
//      microphone off and Bob's raised hand show on the other side.
//   4. With MOQ_RELAY_URL set (a draft-18 relay with its token), media
//      over MoQ too: each decodes the other's video and plays their audio,
//      and Ada's camera off and on again is a new run that Bob picks up.
//   5. Bob leaves; Ada's grid drops him and the chat says he left.
//
// Screenshots of each step go to the directory given (default
// ./e2e-screenshots).
//
//   node e2e/app.mjs [screenshot directory]
//
// Optional: CHROME (browser path), WRANGLER, MOQ_RELAY_URL.
//
// Copyright the moqqy authors. Licensed under MIT OR Apache-2.0.

import { mkdir, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import { sleep, startChrome, waitFor } from "./chrome.mjs";
import { startWorker } from "./wrangler.mjs";

const OUT = resolve(process.argv[2] || "e2e-screenshots");
const DESKTOP = { width: 1440, height: 900, deviceScaleFactor: 1, mobile: false };
const PHONE = { width: 390, height: 844, deviceScaleFactor: 2, mobile: true };

const log = (...args) => console.log(`[app ${new Date().toISOString().slice(11, 19)}]`, ...args);

await mkdir(OUT, { recursive: true });
const worker = await startWorker();
const MEDIA = worker.media;
const chrome = await startChrome(["--hide-scrollbars"]);
let failed = false;

async function screenshot(page, name) {
  const shot = await page.send("Page.captureScreenshot", { format: "png" });
  await writeFile(join(OUT, `${name}.png`), Buffer.from(shot.data, "base64"));
}

/** The whole page, past the bottom of the window. */
async function screenshotFull(page, name) {
  const shot = await page.send("Page.captureScreenshot", { format: "png", captureBeyondViewport: true });
  await writeFile(join(OUT, `${name}.png`), Buffer.from(shot.data, "base64"));
}

async function openPage(url, size) {
  const page = await chrome.open("about:blank");
  await page.send("Page.enable");
  await page.send("Emulation.setDeviceMetricsOverride", size);
  await page.send("Page.navigate", { url });
  await waitFor(`${url} to load`, () => page.eval(() => document.readyState === "complete" && !!window.meetApp).catch(() => false));
  return page;
}

/** What the relay URL looks like, without its token: the browser needs an https URL. */
function relayShape(value) {
  try {
    const url = new URL(value);
    return `a ${url.protocol} URL to ${url.hostname} with ${url.pathname.length > 1 ? "a path" : "no path"}${url.protocol === "https:" ? "" : ", but WebTransport needs https"}`;
  } catch {
    return `not a URL (${value.length} characters); it should look like https://relay.example.com/<token>`;
  }
}

const state = (page) => page.eval(() => window.meetApp.state());
const click = (page, id) => page.eval((id) => document.getElementById(id).click(), id);
const type = (page, id, value) =>
  page.eval(
    ([id, value]) => {
      const input = document.getElementById(id);
      input.value = value;
      input.dispatchEvent(new Event("input", { bubbles: true }));
    },
    [id, value],
  );
const peer = async (page, name) => (await state(page)).peers.find((p) => p.name === name);

try {
  const BASE = worker.base;
  log(`Worker up at ${BASE}; media over MoQ ${MEDIA ? "on" : "off (no MOQ_RELAY_URL)"}`);
  if (MEDIA) log(`MOQ_RELAY_URL is ${relayShape((process.env.MOQ_RELAY_URL ?? "").trim())}`);

  // 1. Ada starts a call.
  const ada = (globalThis.adaPage = await openPage(`${BASE}/`, DESKTOP));
  await sleep(600);
  await screenshot(ada, "1-home-desktop");
  await screenshotFull(ada, "1-home-full-desktop");
  const visitor = await openPage(`${BASE}/`, PHONE);
  await sleep(600);
  await screenshot(visitor, "1-home-phone");
  await click(ada, "home-new");
  await waitFor("Ada's setup", async () => (await state(ada)).view === "setup");
  const defaults = await ada.eval(() => ({
    name: document.getElementById("setup-name").value,
    resolution: document.getElementById("setup-resolution").value,
  }));
  if (!/^[A-Z][a-z]+ [A-Z][a-z]+ [0-9]{3}$/.test(defaults.name) || defaults.resolution !== "480") {
    throw new Error(`Unexpected defaults for a new guest: ${JSON.stringify(defaults)}`);
  }
  await type(ada, "setup-name", "Ada Lovelace");
  await sleep(500);
  await screenshot(ada, "2-setup-desktop");
  // Capture Ada's signaling socket so we can drop a chat delivery and
  // verify that the reconnect welcome fills the gap.
  await ada.eval(() => {
    const NativeWebSocket = window.WebSocket;
    window.WebSocket = class extends NativeWebSocket {
      constructor(url) {
        super(url);
        if (String(url).includes("/api/meet/")) window.testSignaling = this;
      }
    };
  });
  await click(ada, "setup-go");
  const adaIn = await waitFor("Ada in the call", async () => {
    const s = await state(ada);
    return s.view === "call" && s.connected && s.self?.cam ? s : null;
  }, 60_000);
  const selfParent = () => ada.eval(() => document.querySelector('.tile[data-key="self"]').parentElement.id);
  const toggleSelf = () => ada.eval(() => document.querySelector('.tile[data-key="self"] .tile-pin').click());
  await toggleSelf();
  await waitFor("local video fills the stage", async () => await selfParent() === "spot");
  await toggleSelf();
  await waitFor("local video returns to its corner", async () => await selfParent() === "self-view");
  const code = adaIn.code;
  log(`call ${code}; Ada is ${adaIn.self.id}`);
  if (!/^[a-hjkmnp-z]{3}-[a-hjkmnp-z]{3}-[a-hjkmnp-z]{3}$/.test(code)) throw new Error(`odd code ${code}`);
  if ((await ada.eval(() => location.pathname)) !== `/join/${code}`) throw new Error("the address bar does not show the call");
  if (!(await state(ada)).tiles.includes("self")) throw new Error("no tile for Ada herself");

  // 2. Bob opens the link on a phone, typed in capitals with no dashes.
  const bob = (globalThis.bobPage = await openPage(`${BASE}/r/${code.replaceAll("-", "").toUpperCase()}`, PHONE));
  await waitFor("Bob's setup", async () => (await state(bob)).view === "setup");
  if ((await bob.eval(() => location.pathname)) !== `/join/${code}`) throw new Error("an old /r/ link with a typed code is not tidied to /join/ in the address bar");
  await waitFor("Bob sees Ada is there", () => bob.eval(() => /Ada Lovelace/.test(document.getElementById("setup-who").textContent)));
  if (MEDIA) {
    // The check before joining opens the call's real relay session.
    await waitFor("Bob's relay check", () => bob.eval(() => document.getElementById("setup-relay-retry").textContent !== "Checking…"), 20_000);
    if (!(await bob.eval(() => document.getElementById("setup-relay").hidden))) throw new Error("the relay check warns although the relay is reachable");
  }
  await type(bob, "setup-name", "Bob");
  await screenshot(bob, "2-setup-phone");
  await click(bob, "setup-go");
  await waitFor("Bob in the call", async () => (await state(bob)).connected);

  // 3. People, tiles, chat, toggles.
  await waitFor("each sees the other", async () => (await peer(ada, "Bob")) && (await peer(bob, "Ada Lovelace")));
  for (const [page, who] of [[ada, "Ada"], [bob, "Bob"]]) {
    await waitFor(`${who}'s two tiles`, async () => (await state(page)).tiles.length === 2);
    const size = await page.eval(() => {
      const t = document.querySelector(".tile");
      const s = document.getElementById("stage");
      return { w: t.offsetWidth, h: t.offsetHeight, sw: s.clientWidth, sh: s.clientHeight };
    });
    if (size.w < 100 || size.h < 60) throw new Error(`${who}'s tiles are tiny: ${JSON.stringify(size)}`);
    log(`${who}'s tiles are ${size.w}x${size.h} in a ${size.sw}x${size.sh} stage`);
  }
  await waitFor("join lines in the chat", async () => {
    const names = (await state(ada)).chat.filter((m) => m.kind === "join").map((m) => m.name);
    return names.includes("Ada Lovelace") && names.includes("Bob");
  });
  await type(bob, "chat-input", "Hi Ada!");
  await bob.eval(() => document.getElementById("chat-form").requestSubmit());
  await waitFor("Ada gets Bob's message", async () => (await state(ada)).chat.some((m) => m.kind === "text" && m.text === "Hi Ada!"));
  await type(ada, "chat-input", "Hello Bob <b>not bold</b>");
  await ada.eval(() => document.getElementById("chat-form").requestSubmit());
  await waitFor("Bob gets Ada's reply", async () => (await state(bob)).chat.some((m) => m.text === "Hello Bob <b>not bold</b>"));
  if (await bob.eval(() => [...document.querySelectorAll("#chat-list li")].at(-1).querySelectorAll("b").length !== 1)) throw new Error("chat text was read as HTML");

  await sleep(800);
  await screenshot(ada, "3-call-desktop");
  await screenshot(bob, "4-call-phone");

  if (MEDIA) {
    // 4. Media over MoQ, both ways.
    await waitFor(
      "video and audio both ways",
      async () => {
        const [a, b] = [await peer(bob, "Ada Lovelace"), await peer(ada, "Bob")];
        const [sa, sb] = [await state(ada), await state(bob)];
        log(
          `Bob←Ada video ${a?.video?.frames ?? "-"} audio ${a?.audio?.played ?? "-"}; Ada←Bob video ${b?.video?.frames ?? "-"} audio ${b?.audio?.played ?? "-"}; ` +
            `media Ada ${sa.mediaState} (sends ${sa.self?.sending}), Bob ${sb.mediaState} (sends ${sb.self?.sending})`,
        );
        return a?.video?.frames > 10 && a?.audio?.played > 5 && b?.video?.frames > 10 && b?.audio?.played > 5;
      },
      90_000,
    );
    const a = await state(ada);
    if (!a.namespace?.startsWith(`moqqy/meet/${code}/`)) throw new Error(`Ada publishes under ${a.namespace}`);
    if (!a.self.sending.includes("audio") || !a.self.sending.includes("video")) throw new Error(`Ada sends ${a.self.sending}`);
    log(`Ada publishes ${a.namespace} with tracks ${a.self.sending.join(", ")}`);
    await screenshot(ada, "3-call-desktop-media");
    await screenshot(bob, "4-call-phone-media");

    // 5. Stats: a line on every tile, the relay's place and round trip on top.
    await click(ada, "ctl-stats");
    await click(bob, "ctl-stats");
    await waitFor(
      "stats lines on Ada's and Bob's tiles",
      async () => {
        const [sa, sb] = [await state(ada), await state(bob)];
        const bobLine = sa.stats.lines[sb.self.id] ?? "";
        const adaLine = sb.stats.lines[sa.self.id] ?? "";
        log(`stats: Ada sees Bob "${bobLine}", self "${sa.stats.lines.self}", top "${sa.stats.relayLine}"; Bob sees Ada "${adaLine}"`);
        return /fps/.test(bobLine) && /kbps|Mbps/.test(bobLine) && /fps/.test(adaLine) && /^You send/.test(sa.stats.lines.self ?? "") && / ms/.test(sa.stats.relayLine ?? "");
      },
      30_000,
    );
    const where = (await state(ada)).stats.where;
    log(`relay location: ${where ? `${where.name}, found by asking the ${where.source === "relay" ? "relay's host" : "page's host (the relay's host did not answer this page)"}` : "not found (neither host answered /cdn-cgi/trace)"}`);
    const numbers = await ada.eval(() => window.meetApp.roomStats());
    log(`Ada's connection: ${JSON.stringify(numbers.connection)}`);
    log(`Ada sends: ${JSON.stringify(numbers.send)}`);
    log(`Ada receives: ${JSON.stringify(numbers.receive.map((p) => p.tracks))}`);
    if (!(numbers.connection.rttMs > 0)) log("note: this Chrome reports no WebTransport round trip");
    log(`WebTransport getStats in this Chrome: ${JSON.stringify(await ada.eval(() => window.meetApp.transportStatsProbe()))}`);
    await ada.eval(() => document.querySelector(".grid .tile .tile-stats-line")?.click());
    await sleep(300);
    await screenshot(ada, "3-call-desktop-stats");
    await screenshot(bob, "4-call-phone-stats");
    await ada.eval(() => document.querySelector(".grid .tile .tile-stats-line")?.click());
    await click(ada, "ctl-stats");
    await click(bob, "ctl-stats");
  }

  // Switch one participant offline and back online without rejoining. This
  // exercises browser events and signaling; CI with a relay also verifies
  // that a new media run replaces the old connection and frames keep flowing.
  const beforeNetwork = await state(ada);
  await ada.send("Network.enable");
  try {
    await ada.send("Network.emulateNetworkConditions", {offline: true, latency: 0, downloadThroughput: -1, uploadThroughput: -1, connectionType: "none"});
    await waitFor("Ada's browser to observe offline", () => ada.eval(() => !navigator.onLine));
    await sleep(1000);
  } finally {
    await ada.send("Network.emulateNetworkConditions", {offline: false, latency: 0, downloadThroughput: -1, uploadThroughput: -1, connectionType: "cellular4g"});
  }
  await waitFor("Ada to recover after the network switch", async () => {
    const s = await state(ada);
    return s.connected && s.peers.length === 1 && s.self.id === beforeNetwork.self.id;
  }, 60_000);
  await type(ada, "chat-input", "Back after switching networks");
  await ada.eval(() => document.getElementById("chat-form").requestSubmit());
  await waitFor("Bob receives chat after the network switch", async () => (await state(bob)).chat.some(m => m.text === "Back after switching networks"));
  if (MEDIA) {
    await waitFor("Ada republishes on a new media connection", async () => {
      const s = await state(ada);
      return s.mediaState === "connected" && s.self.media?.video > beforeNetwork.self.media.video;
    }, 60_000);
    await sleep(1000);
    const last = await peer(bob, "Ada Lovelace");
    await waitFor("video and audio keep arriving after the switch", async () => {
      const incoming = await peer(bob, "Ada Lovelace");
      return incoming?.video?.frames > (last?.video?.frames ?? 0) + 5 && incoming?.audio?.played > (last?.audio?.played ?? 0) + 3;
    }, 60_000);
  }
  log("network switch recovered with the same participant id");

  await ada.eval(() => {
    const socket = window.testSignaling;
    const original = socket.onmessage;
    socket.onmessage = event => {
      if (event.data.includes("Chat sent during reconnect")) socket.close(1000, "test reconnect");
      else original.call(socket, event);
    };
  });
  await type(bob, "chat-input", "Chat sent during reconnect");
  await bob.eval(() => document.getElementById("chat-form").requestSubmit());
  await waitFor("Ada catches up on missed chat after reconnecting", async () => {
    const s = await state(ada);
    return s.connected && s.chat.filter(m => m.text === "Chat sent during reconnect").length === 1;
  });

  // Ada's camera off, then her microphone.
  const firstRun = (await state(ada)).self.media?.video;
  await click(ada, "ctl-cam");
  await waitFor("Bob sees Ada's camera off", async () => (await peer(bob, "Ada Lovelace"))?.cam === false);
  if (MEDIA) await waitFor("Bob stops Ada's video", async () => !(await peer(bob, "Ada Lovelace"))?.video);
  await click(ada, "ctl-mic");
  await waitFor("Bob sees Ada muted", async () => (await peer(bob, "Ada Lovelace"))?.mic === false);
  await screenshot(bob, "5-ada-camera-off-phone");

  // And back on: a new run of the same track.
  await click(ada, "ctl-cam");
  await click(ada, "ctl-mic");
  await waitFor("Bob sees Ada's camera on", async () => (await peer(bob, "Ada Lovelace"))?.cam === true);
  if (MEDIA) {
    const run = await waitFor("a new video run", async () => {
      const r = (await state(ada)).self.media?.video;
      return r && r !== firstRun ? r : null;
    });
    log(`camera back on as run ${run} (was ${firstRun})`);
    await waitFor("Bob decodes Ada's camera again", async () => (await peer(bob, "Ada Lovelace"))?.video?.frames > 5, 60_000);
  }

  // Bob raises his hand.
  await click(bob, "ctl-hand");
  await waitFor("Ada sees Bob's hand", async () => (await peer(ada, "Bob"))?.hand === true);

  // 5. Bob leaves.
  await click(bob, "ctl-leave");
  await waitFor("Bob's end screen", async () => (await state(bob)).view === "end");
  await screenshot(bob, "6-left-phone");
  await waitFor("Ada's grid drops Bob", async () => {
    const s = await state(ada);
    return s.peers.length === 0 && s.tiles.length === 1;
  });
  await waitFor("'Bob left' in the chat", async () => (await state(ada)).chat.some((m) => m.kind === "leave" && m.name === "Bob"), 45_000);
  await screenshot(ada, "7-after-leave-desktop");

  // A call that was never made.
  const nobody = await openPage(`${BASE}/r/abc-def-ghj`, DESKTOP);
  await waitFor("not found", async () => (await state(nobody)).view === "end");

  for (const [name, page] of [["Ada", ada], ["Bob", bob]]) {
    const errors = page.logs.filter((l) => /^(error|exception)/.test(l));
    if (errors.length) {
      log(`${name}'s console:\n  ${errors.join("\n  ")}`);
      throw new Error(`${name}'s page logged errors`);
    }
  }
  log("ok");
} catch (e) {
  failed = true;
  console.error(e);
  for (const [name, page] of [["Ada", globalThis.adaPage], ["Bob", globalThis.bobPage]]) {
    if (page?.logs.length) console.error(`--- ${name}'s console ---\n  ${page.logs.slice(-40).join("\n  ")}`);
  }
  console.error(`--- wrangler ---\n${worker.log()}`);
} finally {
  await chrome.stop();
  await worker.stop();
}
process.exit(failed ? 1 : 0);
