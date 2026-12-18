// moqqy-meet's Worker under Node, with stand-ins for the Workers runtime:
// /api/config, starting a call under each create mode, the deployment's
// limits reaching the room Durable Object, and the page for everything
// else. e2e/worker.mjs runs the same Worker for real under wrangler dev.

import { test, before, after } from "node:test";
import assert from "node:assert/strict";
import worker, { MeetRoom } from "../worker/index.js";
import { MemoryStorage } from "../public/moqqy/meet/server/memory.js";

// --- Workers runtime stand-ins -------------------------------------------

class FakeSocket {
  constructor() {
    this.readyState = 1;
    this.attachment = null;
    this.got = [];
    this.closedWith = null;
  }
  accept() {}
  send(text) {
    this.got.push(JSON.parse(text));
  }
  close(code, reason) {
    this.readyState = 3;
    this.closedWith ??= { code, reason };
  }
  serializeAttachment(v) {
    this.attachment = structuredClone(v);
  }
  deserializeAttachment() {
    return structuredClone(this.attachment);
  }
  last(type) {
    return this.got.filter((m) => m.type === type).at(-1);
  }
}

const RealResponse = globalThis.Response;
before(() => {
  globalThis.WebSocketPair = class {
    constructor() {
      this[0] = new FakeSocket();
      this[1] = new FakeSocket();
    }
  };
  // The Workers runtime allows status 101 with a webSocket; Node's Response does not.
  globalThis.Response = class extends RealResponse {
    constructor(body, init = {}) {
      super(body, init.status === 101 ? { ...init, status: 200 } : init);
      if (init.status === 101) {
        Object.defineProperty(this, "status", { value: 101 });
        this.webSocket = init.webSocket;
      }
    }
  };
});
after(() => {
  delete globalThis.WebSocketPair;
  globalThis.Response = RealResponse;
});

function fakeCtx() {
  const sockets = [];
  return {
    storage: new MemoryStorage(),
    sockets,
    acceptWebSocket: (ws) => sockets.push(ws),
    getWebSockets: () => sockets,
    setWebSocketAutoResponse() {},
  };
}

/** An env with a Durable Object namespace whose objects are real MeetRooms, given that same env. */
function makeEnv(vars = {}) {
  const objects = new Map();
  const env = {
    ...vars,
    ASSETS: { fetch: async (request) => new Response(`page for ${new URL(request.url).pathname}`, { headers: { "Content-Type": "text/html" } }) },
    MEET_ROOM: {
      idFromName: (name) => name,
      get(id) {
        if (!objects.has(id)) objects.set(id, { object: new MeetRoom(fakeCtx(), env) });
        const { object } = objects.get(id);
        return { fetch: (input, init) => object.fetch(input instanceof Request ? input : new Request(input, init)) };
      },
    },
  };
  env.objects = objects;
  return env;
}

const call = (env, path, init) => worker.fetch(new Request(`https://meet.example${path}`, init), env, {});
const start = (env, body = {}) => call(env, "/api/meet", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) });

/** Joins a call as one person; returns their socket after the welcome. */
async function join(env, room, name) {
  await call(env, `/api/meet/${room}/ws`, { headers: { Upgrade: "websocket", "Sec-WebSocket-Key": "abc" } });
  const { object } = env.objects.get(room);
  const ws = object.ctx.sockets.at(-1);
  await object.webSocketMessage(ws, JSON.stringify({ type: "hello", name }));
  return ws;
}

// --- Tests ---------------------------------------------------------------

test("GET /api/config is the deployment's public settings", async () => {
  const env = makeEnv({ MEET_TITLE: "Acme Calls", MEET_FEATURES: "chat", MEET_CREATE_KEY: "s3cret", MOQ_RELAY_URL: "https://relay.example/token" });
  const r = await call(env, "/api/config");
  assert.equal(r.status, 200);
  assert.equal(r.headers.get("Cache-Control"), "no-store");
  const body = await r.json();
  assert.deepEqual(body, { title: "Acme Calls", accent: "#1768ee", features: ["chat"], create: "key", turnstileSiteKey: "", maxParticipants: 0, media: true });
  assert.ok(!JSON.stringify(body).includes("s3cret") && !JSON.stringify(body).includes("token"));
  assert.equal((await call(env, "/api/config", { method: "POST" })).status, 405);
});

test("a deployment with nothing set lets anyone start a call", async () => {
  const env = makeEnv();
  assert.equal((await start(env)).status, 201);
  assert.equal((await (await call(env, "/api/config")).json()).create, "open");
});

test("an open deployment lets anyone start a call", async () => {
  const env = makeEnv({ MEET_CREATE: "open" });
  const r = await start(env);
  assert.equal(r.status, 201);
  const { room } = await r.json();
  assert.match(room, /^[a-z]{3}-[a-z]{3}-[a-z]{3}$/);
  assert.deepEqual(await (await call(env, `/api/meet/${room}`)).json(), { exists: true, count: 0, people: [] });
});

test("a key deployment starts a call only with the key", async () => {
  const env = makeEnv({ MEET_CREATE: "key", MEET_CREATE_KEY: "open sesame" });
  assert.equal((await start(env)).status, 403);
  assert.equal((await start(env, { key: "wrong" })).status, 403);
  assert.equal((await start(env, { key: "open sesame" })).status, 201);
});

test("a deployment set to a mode without its secret starts no calls", async () => {
  const env = makeEnv({ MEET_CREATE: "turnstile" });
  assert.equal((await start(env, { turnstile: "anything" })).status, 403);
});

test("the size limit and the namespace come from the Worker's variables", async () => {
  const env = makeEnv({ MEET_CREATE: "open", MEET_MAX_PARTICIPANTS: "2", MEET_NAMESPACE_PREFIX: "acme/calls" });
  const { room } = await (await start(env)).json();
  const ada = await join(env, room, "Ada");
  assert.equal(ada.last("welcome").namespace, `acme/calls/${room}`);
  await join(env, room, "Bob");
  const cy = await join(env, room, "Cy");
  assert.equal(cy.last("welcome"), undefined);
  assert.equal(cy.closedWith?.code, 4429, "the third person is told the call is full");
});

test("joining hands out the relay URL from the secret", async () => {
  const env = makeEnv({ MEET_CREATE: "open", MOQ_RELAY_URL: "https://relay.example/t" });
  const { room } = await (await start(env)).json();
  const ada = await join(env, room, "Ada");
  assert.equal(ada.last("welcome").relay, "https://relay.example/t");
});

test("a meeting's info gives the relay URL, so the joining page can open it first", async () => {
  const env = makeEnv({ MEET_CREATE: "open", MOQ_RELAY_URL: "https://relay.example/t" });
  const { room } = await (await start(env)).json();
  assert.equal((await (await call(env, `/api/meet/${room}`)).json()).relay, "https://relay.example/t");
});

test("a relay token alone is handed out as a URL on Cloudflare's relay", async () => {
  const env = makeEnv({ MEET_CREATE: "open", MOQ_RELAY_URL: "tok3n" });
  const { room } = await (await start(env)).json();
  const ada = await join(env, room, "Ada");
  assert.equal(ada.last("welcome").relay, "https://draft-18.cloudflare.mediaoverquic.com/tok3n");
});

test("other /api paths are 404, and every other path is the page", async () => {
  const env = makeEnv();
  assert.equal((await call(env, "/api/nothing")).status, 404);
  assert.equal(await (await call(env, "/join/kfr-tmb-wad")).text(), "page for /join/kfr-tmb-wad");
  assert.equal(await (await call(env, "/r/kfr-tmb-wad")).text(), "page for /r/kfr-tmb-wad");
  assert.equal(await (await call(env, "/")).text(), "page for /");
});
