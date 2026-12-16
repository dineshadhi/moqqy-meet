#!/usr/bin/env node
// Keeps vendor/moqqy, moqqy's browser client, a byte-for-byte copy of
// web/public/js/moqqy in github.com/dineshadhi/moqqy at one commit.
//
//   node scripts/sync-moqqy.mjs <moqqy checkout>   copy from a checkout and record its commit
//   node scripts/sync-moqqy.mjs --check            the files match vendor/moqqy/VENDOR.json
//   node scripts/sync-moqqy.mjs --upstream         ...and match moqqy on GitHub at that commit
//
// Copyright the moqqy authors. Licensed under MIT OR Apache-2.0.

import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { readFile, readdir, writeFile, copyFile, rm } from "node:fs/promises";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const VENDOR = join(ROOT, "vendor", "moqqy");
const MANIFEST = join(VENDOR, "VENDOR.json");
const REPOSITORY = "dineshadhi/moqqy";
const SOURCE = "web/public/js/moqqy";

const sha256 = (bytes) => createHash("sha256").update(bytes).digest("hex");

async function vendoredFiles() {
  return (await readdir(VENDOR)).filter((f) => f !== "VENDOR.json").sort();
}

async function check({ upstream = false } = {}) {
  const manifest = JSON.parse(await readFile(MANIFEST, "utf8"));
  const problems = [];
  const files = await vendoredFiles();
  const listed = Object.keys(manifest.files).sort();
  if (JSON.stringify(files) !== JSON.stringify(listed)) problems.push(`vendor/moqqy has ${files.join(", ")}; VENDOR.json lists ${listed.join(", ")}`);
  for (const [name, hash] of Object.entries(manifest.files)) {
    const bytes = await readFile(join(VENDOR, name)).catch(() => null);
    if (!bytes) continue;
    if (sha256(bytes) !== hash) problems.push(`${name} was changed: vendor/moqqy must stay a copy of moqqy (change it there, then sync)`);
  }
  if (upstream) {
    for (const [name, hash] of Object.entries(manifest.files)) {
      const url = `https://raw.githubusercontent.com/${manifest.repository}/${manifest.commit}/${manifest.path}/${name}`;
      const r = await fetch(url);
      if (!r.ok) {
        problems.push(`${url}: HTTP ${r.status}`);
        continue;
      }
      if (sha256(Buffer.from(await r.arrayBuffer())) !== hash) problems.push(`${name} differs from moqqy at ${manifest.commit.slice(0, 12)}`);
    }
  }
  if (problems.length) {
    for (const p of problems) console.error(`✗ ${p}`);
    process.exit(1);
  }
  console.log(`✓ vendor/moqqy is moqqy ${manifest.commit.slice(0, 12)}${upstream ? ", checked against GitHub" : ""} (${files.length} files)`);
}

async function sync(checkout) {
  const from = join(resolve(checkout), SOURCE);
  const commit = execFileSync("git", ["-C", resolve(checkout), "rev-parse", "HEAD"], { encoding: "utf8" }).trim();
  const dirty = execFileSync("git", ["-C", resolve(checkout), "status", "--porcelain", "--", SOURCE], { encoding: "utf8" }).trim();
  if (dirty) throw new Error(`${SOURCE} has uncommitted changes in ${checkout}; commit them first so the copy names a real commit.`);
  const names = (await readdir(from)).filter((f) => f.endsWith(".js") || f.endsWith(".d.ts")).sort();
  for (const old of await vendoredFiles()) if (!names.includes(old)) await rm(join(VENDOR, old));
  const files = {};
  for (const name of names) {
    await copyFile(join(from, name), join(VENDOR, name));
    files[name] = sha256(await readFile(join(VENDOR, name)));
  }
  const manifest = { repository: REPOSITORY, commit, path: SOURCE, files };
  await writeFile(MANIFEST, `${JSON.stringify(manifest, null, 2)}\n`);
  console.log(`Copied ${names.length} files from moqqy ${commit.slice(0, 12)}. Run the tests, then commit vendor/moqqy.`);
}

const arg = process.argv[2];
if (arg === "--check") await check();
else if (arg === "--upstream") await check({ upstream: true });
else if (arg && !arg.startsWith("-")) await sync(arg);
else {
  console.error("usage: node scripts/sync-moqqy.mjs <moqqy checkout> | --check | --upstream");
  process.exit(2);
}
