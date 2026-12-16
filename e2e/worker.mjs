// The library against the real Worker and Durable Object, from Node: the
// example under `wrangler dev`, and Room clients joining it over real
// WebSockets. Node has no WebTransport, so this covers everything but media
// (signalling, people, chat, signals, leaving, refusals); e2e/example.mjs
// covers media in Chrome.
//
//   node e2e/worker.mjs
//
// Copyright the moqqy authors. Licensed under MIT OR Apache-2.0.

import assert from "node:assert/strict";
import { MeetError, Room } from "../src/index.js";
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

const worker = await startWorker({ relayUrl: "" });
let failed = false;
try {
  const { base } = worker;
  const made = await fetch(`${base}/api/meet`, { method: "POST" });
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
  assert.equal(ada.namespace, `moqqy/meet/${id}`);
  assert.equal(ada.prefix, `moqqy/meet/${id}/${ada.localParticipant.id}`);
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
  console.log("ok: rooms, people, chat, signals and leaving work against the Durable Object");
} catch (e) {
  failed = true;
  console.error(e);
  console.error(`--- wrangler ---\n${worker.log()}`);
} finally {
  await worker.stop();
}
process.exit(failed ? 1 : 0);
