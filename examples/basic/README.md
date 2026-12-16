# moqqy-meet example

A complete video call app on moqqy-meet: start a call, share its link, see everyone in equal tiles, turn the microphone, camera and screen sharing on and off, raise a hand, and chat. The page is plain HTML and JavaScript (`public/app.js`, about 300 lines); the server is a Cloudflare Worker (`worker.js`, a dozen lines) with one Durable Object per call.

## Run it

```sh
cd examples/basic
npx wrangler dev
```

and open http://localhost:8787 in two windows. wrangler copies the library into `public/lib/` first (`copy-lib.mjs`).

Without a relay, calls have chat and the people list but no pictures or sound. To get media, put a draft-18 MoQ relay URL with its token in `.dev.vars`:

```sh
echo "MOQ_RELAY_URL=https://draft-18.cloudflare.mediaoverquic.com/<token>" > .dev.vars
```

## Deploy it

```sh
npx wrangler secret put MOQ_RELAY_URL
npx wrangler deploy
```

Two things to change before anyone else uses it:

- **Who may start a call.** Here anyone can (`authorizeCreate` in `worker.js`). Check a sign-in, or a Turnstile token with `verifyTurnstile()`.
- **The relay token.** Everyone in a call is handed the relay URL, so use a token you are happy to share with the people in your calls.
