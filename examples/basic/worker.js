// The example's Worker: moqqy-meet's room routes, then the page.
//
// In your own app, import from "moqqy-meet/cloudflare" instead.
//
// Copyright the moqqy authors. Licensed under MIT OR Apache-2.0.

import { MeetRoom, createMeetHandler } from "../../src/server/cloudflare.js";

export { MeetRoom };

const meet = createMeetHandler({
  // Each person is handed this relay URL when they join. Anyone in a room
  // can read it from their browser, so use a token you are happy to share
  // with the people in your calls.
  relayUrl: (env) => env.MOQ_RELAY_URL || null,
  // Anyone may make a room here. A real app checks who is asking, for
  // example with a sign-in or verifyTurnstile() from moqqy-meet/cloudflare.
  authorizeCreate: async () => true,
});

export default {
  async fetch(request, env, ctx) {
    return (await meet(request, env, ctx)) ?? env.ASSETS.fetch(request);
  },
};
