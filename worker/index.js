// moqqy-meet's Worker: the page's settings at /api/config, the call
// routes at /api/meet (from moqqy's meet library), and the page itself.
//
// Copyright the moqqy authors. Licensed under MIT OR Apache-2.0.

import { createMeetHandler, createMeetRoom, verifyTurnstile } from "../public/moqqy/meet/server/cloudflare.js";
import { mayCreate, publicConfig, readConfig, relayUrl, roomOptions } from "./config.js";

/** One Durable Object per call, with the limits from the Worker's variables. */
export const MeetRoom = createMeetRoom(roomOptions);

const meet = createMeetHandler({
  // Each person is handed this relay URL when they join. Anyone in a call
  // can read it from their browser, so use a token you are happy to share
  // with the people in your calls. MOQ_RELAY_URL may be the whole URL or
  // only a token on Cloudflare's relay.
  relayUrl,
  authorizeCreate: (request, env) => mayCreate(request, env, verifyTurnstile),
});

function json(body, status = 200) {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "Content-Type": "application/json; charset=utf-8", "Cache-Control": "no-store" },
  });
}

export default {
  async fetch(request, env, ctx) {
    const url = new URL(request.url);
    if (url.pathname === "/api/config") {
      if (request.method !== "GET" && request.method !== "HEAD") return json({ error: "method not allowed" }, 405);
      return json(publicConfig(readConfig(env)));
    }
    const answer = await meet(request, env, ctx);
    if (answer) return answer;
    if (url.pathname.startsWith("/api/")) return json({ error: "not found" }, 404);
    return env.ASSETS.fetch(request);
  },
};
