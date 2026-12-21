// A deployment's settings: reading them from the Worker's env, what the
// page is told.

import { test } from "node:test";
import assert from "node:assert/strict";
import { CLOUDFLARE_RELAY, FEATURES, publicConfig, readConfig, relayUrl, roomOptions } from "../worker/config.js";

test("with nothing set, a deployment is a Moqqy Meet with every feature", () => {
  assert.deepEqual(readConfig({}), {
    title: "Moqqy Meet",
    accent: "#1768ee",
    features: [...FEATURES],
    maxParticipants: 0,
    namespacePrefix: "moqqy/meet",
    relay: false,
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

test("the page is told no secrets", () => {
  const shown = publicConfig(readConfig({ MOQ_RELAY_URL: "https://relay.example/token" }));
  assert.ok(!JSON.stringify(shown).includes("token"), "the relay token is not shown");
  assert.deepEqual(Object.keys(shown), ["title", "accent", "features", "maxParticipants", "media"]);
  assert.equal(shown.media, true);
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
