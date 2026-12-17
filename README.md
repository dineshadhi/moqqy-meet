# moqqy-meet

A library for building video call apps over
[Media over QUIC](https://datatracker.ietf.org/wg/moq/about/), and an example
app built on it that you can deploy as it is.

- **The library** is moqqy's meet library: a `Room` for the browser that joins
  a call, publishes your camera, microphone and screen and subscribes to
  everyone else's, plus a room server for Cloudflare Workers (one Durable
  Object per call). Pictures and sound go over MoQ through a relay, never
  through your server. Its source is in
  [moqqy](https://github.com/dineshadhi/moqqy) at `web/src/meet`; this
  repository carries a copy in `public/moqqy/`.
  **[Read the API reference](docs/api.md).**
- **The example app** is everything else here: the page, the Worker and its
  settings. It runs at [meet.moqqy.com](https://meet.moqqy.com). Start a call,
  share its link or code, and talk with camera, microphone, screen sharing,
  raised hands and chat. Deploy your own copy on your Cloudflare account and
  set its title, colour, features and who may start calls.

## Build your own call app

Copy the `public/moqqy/` folder into your app. It is plain JavaScript
modules with TypeScript declarations, so there is nothing to build or
install.

In the browser:

```js
import { Room } from "./moqqy/meet/index.js";

const room = new Room({ url: "/api/meet/kfr-tmb-wad/ws", name: "Ada" });
room.on("participantJoined", (person) => grid.append(person.videoTrack.attach()));
room.on("message", (m) => console.log(m.name, m.text));

await room.localParticipant.setCameraEnabled(true);
await room.localParticipant.setMicrophoneEnabled(true);
await room.join();
await room.startAudio();
```

In a Cloudflare Worker, with a Durable Object binding named `MEET_ROOM`:

```js
import { MeetRoom, createMeetHandler } from "./moqqy/meet/server/cloudflare.js";
export { MeetRoom };

const meet = createMeetHandler({ relayUrl: (env) => env.MOQ_RELAY_URL });

export default {
  async fetch(request, env, ctx) {
    return (await meet(request, env, ctx)) ?? env.ASSETS.fetch(request);
  },
};
```

[`docs/api.md`](docs/api.md) covers every class, event and option, and the
server for Node. [`public/app.js`](public/app.js) is a full app on this API
to copy from: the preview before joining, tiles, controls, chat and people.

The rest of this file is about deploying the example app.

## What you need

- **A Cloudflare account.** The free Workers plan is enough: the call
  rooms are SQLite-backed Durable Objects, which the free plan allows.
- **A MoQ relay** that speaks draft-18, with a token, such as
  `https://draft-18.cloudflare.mediaoverquic.com/<token>`. Without one,
  calls work with chat and the people list but no pictures or sound.
- **People on Chrome or Edge** to send and receive video and sound
  (WebTransport and WebCodecs). Other browsers can join for chat.

## Deploy

```sh
git clone https://github.com/dineshadhi/moqqy-meet
cd moqqy-meet
npx wrangler login
npx wrangler secret put MOQ_RELAY_URL     # paste the relay URL with its token
npx wrangler deploy
```

The first deploy creates the Worker and its Durable Object. Wrangler prints
the `*.workers.dev` address; add your own domain under the Worker's
**Settings > Domains & Routes** in the Cloudflare dashboard, or with a
`routes` entry in `wrangler.jsonc`.

You can also import the repository under **Workers & Pages > Create >
Import a repository**; Cloudflare then deploys each push. Set the secrets in
the Worker's **Settings > Variables and Secrets**.

Out of the box anyone who can open the page can start a call. Pick who may
start one (below) before you share the address widely.

### Deploy from GitHub Actions

`.github/workflows/deploy.yml` deploys every push to `main` that changes the
app, the way [meet.moqqy.com](https://meet.moqqy.com) is deployed from this
repository. Pull requests get a dry run. To use it in your own copy:

1. Add the repository secrets `CLOUDFLARE_API_TOKEN` (an API token with
   **Workers Scripts: Edit** on the account and **Workers Routes: Edit** on
   your domain's zone) and `CLOUDFLARE_ACCOUNT_ID`.
2. Add the repository variable `MEET_DOMAIN`, such as `meet.example.com`.
   Cloudflare creates its DNS record and certificate on the first deploy, as
   long as the zone is in the same account and has no record of that name
   yet. Without it the app is served at its `*.workers.dev` address.
3. Add the secrets the app needs (`MOQ_RELAY_URL`, and `TURNSTILE_SECRET_KEY`
   or `MEET_CREATE_KEY`) as repository secrets too. Each deploy uploads the
   ones that are set as Worker secrets; ones that are not set keep their
   value in Cloudflare.
4. Set any setting below as a repository variable of the same name. It
   replaces the value in `wrangler.jsonc` for these deploys.

Deploys from the workflow need a Turnstile check to start a call unless the
`MEET_CREATE` variable says otherwise, so a deploy never opens your relay to
anyone by accident. Because each deploy sets every variable, change settings
in GitHub, not in the Cloudflare dashboard. Run the same deploy yourself with
`node scripts/deploy.mjs` (`--dry-run` to bundle only).

## Settings

Every setting is optional. Variables go in `wrangler.jsonc` under `"vars"`
(or the dashboard); secrets go in with `npx wrangler secret put NAME` (or
the dashboard, as a secret). After a change, deploy again.

| Name | Kind | What it does | Default |
| --- | --- | --- | --- |
| `MEET_TITLE` | var | The name on the page and in the browser tab (60 characters at most) | `Meet` |
| `MEET_ACCENT` | var | The buttons' colour, `#rgb` or `#rrggbb` | `#1768ee` |
| `MEET_FEATURES` | var | Which parts of the call are on: any of `chat`, `screen`, `hand`, comma-separated, or `none` | all three |
| `MEET_CREATE` | var | Who may start a call: `open`, `key` or `turnstile` (see below) | picked from the secrets |
| `MEET_CREATE_KEY` | secret | The key people type to start a call, for `key` | |
| `TURNSTILE_SITE_KEY` | var | Your Turnstile widget's site key, for `turnstile` | |
| `TURNSTILE_SECRET_KEY` | secret | Its secret key, for `turnstile` | |
| `MEET_MAX_PARTICIPANTS` | var | The most people in one call; `0` for no limit | `0` |
| `MEET_NAMESPACE_PREFIX` | var | Where calls live on the relay: `<prefix>/<code>/<person>` | `moqqy/meet` |
| `MOQ_RELAY_URL` | secret | The relay URL with its token | none: chat only |

A value that is not valid (a colour that is not `#rgb`, a limit that is not
a number) is ignored and the default is used, so a typo cannot break the
page.

### Who may start a call

Joining a call only takes its link or code. Starting one is what you
control with `MEET_CREATE`:

- `open`: anyone who can open the page.
- `key`: people who type the key you set in `MEET_CREATE_KEY`. Good for a
  team or a family.
- `turnstile`: anyone who passes a
  [Cloudflare Turnstile](https://developers.cloudflare.com/turnstile/) check,
  which stops bots. Make a widget for your domain in the dashboard and set
  `TURNSTILE_SITE_KEY` and `TURNSTILE_SECRET_KEY`.

Leave `MEET_CREATE` empty and it follows the secrets you set: both Turnstile
keys mean `turnstile`, a create key means `key`, neither means `open`. If you
set `MEET_CREATE` to `key` or `turnstile` but its secret is missing, nobody
can start a call until you add it; it does not quietly fall back to open.

### What to know about the relay token

Everyone in a call is handed `MOQ_RELAY_URL` so their browser can reach the
relay, so anyone in a call can copy the token out. Use a token you are happy
to share with the people in your calls, and replace it (`wrangler secret
put MOQ_RELAY_URL`) if it gets out. Relay traffic and Durable Object use are
billed to the accounts they belong to.

## Run it locally

```sh
echo 'MOQ_RELAY_URL=https://draft-18.cloudflare.mediaoverquic.com/<token>' > .dev.vars   # optional
npm run dev
```

This runs the Worker and the real Durable Object under `wrangler dev` at
`http://localhost:8787`. Try a setting with `--var`, like
`npx wrangler dev --var MEET_TITLE:"Acme Calls" --var MEET_FEATURES:chat`.

## What is in here

| Path | What it is |
| --- | --- |
| `public/` | The example app's page: `index.html`, `app.js` (home, joining, the call, chat), `layout.js` (sizes the video tiles), `menu.js` (the header's menu and copy buttons), `styles.css` and `meet.css` (moqqy.com's look), `favicon.svg` (moqqy's logo) |
| `public/moqqy/` | The library: moqqy's browser client and meet library, copied unchanged from moqqy at the commit in `VENDOR.json` |
| `docs/api.md` | The library's API reference |
| `worker/index.js` | The Worker: `/api/config`, the call routes at `/api/meet`, and the page for every other path |
| `worker/config.js` | Reads the settings from the Worker's variables and decides who may start a call |
| `wrangler.jsonc` | The Worker's config, with every variable and its default |
| `test/` | Unit tests (`npm test`): the settings, the Worker routes and the room Durable Object under Node |
| `e2e/worker.mjs` | The Worker under `wrangler dev` with a deployment's settings, joined by Room clients from Node |
| `e2e/app.mjs` | Two people in one call in headless Chrome; with `MOQ_RELAY_URL` set, video and sound over MoQ both ways |
| `scripts/sync-moqqy.mjs` | Copies moqqy's client into `public/moqqy` and checks it is unchanged |
| `scripts/deploy.mjs` | Deploys with the settings and secrets from the environment, then checks the address answers |
| `.github/workflows/` | `ci.yml` runs every test; `deploy.yml` deploys `main` to meet.moqqy.com |

The page is plain JavaScript modules served as they are: no build step and
no packages. The Worker only needs Wrangler to deploy.

## Changing the app

Change the page in `public/` the way you like: `app.js` uses only the meet
library's public API, and the look comes from `styles.css` (moqqy.com's) and
`meet.css` (the call screens). The library's own code in
`public/moqqy/` is a copy of moqqy and stays unchanged (CI checks it), so
changes to it go to moqqy first. To take a newer moqqy:

```sh
node scripts/sync-moqqy.mjs ../moqqy        # a moqqy checkout at the commit you want
npm test
```

## Tests

```sh
npm test                 # unit tests
node e2e/worker.mjs      # the Worker and Durable Object under wrangler dev
node e2e/app.mjs shots   # two people in headless Chrome (CHROME=path if it is not found)
```

CI runs all of them on every pull request, checks `public/moqqy` against
moqqy on GitHub, and makes a deploy bundle without deploying. Set the
repository secret `MOQ_RELAY_URL` to check media in the Chrome test too.

## License

MIT or Apache-2.0, at your choice.
