// Runs the example Worker (examples/basic) under `wrangler dev`, with the
// real room Durable Object, for the end-to-end checks.
//
// Optional: WRANGLER (command to run wrangler, default "npx -y wrangler@4"),
// MOQ_RELAY_URL (handed to people in the call, so media flows).
//
// Copyright the moqqy authors. Licensed under MIT OR Apache-2.0.

import { spawn } from "node:child_process";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const EXAMPLE = resolve(dirname(fileURLToPath(import.meta.url)), "../examples/basic");

export async function startWorker({ relayUrl = (process.env.MOQ_RELAY_URL ?? "").trim() } = {}) {
  const port = 8000 + Math.floor(Math.random() * 900);
  const base = `http://127.0.0.1:${port}`;
  const [cmd, ...args] = (process.env.WRANGLER || "npx -y wrangler@4").split(" ");
  // The relay URL holds a token, so it goes in through a file only this run
  // can read, as a secret: wrangler hides it and it is never on a command line.
  const secrets = await mkdtemp(join(tmpdir(), "moqqy-meet-"));
  const envFile = join(secrets, "secrets.env");
  await writeFile(envFile, relayUrl ? `MOQ_RELAY_URL=${relayUrl}\n` : "", { mode: 0o600 });
  const child = spawn(cmd, [...args, "dev", "--port", String(port), "--ip", "127.0.0.1", "--env-file", envFile], {
    cwd: EXAMPLE,
    stdio: ["ignore", "pipe", "pipe"],
    env: { ...process.env, WRANGLER_SEND_METRICS: "false", CI: "1" },
  });
  let output = "";
  const keep = (d) => (output = (output + d).slice(-20_000));
  child.stdout.on("data", keep);
  child.stderr.on("data", keep);
  const exited = new Promise((r) => child.on("exit", r));

  const end = Date.now() + 120_000;
  for (;;) {
    const r = await fetch(`${base}/api/meet/abc-def-ghj`).catch(() => null);
    if (r?.ok) break;
    if (child.exitCode !== null || Date.now() > end) {
      await rm(secrets, { recursive: true, force: true });
      throw new Error(`wrangler dev did not start:\n${output}`);
    }
    await new Promise((r) => setTimeout(r, 500));
  }

  return {
    base,
    media: !!relayUrl,
    /** The last lines wrangler printed, with the relay URL taken out. */
    log: () => output.split("\n").map((l) => (relayUrl ? l.replaceAll(relayUrl, "<relay>") : l)).slice(-60).join("\n"),
    async stop() {
      child.kill();
      await Promise.race([exited, new Promise((r) => setTimeout(r, 3000))]);
      await rm(secrets, { recursive: true, force: true });
    },
  };
}
