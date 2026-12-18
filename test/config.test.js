// A deployment's settings: reading them from the Worker's env, what the
// page is told, and who may start a call.

import { test } from "node:test";
import assert from "node:assert/strict";
import { CLOUDFLARE_RELAY, FEATURES, TURNSTILE_ACTION, mayCreate, publicConfig, readConfig, relayUrl, roomOptions, sameSecret } from "../worker/config.js";

const post = (body, headers = {}) =>
  new Request("https://meet.example/api/meet", { method: "POST", headers: { "Content-Type": "application/json", ...headers }, body: typeof body === "string" ? body : JSON.stringify(body) });

test("with nothing set, a deployment is a Moqqy Meet with every feature where anyone can start a call", () => {
  assert.deepEqual(readConfig({}), {
    title: "Moqqy Meet",
    accent: "#1768ee",
    features: [...FEATURES],
    create: "open",
    turnstileSiteKey: "",
    maxParticipants: 0,
    namespacePrefix: "moqqy/meet",
    relay: false,
    relayOrigin: "",
  });
});

test("title, colour, limit and namespace come from vars", () => {
  const config = readConfig({ MEET_TITLE: "  Acme Calls ", MEET_ACCENT: "#FF6600", MEET_MAX_PARTICIPANTS: 12, MEET_NAMESPACE_PREFIX: "/acme/calls/", MOQ_RELAY_URL: "https://relay.example/t" });
  assert.equal(config.title, "Acme Calls");
  assert.equal(config.accent, "#ff6600");
  assert.equal(config.maxParticipants, 12);
  assert.equal(config.namespacePrefix, "acme/calls");
  assert.equal(config.relay, true);
  assert.deepEqual(roomOptions({ MEET_MAX_PARTICIPANTS: "12", MEET_NAMESPACE_PREFIX: "acme/calls" }), { maxParticipants: 12, namespacePrefix: "acme/calls" });
});

test("bad values fall back to the defaults rather than reaching the page", () => {
  const config = readConfig({
    MEET_TITLE: "x".repeat(200),
    MEET_ACCENT: "red; background: url(https://evil.example)",
    MEET_MAX_PARTICIPANTS: "-3",
    MEET_NAMESPACE_PREFIX: "a b/../c",
  });
  assert.equal(config.title.length, 60);
  assert.equal(config.accent, "#1768ee");
  assert.equal(config.maxParticipants, 0);
  assert.equal(config.namespacePrefix, "moqqy/meet");
  assert.equal(readConfig({ MEET_MAX_PARTICIPANTS: "1e9" }).maxParticipants, 0);
  assert.equal(readConfig({ MEET_MAX_PARTICIPANTS: "999999" }).maxParticipants, 10_000);
});

test("features: a list, unknown names ignored, or none", () => {
  assert.deepEqual(readConfig({ MEET_FEATURES: "Chat, hand, polls" }).features, ["chat", "hand"]);
  assert.deepEqual(readConfig({ MEET_FEATURES: "screen" }).features, ["screen"]);
  assert.deepEqual(readConfig({ MEET_FEATURES: "none" }).features, []);
  assert.deepEqual(readConfig({ MEET_FEATURES: "" }).features, [...FEATURES]);
});

test("who may start a call follows MEET_CREATE, or the secrets that are set", () => {
  const turnstile = { TURNSTILE_SITE_KEY: "site", TURNSTILE_SECRET_KEY: "secret" };
  // Nothing set: anyone can start a call, so a fresh deploy works.
  assert.equal(readConfig({}).create, "open");
  assert.equal(readConfig({ MEET_CREATE: "open" }).create, "open");
  assert.equal(readConfig(turnstile).create, "turnstile");
  assert.equal(readConfig({ MEET_CREATE_KEY: "k" }).create, "key");
  assert.equal(readConfig({ ...turnstile, MEET_CREATE: "open" }).create, "open");
  assert.equal(readConfig({ MEET_CREATE: "KEY", MEET_CREATE_KEY: "k" }).create, "key");
  // A mode whose secret is missing does not quietly become open.
  assert.equal(readConfig({ MEET_CREATE: "key" }).create, "closed");
  assert.equal(readConfig({ MEET_CREATE: "turnstile", TURNSTILE_SITE_KEY: "site" }).create, "closed");
  assert.equal(readConfig({ MEET_CREATE: "nobody" }).create, "closed");
});

test("the page is told no secrets", () => {
  const env = { MEET_CREATE_KEY: "hunter2", TURNSTILE_SITE_KEY: "site", TURNSTILE_SECRET_KEY: "secret", MOQ_RELAY_URL: "https://relay.example/token", MEET_CREATE: "turnstile" };
  const shown = publicConfig(readConfig(env));
  const text = JSON.stringify(shown);
  for (const secret of ["hunter2", "secret", "token"]) assert.ok(!text.includes(secret), `${secret} is not shown`);
  assert.equal(shown.turnstileSiteKey, "site");
  assert.equal(shown.media, true);
  assert.equal(shown.relayOrigin, "https://relay.example", "the relay's address, without its token");
  assert.equal(publicConfig(readConfig({ MOQ_RELAY_URL: "abc123" })).relayOrigin, "https://draft-18.cloudflare.mediaoverquic.com");
  assert.equal(publicConfig(readConfig({ ...env, MEET_CREATE: "key" })).turnstileSiteKey, "", "the site key only when Turnstile is the mode");
});

test("open and closed need no request body", async () => {
  assert.equal(await mayCreate(post("not json"), { MEET_CREATE: "open" }, null), true);
  assert.equal(await mayCreate(post("not json"), {}, null), true);
  assert.equal(await mayCreate(post("not json"), { MEET_CREATE: "nobody" }, null), false);
  assert.equal(await mayCreate(post({ key: "k" }), { MEET_CREATE: "key" }, null), false);
});

test("the key mode takes the exact key", async () => {
  const env = { MEET_CREATE: "key", MEET_CREATE_KEY: "open sesame" };
  assert.equal(await mayCreate(post({ key: "open sesame" }), env), true);
  assert.equal(await mayCreate(post({ key: "open sesam" }), env), false);
  assert.equal(await mayCreate(post({ key: "" }), env), false);
  assert.equal(await mayCreate(post({ key: 42 }), env), false);
  assert.equal(await mayCreate(post({}), env), false);
  assert.equal(await mayCreate(post("garbage"), env), false);
});

test("the Turnstile mode checks the token with the secret, the visitor's address and the action", async () => {
  const env = { TURNSTILE_SITE_KEY: "site", TURNSTILE_SECRET_KEY: "secret" };
  const seen = [];
  const verify = async (token, secret, options) => {
    seen.push({ token, secret, ...options });
    return token === "good";
  };
  assert.equal(await mayCreate(post({ turnstile: "good" }, { "CF-Connecting-IP": "203.0.113.9" }), env, verify), true);
  assert.equal(await mayCreate(post({ turnstile: "bad" }), env, verify), false);
  assert.deepEqual(seen[0], { token: "good", secret: "secret", ip: "203.0.113.9", action: TURNSTILE_ACTION });
  assert.equal(seen[1].ip, "");
});

test("sameSecret compares whole strings", () => {
  assert.equal(sameSecret("abc", "abc"), true);
  assert.equal(sameSecret("abc", "abd"), false);
  assert.equal(sameSecret("abc", "abcd"), false);
  assert.equal(sameSecret("", ""), true);
  assert.equal(sameSecret("ünï", "ünï"), true);
});

test("MOQ_RELAY_URL takes the whole relay URL or only its token", () => {
  assert.equal(CLOUDFLARE_RELAY, "https://draft-18.cloudflare.mediaoverquic.com");
  assert.equal(relayUrl({ MOQ_RELAY_URL: "https://draft-18.cloudflare.mediaoverquic.com/abc123" }), "https://draft-18.cloudflare.mediaoverquic.com/abc123");
  assert.equal(relayUrl({ MOQ_RELAY_URL: "  abc-123_X.y~z \n" }), "https://draft-18.cloudflare.mediaoverquic.com/abc-123_X.y~z", "a bare token goes on Cloudflare's draft-18 relay");
  assert.equal(relayUrl({ MOQ_RELAY_URL: '"https://relay.example/t"' }), "https://relay.example/t", "quotes pasted around it are dropped");
  assert.equal(readConfig({ MOQ_RELAY_URL: "abc123" }).relay, true);
});

test("a relay value that cannot work counts as no relay", () => {
  for (const value of [
    undefined,
    "",
    "   ",
    "https://draft-18.cloudflare.mediaoverquic.com/<relay-token>", // the .dev.vars.example placeholder
    "http://relay.example/t", // WebTransport needs https
    "https://user:pass@relay.example/t",
    "two words",
    '{"token":"abc"}',
  ]) {
    assert.equal(relayUrl({ MOQ_RELAY_URL: value }), null, String(value));
    assert.equal(readConfig({ MOQ_RELAY_URL: value }).relay, false, String(value));
  }
});
