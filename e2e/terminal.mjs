// The terminal client and the browser app in one call, in headless Chrome.
//
//   1. The terminal starts a call (`moqqy-meet new`), with its test picture
//      and test tone, and says hello in the chat.
//   2. The browser app opens the call's link and joins with Chrome's fake
//      camera and microphone.
//   3. Each decodes the other's video and plays the other's sound: the
//      terminal publishes and subscribes through the moqqy crate, the
//      browser through moqqy's browser client, in the same format.
//   4. Chat goes both ways.
//
// The relay: with MOQ_RELAY_URL set (a draft-18 relay URL with its token),
// the call runs on the real Worker (wrangler dev) and that relay. Without
// it, on cli/terminal/tests/meet-server.mjs and the moqqy crate's relay
// (cli/terminal/examples/test_relay.rs) on this machine, which Chrome
// trusts by the hash of its short-lived certificate.
//
//   cargo build --manifest-path cli/Cargo.toml -p moqqy-meet-cli --examples --bins
//   node e2e/terminal.mjs
//
// Optional: CHROME, MOQQY_MEET (the terminal binary), TEST_RELAY.
//
// Copyright the moqqy authors. Licensed under MIT OR Apache-2.0.

import { spawn } from "node:child_process";
import { X509Certificate, createHash } from "node:crypto";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";
import { sleep, startChrome, waitFor } from "./chrome.mjs";

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const BIN = process.env.MOQQY_MEET ?? join(ROOT, "cli/target/debug/moqqy-meet");
const TEST_RELAY = process.env.TEST_RELAY ?? join(ROOT, "cli/target/debug/examples/test_relay");
const RELAY_URL = (process.env.MOQ_RELAY_URL ?? "").trim();
const log = (...args) => console.log(`[terminal ${new Date().toISOString().slice(11, 19)}]`, ...args);

const children = [];
function start(cmd, args, options = {}) {
  const child = spawn(cmd, args, { stdio: ["ignore", "pipe", "pipe"], ...options });
  children.push(child);
  child.stderr.on("data", (d) => process.stderr.write(`[${cmd.split("/").pop()}] ${d}`));
  return child;
}

function lines(child) {
  const out = [];
  createInterface({ input: child.stdout }).on("line", (l) => {
    try {
      out.push(JSON.parse(l));
    } catch {
      out.push({ text: l });
    }
  });
  return out;
}

const tmp = await mkdtemp(join(tmpdir(), "moqqy-meet-terminal-"));
let chrome;
let failed = false;
try {
  let base;
  let chromeArgs = [];
  let cliArgs = [];
  let trustRelay = null;
  if (RELAY_URL) {
    const { startWorker } = await import("./wrangler.mjs");
    const worker = await startWorker({ vars: { MEET_CREATE: "open" } });
    children.push({ kill: () => worker.stop() });
    base = worker.base;
    log(`Worker at ${base}, with the relay from MOQ_RELAY_URL`);
  } else {
    // The moqqy crate's relay, and the meet library's room server.
    const port = 20000 + Math.floor(Math.random() * 20000);
    const ca = join(tmp, "ca.pem");
    const leaf = join(tmp, "leaf.pem");
    start(TEST_RELAY, [`127.0.0.1:${port}`, ca, "0", leaf]);
    await waitFor("the test relay", () => readFile(ca, "utf8").then(() => true, () => false));
    // Chrome trusts the throwaway certificate by its hash, as WebTransport's
    // serverCertificateHashes allows for a short-lived ECDSA certificate.
    const certHash = [...createHash("sha256").update(new X509Certificate(await readFile(leaf)).raw).digest()];
    trustRelay = certHash;
    const server = start("node", [join(ROOT, "cli/terminal/tests/meet-server.mjs"), "0", `https://127.0.0.1:${port}/`, "--serve-app"]);
    const serverPort = await new Promise((ok, fail) => {
      createInterface({ input: server.stdout }).on("line", (l) => {
        const m = l.match(/^listening (\d+)/);
        if (m) ok(Number(m[1]));
      });
      server.on("exit", () => fail(new Error("the meet server stopped")));
    });
    base = `http://127.0.0.1:${serverPort}`;
    cliArgs = ["--relay-ca", ca];
    log(`meet server at ${base}; test relay on ${port}`);
  }

  // 1. The terminal starts a call.
  const terminal = start(BIN, [
    "new", "--server", base, "--name", "Terminal", "--test-devices", "--no-ui", "--seconds", "60",
    "--say", "Hello from the terminal", ...cliArgs,
  ]);
  const events = lines(terminal);
  const exited = new Promise((ok) => terminal.on("exit", (code) => ok(code)));
  const created = await waitFor("the terminal to start a call", () => events.find((e) => e.event === "created"), 30_000);
  log(`the terminal started ${created.room}: ${created.link}`);
  await waitFor("the terminal in the call", () => events.find((e) => e.event === "connection" && e.state === "connected"), 30_000);

  // 2. The browser joins it.
  chrome = await startChrome(chromeArgs);
  const page = (globalThis.page = await chrome.open("about:blank"));
  await page.send("Page.enable");
  if (trustRelay) {
    await page.send("Page.addScriptToEvaluateOnNewDocument", {
      source: `(() => {
        const WT = globalThis.WebTransport;
        if (!WT) return;
        const value = new Uint8Array(${JSON.stringify(trustRelay)});
        globalThis.WebTransport = class extends WT {
          constructor(url, options = {}) {
            super(url, { ...options, serverCertificateHashes: [{ algorithm: "sha-256", value }] });
          }
        };
      })();`,
    });
  }
  await page.send("Page.navigate", { url: `${base}/join/${created.room}` });
  const state = () => page.eval(() => window.meetApp?.state());
  await waitFor("the browser's setup", async () => (await state())?.view === "setup", 30_000);
  await waitFor("the browser sees the terminal is there", () => page.eval(() => /Terminal/.test(document.getElementById("setup-who").textContent)));
  await page.eval(() => {
    const input = document.getElementById("setup-name");
    input.value = "Browser";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    document.getElementById("setup-go").click();
  });
  await waitFor("the browser in the call", async () => (await state())?.connected, 30_000);

  // 3. Media both ways. The browser's side, as it reports it:
  let polls = 0;
  const fromTerminal = await waitFor(
    "the browser plays the terminal's video and sound",
    async () => {
      const s = await state();
      const p = s.peers.find((x) => x.name === "Terminal");
      if (polls++ % 8 === 0) {
        log(
          `browser media ${s.mediaState}, sends ${s.self?.sending}; sees ${JSON.stringify(s.peers)}; ` +
            `terminal: ${JSON.stringify(events.filter((e) => e.event !== "connection").slice(-3))}`,
        );
      }
      return p?.video?.frames > 20 && p?.audio?.played > 20 ? p : null;
    },
    60_000,
  );
  log(`the browser decoded ${fromTerminal.video.frames} pictures and played ${fromTerminal.audio.played} sounds from the terminal`);

  // 4. Chat from the browser.
  await page.eval(() => {
    const input = document.getElementById("chat-input");
    input.value = "Hello from the browser";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    document.getElementById("chat-form").requestSubmit();
  });
  await waitFor("the browser gets the terminal's hello", async () => (await state()).chat.some((m) => m.text === "Hello from the terminal"));

  // The terminal's side: its summary when it leaves.
  const code = await exited;
  const summary = events.find((e) => e.event === "summary");
  log(`terminal summary: ${JSON.stringify(summary)}`);
  const browser = summary?.people.find((p) => p.name === "Browser");
  if (code !== 0 || !summary) throw new Error(`the terminal exited with ${code}`);
  if (!browser?.video) throw new Error("the terminal decoded no video from the browser");
  if (!browser?.heard) throw new Error("the terminal heard nothing from the browser");
  if (!summary.chat.includes("Browser: Hello from the browser")) throw new Error(`the terminal's chat: ${summary.chat}`);
  log(`the terminal decoded the browser's ${browser.codec} video and played its sound`);
  log("PASS: terminal and browser see, hear and chat with each other");
} catch (e) {
  failed = true;
  console.error(e);
  for (const l of globalThis.page?.logs ?? []) console.error(`[page] ${l}`);
} finally {
  await chrome?.stop().catch(() => {});
  for (const c of children) c.kill();
  await sleep(300);
  await rm(tmp, { recursive: true, force: true });
}
process.exit(failed ? 1 : 0);
