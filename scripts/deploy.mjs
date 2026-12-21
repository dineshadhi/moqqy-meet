#!/usr/bin/env node
// Deploys this app to Cloudflare with wrangler, taking the deployment's
// settings from the environment, so a GitHub Actions workflow can deploy it
// with the repository's variables and secrets (.github/workflows/deploy.yml).
//
//   node scripts/deploy.mjs            deploy, then check the site answers
//   node scripts/deploy.mjs --dry-run  bundle and check only; uploads nothing
//
// Environment:
//   CLOUDFLARE_API_TOKEN, CLOUDFLARE_ACCOUNT_ID   read by wrangler itself
//   MEET_DOMAIN     the address to serve on, like meet.example.com. Cloudflare
//                   makes its DNS record and certificate, as long as the zone
//                   is in the same account. Unset: the workers.dev address.
//   MEET_TITLE, MEET_ACCENT, MEET_FEATURES, MEET_CREATE, TURNSTILE_SITE_KEY,
//   MEET_MAX_PARTICIPANTS, MEET_NAMESPACE_PREFIX
//                   the settings in README.md. Each one that is set is set
//                   on the Worker with this deploy. MEET_CREATE defaults to
//                   "open" here, so anyone can start a call, from the page
//                   or from the terminal client (cli/), which can't pass a
//                   Turnstile check; set it to "key" or "turnstile" to limit
//                   that.
//   MOQ_RELAY_URL, MEET_CREATE_KEY, TURNSTILE_SECRET_KEY
//                   the secrets in README.md. Each one that is set is uploaded
//                   as a Worker secret with this deploy. Unset ones keep the
//                   value the Worker already has.
//
// Copyright the moqqy authors. Licensed under MIT OR Apache-2.0.

import { spawn } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

/** Settings passed as Worker variables. */
export const SETTINGS = [
  "MEET_TITLE",
  "MEET_ACCENT",
  "MEET_FEATURES",
  "MEET_CREATE",
  "TURNSTILE_SITE_KEY",
  "MEET_MAX_PARTICIPANTS",
  "MEET_NAMESPACE_PREFIX",
];

/** Settings uploaded as Worker secrets. */
export const SECRETS = ["MOQ_RELAY_URL", "MEET_CREATE_KEY", "TURNSTILE_SECRET_KEY"];

/** Who may start a call when MEET_CREATE is not set. */
export const DEFAULT_CREATE = "open";

const HOSTNAME = /^(?=.{1,253}$)(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z]{2,63}$/;

function text(value) {
  return value === undefined || value === null ? "" : String(value).trim();
}

/**
 * The wrangler arguments and the secrets for one deploy, from env. Throws
 * with a plain message when a value can't be used.
 */
export function planDeploy(env = {}, { dryRun = false } = {}) {
  const args = ["deploy"];
  const domain = text(env.MEET_DOMAIN).toLowerCase();
  if (domain) {
    if (!HOSTNAME.test(domain)) throw new Error(`MEET_DOMAIN is not a hostname: ${domain}`);
    args.push("--domain", domain);
  }
  const vars = {};
  for (const name of SETTINGS) {
    const value = text(env[name]);
    if (value) vars[name] = value;
  }
  if (!vars.MEET_CREATE) vars.MEET_CREATE = DEFAULT_CREATE;
  for (const [name, value] of Object.entries(vars)) {
    if (/[\r\n]/.test(value)) throw new Error(`${name} must be on one line`);
    args.push("--var", `${name}:${value}`);
  }
  const secrets = {};
  if (!dryRun) {
    for (const name of SECRETS) {
      const value = text(env[name]);
      if (value) secrets[name] = value;
    }
  }
  if (dryRun) args.push("--dry-run", "--outdir", "dist");
  return { args, domain, vars, secrets };
}

function run(command, args, env) {
  return new Promise((resolve, reject) => {
    const child = spawn(command, args, { stdio: "inherit", env });
    child.on("error", reject);
    child.on("exit", (code) =>
      code === 0 ? resolve() : reject(new Error(`${command} ${args[0] ?? ""} exited with ${code}`)),
    );
  });
}

/** Waits until https://<domain>/api/config answers, and prints what it says. */
async function checkLive(domain, { tries = 20, wait = 15_000 } = {}) {
  for (let i = 1; i <= tries; i++) {
    try {
      const res = await fetch(`https://${domain}/api/config`, { signal: AbortSignal.timeout(10_000) });
      if (res.ok) {
        const config = await res.json();
        console.log(
          `https://${domain} is serving this build: "${config.title}", starting a call: ${config.create}, ` +
            `media relay: ${config.media ? "set" : "not set"}.`,
        );
        return true;
      }
    } catch {
      // Not answering yet; a new custom domain can take a few minutes.
    }
    if (i < tries) await new Promise((r) => setTimeout(r, wait));
  }
  return false;
}

async function main(argv) {
  const dryRun = argv.includes("--dry-run");
  const plan = planDeploy(process.env, { dryRun });
  const env = { ...process.env, WRANGLER_SEND_METRICS: "false" };
  const args = ["-y", "wrangler@4", ...plan.args];
  let dir;
  try {
    if (Object.keys(plan.secrets).length) {
      dir = mkdtempSync(join(process.env.RUNNER_TEMP || tmpdir(), "meet-secrets-"));
      const file = join(dir, "secrets.json");
      writeFileSync(file, JSON.stringify(plan.secrets), { mode: 0o600 });
      args.push("--secrets-file", file);
      console.log(`Uploading secrets: ${Object.keys(plan.secrets).join(", ")}`);
    }
    await run("npx", args, env);
  } finally {
    if (dir) rmSync(dir, { recursive: true, force: true });
  }
  if (dryRun || !plan.domain) return;
  if (!(await checkLive(plan.domain))) {
    console.log(
      `::warning::https://${plan.domain} did not answer within 5 minutes. On a first deploy the ` +
        "certificate may still be on its way; check the Worker's Domains & Routes in the Cloudflare dashboard.",
    );
  }
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  main(process.argv.slice(2)).catch((err) => {
    console.error(err.message);
    process.exit(1);
  });
}
