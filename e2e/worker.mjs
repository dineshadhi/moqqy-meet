// moqqy-meet's Worker and Durable Object, from Node: the Worker under
// `wrangler dev` with a deployment's settings (a key to start calls, at
// most three people, its own title and namespace), and moqqy's meet Room
// clients joining it over real WebSockets. Node has no WebTransport, so
// this covers everything but media (settings, starting a call, people,
// chat, signals, leaving, refusals); e2e/app.mjs covers media in Chrome.
//
//   node e2e/worker.mjs
//
// Copyright the moqqy authors. Licensed under MIT OR Apache-2.0.

import assert from "node:assert/strict";
import { MeetError, Room } from "../public/moqqy/meet/index.js";
import { startWorker } from "./wrangler.mjs";

const once = (emitter, event, test = () => true) =>
  new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error(`timed out waiting for ${event}`)), 15_000);
    const off = emitter.on(event, (...args) => {
      if (!test(...args)) return;
      clearTimeout(timer);
      off();
      resolve(args);
    });
  });

const worker = await startWorker({
  relayUrl: "",
  vars: { MEET_TITLE: "Acme Calls", MEET_CREATE: "key", MEET_MAX_PARTICIPANTS: "3", MEET_NAMESPACE_PREFIX: "acme/calls", MEET_FEATURES: "chat,hand" },
  secrets: { MEET_CREATE_KEY: "open sesame" },
});
let failed = false;
try {
  const { base } = worker;

  // The page's settings: no secrets in them.
  const config = await (await fetch(`${base}/api/config`)).json();
  assert.deepEqual(config, { title: "Acme Calls", accent: "#1768ee", features: ["chat", "hand"], create: "key", turnstileSiteKey: "", maxParticipants: 3, media: false, relayOrigin: "" });

  // Starting a call takes the key.
  const post = (body) => fetch(`${base}/api/meet`, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) });
  assert.equal((await post({})).status, 403);
  assert.equal((await post({ key: "open sesam" })).status, 403);
  const made = await post({ key: "open sesame" });
  assert.equal(made.status, 201);
  const { room: id } = await made.json();
  assert.match(id, /^[a-hjkmnp-z]{3}-[a-hjkmnp-z]{3}-[a-hjkmnp-z]{3}$/);
  assert.deepEqual(await (await fetch(`${base}/api/meet/${id}`)).json(), { exists: true, count: 0, people: [] });

  // Two people join; each sees the other.
  const url = `${base}/api/meet/${id}/ws`;
  const ada = new Room({ url, name: "Ada", metadata: { role: "host" } });
  const bob = new Room({ url, name: "Bob" });
  await ada.join();
  assert.equal(ada.connectionState, "connected");
  assert.equal(ada.roomId, id);
  assert.equal(ada.namespace, `acme/calls/${id}`);
  assert.equal(ada.prefix, `acme/calls/${id}/${ada.localParticipant.id}`);
  assert.equal(ada.relay, null, "no relay set: chat only");
  const adaSeesBob = once(ada, "participantJoined");
  await bob.join();
  const [bobForAda] = await adaSeesBob;
  assert.equal(bobForAda.name, "Bob");
  assert.deepEqual([...bob.participants.values()].map((p) => [p.name, p.metadata.role]), [["Ada", "host"]]);
  assert.deepEqual((await (await fetch(`${base}/api/meet/${id}`)).json()).count, 2);

  // Chat, kept by the room; join lines too.
  const heard = once(bob, "message", (m) => m.kind === "text");
  assert.equal(ada.sendMessage("Hello Bob"), true);
  const [line] = await heard;
  assert.equal(line.text, "Hello Bob");
  assert.equal(line.name, "Ada");
  assert.ok(bob.messages.some((m) => m.kind === "join" && m.name === "Bob"));

  // Changes to a person reach the others.
  const raised = once(bob, "participantUpdated", (p, changed) => changed.includes("handRaised"));
  ada.localParticipant.setHandRaised(true);
  assert.equal((await raised)[0].handRaised, true);
  const renamed = once(ada, "participantUpdated", (p, changed) => changed.includes("name"));
  bob.localParticipant.setName("Robert");
  assert.equal((await renamed)[0].name, "Robert");

  // Signals: to one person, not kept.
  const signal = once(ada, "signal");
  bob.sendSignal({ reaction: "👍" }, { to: [...bob.participants.values()][0] });
  const [data, from] = await signal;
  assert.deepEqual(data, { reaction: "👍" });
  assert.equal(from.name, "Robert");

  // A late joiner gets the chat so far.
  const cy = new Room({ url, name: "Cy" });
  await cy.join();
  assert.ok(cy.messages.some((m) => m.text === "Hello Bob"));
  assert.equal(cy.participants.size, 2);

  // A fourth person is one too many for this deployment.
  const dee = new Room({ url, name: "Dee" });
  const full = await dee.join().catch((e) => e);
  assert.ok(full instanceof MeetError);
  assert.equal(full.reason, "full");

  // Leaving: the others drop them at once.
  const gone = once(ada, "participantLeft");
  await bob.leave();
  assert.equal((await gone)[0].name, "Robert");
  await cy.leave();

  // A room that was never made.
  const nobody = new Room({ url: `${base}/api/meet/abc-def-ghj/ws` });
  const error = await nobody.join().catch((e) => e);
  assert.ok(error instanceof MeetError);
  assert.equal(error.reason, "not-found");

  // Bad requests.
  assert.equal((await fetch(`${base}/api/meet/not-a-code`)).status, 404);
  assert.equal((await fetch(`${base}/api/meet`)).status, 405);

  await ada.leave();
  assert.equal((await fetch(`${base}/api/nothing`)).status, 404);
  assert.match(await (await fetch(`${base}/join/abc-def-ghj`)).text(), /<title>/, "call links serve the page");
  assert.match(await (await fetch(`${base}/r/abc-def-ghj`)).text(), /<title>/, "old call links serve the page");
  assert.equal((await fetch(`${base}/moqqy/meet/server/core.js`)).headers.get("content-type")?.includes("javascript"), false, "server code is not served");

  console.log("ok: settings, starting a call with a key, the size limit, people, chat, signals and leaving work against the Durable Object");
} catch (e) {
  failed = true;
  console.error(e);
  console.error(`--- wrangler ---\n${worker.log()}`);
} finally {
  await worker.stop();
}
process.exit(failed ? 1 : 0);
