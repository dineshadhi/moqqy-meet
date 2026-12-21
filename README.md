# moqqy-meet

[![Deploy to Cloudflare](https://deploy.workers.cloudflare.com/button)](https://deploy.workers.cloudflare.com/?url=https://github.com/dineshadhi/moqqy-meet)

<!-- dash-content-start -->

A library for building video call apps over
[Media over QUIC](https://datatracker.ietf.org/wg/moq/about/), and an example
app built on it that you can deploy as it is.

moqqy-meet is powered by
[Cloudflare Durable Objects](https://developers.cloudflare.com/durable-objects/),
which run each call, and
[Cloudflare's MoQ relay](https://developers.cloudflare.com/moq/), which
carries everyone's video and sound.

- **The library** is moqqy's meet library: a `Room` for the browser that joins
  a call, publishes your camera, microphone and screen and subscribes to
  everyone else's, plus a room server for Cloudflare Workers (one Durable
  Object per call). Pictures and sound go over MoQ through a relay, never
  through your server. Its source is in
  [moqqy](https://github.com/dineshadhi/moqqy) at `web/src/meet`; this
  repository carries a copy in `public/moqqy/`.
  **[Read the API reference](https://github.com/dineshadhi/moqqy-meet/blob/main/docs/api.md).**
- **The example app** is everything else here: the page, the Worker and its
  settings. It runs at [meet.moqqy.com](https://meet.moqqy.com). Start a call,
  share its link or code, and talk with camera, microphone, screen sharing,
  raised hands and chat. Deploy your own copy on your Cloudflare account with
  the button above: the only thing to paste is your relay token.

<!-- dash-content-end -->

## Calls from a terminal

`moqqy-meet` in [`cli/`](cli) starts and joins the same calls from a
terminal on macOS or Linux, with your camera and microphone, video drawn in
the terminal and the chat beside it. People in a browser and in a terminal
see and hear each other.

```sh
git clone --recurse-submodules https://github.com/dineshadhi/moqqy-meet
cargo install --path moqqy-meet/cli/terminal
moqqy-meet new                    # or: moqqy-meet join kfr-tmb-wad
```

See [cli/README.md](cli/README.md).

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
- **A MoQ relay token.** Cloudflare's MoQ relay is free while it is in beta.
  Without a token, calls work with chat and the people list but no pictures
  or sound. Any relay that speaks MoQ draft-18 works too.
- **People on Chrome or Edge** to send and receive video and sound
  (WebTransport and WebCodecs). Other browsers can join for chat.
- **Networks that let QUIC through** (UDP port 443). Some office networks
  and VPNs block it; the joining page warns when the relay can't be reached.

## Deploy your own

### With the Deploy to Cloudflare button

1. **Make a relay.** In the [Cloudflare dashboard](https://dash.cloudflare.com/),
   open **Media > Realtime > MoQ Relay** and create a relay. Copy its token
   that can publish and subscribe; Cloudflare shows it only once.
2. **Press [Deploy to Cloudflare](https://deploy.workers.cloudflare.com/?url=https://github.com/dineshadhi/moqqy-meet).**
   Sign in and pick a name. Cloudflare copies this repository into your
   GitHub or GitLab account and creates the Worker and its Durable Object
   for you.
3. **Paste your relay token** into `MOQ_RELAY_URL`, then deploy. The token
   alone is enough; the whole URL,
   `https://draft-18.cloudflare.mediaoverquic.com/<token>`, works too. The
   page also offers `MEET_TITLE`, the name on your page; keep `Moqqy Meet`
   or type your own.
4. **Open the `*.workers.dev` address** Cloudflare shows you and start a
   call.

Every push to your copy deploys again, through Cloudflare's Workers Builds.
Anyone who opens your page can start a call on your relay; to limit that,
add a key or a Turnstile check later ([Who may start a call](#who-may-start-a-call)).

What the button does for you: the Worker, the Durable Object and its
migration, the build and deploy on every push, and a `workers.dev` address
with HTTPS. Everything else starts with a default that works, and you can
change it later ([Settings](#settings)). What is still yours to do: make the
relay token (the button cannot make one) and, if you want, add your own
domain.

### Your own domain

In the dashboard, open the Worker, then **Settings > Domains & Routes >
Add > Custom domain**, and type the address, like `meet.example.com`. The
domain's zone has to be on Cloudflare in the same account; Cloudflare makes
the DNS record and the certificate. To keep it in code instead, add this to
`wrangler.jsonc` in your copy:

```jsonc
"routes": [{ "pattern": "meet.example.com", "custom_domain": true }]
```

### Change settings later

Open the Worker in the dashboard, then **Settings > Variables and Secrets**,
and add or change any setting from [Settings](#settings): a colour, who may
start calls, and so on. Settings and secrets you set there stay across
deploys (`wrangler.jsonc` has `"keep_vars": true`). The title is the one
setting kept in `wrangler.jsonc`, so change it there in your copy and push.

### With Wrangler

```sh
git clone https://github.com/dineshadhi/moqqy-meet
cd moqqy-meet
npx wrangler login
npx wrangler secret put MOQ_RELAY_URL     # paste the relay token
npm run deploy
```

The first deploy creates the Worker and its Durable Object, and Wrangler
prints the `*.workers.dev` address. You can also import the repository under
**Workers & Pages > Create > Import a repository** and set the secret in the
Worker's **Settings > Variables and Secrets**.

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
4. Set any setting below as a repository variable of the same name. Each
   deploy sets the ones that are set.

Deploys from the workflow let anyone start a call, from the page or from the
terminal client, unless the `MEET_CREATE` variable says otherwise. The
terminal can't pass a Turnstile check, so with `turnstile` it can only join
calls started in a browser. A setting you set in GitHub wins over the dashboard on
every deploy. Run the same deploy yourself with
`node scripts/deploy.mjs` (`--dry-run` to bundle only).

## Settings

Every setting is optional and has a default. Set variables in the Worker's
**Settings > Variables and Secrets** in the dashboard (or in a `"vars"` block
in `wrangler.jsonc`); secrets go in the same dashboard page as a secret, or
with `npx wrangler secret put NAME`.

| Name | Kind | What it does | Default |
| --- | --- | --- | --- |
| `MEET_TITLE` | var | The name on the page and in the browser tab (60 characters at most) | `Moqqy Meet` |
| `MEET_ACCENT` | var | The buttons' colour, `#rgb` or `#rrggbb` | `#1768ee` |
| `MEET_FEATURES` | var | Which parts of the call are on: any of `chat`, `screen`, `hand`, comma-separated, or `none` | all three |
| `MEET_CREATE` | var | Who may start a call: `open`, `key` or `turnstile` (see below) | picked from the secrets; `open` without one |
| `MEET_CREATE_KEY` | secret | The key people type to start a call, for `key` | |
| `TURNSTILE_SITE_KEY` | var | Your Turnstile widget's site key, for `turnstile` | |
| `TURNSTILE_SECRET_KEY` | secret | Its secret key, for `turnstile` | |
| `MEET_MAX_PARTICIPANTS` | var | The most people in one call; `0` for no limit | `0` |
| `MEET_NAMESPACE_PREFIX` | var | Where calls live on the relay: `<prefix>/<code>/<person>` | `moqqy/meet` |
| `MOQ_RELAY_URL` | secret | The relay token, or the relay URL with its token | none: chat only |

A value that is not valid (a colour that is not `#rgb`, a limit that is not
a number) is ignored and the default is used, so a typo cannot break the
page.

### Who may start a call

Joining a call only takes its link or code. Starting one is what you
control with `MEET_CREATE`. With nothing set, anyone who opens the page can
start a call, and every call uses your relay token, so add a key or a
Turnstile check if your page's address is not just for people you know.

- `open`: anyone who can open the page.
- `key`: people who type the key you set in `MEET_CREATE_KEY`. Good for a
  team or a family.
- `turnstile`: anyone who passes a
  [Cloudflare Turnstile](https://developers.cloudflare.com/turnstile/) check,
  which stops bots. In the dashboard, open **Turnstile > Add widget**, add
  your hostname (the `workers.dev` one, your own domain, or both), and set
  the widget's site key as the `TURNSTILE_SITE_KEY` var and its secret key
  as the `TURNSTILE_SECRET_KEY` secret.

Leave `MEET_CREATE` empty and it follows the secrets you set: both Turnstile
keys mean `turnstile`, a create key means `key`, and neither means `open`. If you
set `MEET_CREATE` to `key` or `turnstile` but its secret is missing, nobody
can start a call until you add it; it does not quietly fall back to open.

### What to know about the relay token

Everyone in a call is handed `MOQ_RELAY_URL` so their browser can reach the
relay, so anyone in a call can copy the token out. A relay token works for
every call on that relay, so whoever has it can also watch or send into
other calls on it if they learn a call's code. Use a token you are happy to
share with the people in your calls, and replace it (`wrangler secret put
MOQ_RELAY_URL`) if it gets out. Relay traffic and Durable Object use are
billed to the accounts they belong to.

## Run it locally

```sh
cp .dev.vars.example .dev.vars   # then put your relay token in it (or leave it for chat only),
                                 # anyone can start a call unless you add a MEET_CREATE_KEY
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
| `wrangler.jsonc` | The Worker's config: the Durable Object, the page's files and the title; other settings keep their defaults from `worker/config.js` |
| `.dev.vars.example` | The secrets the Deploy to Cloudflare button asks for, and a start for `.dev.vars` |
| `package.json` | `npm run dev`, `npm run deploy`, the tests, and under `cloudflare.bindings` the text the deploy page shows for each setting |
| `test/` | Unit tests (`npm test`): the settings, the Worker routes and the room Durable Object under Node |
| `e2e/worker.mjs` | The Worker under `wrangler dev` with a deployment's settings, joined by Room clients from Node |
| `e2e/app.mjs` | Two people in one call in headless Chrome; with `MOQ_RELAY_URL` set, video and sound over MoQ both ways |
| `cli/` | `moqqy-meet` for the terminal (Rust): `terminal/` is the command and its screens, `media/` the cameras, microphones and codecs (libvpx and libopus as submodules in `media/vendor`); see [cli/README.md](cli/README.md) |
| `e2e/terminal.mjs` | The terminal and the browser app in one call in headless Chrome: video, sound and chat both ways |
| `scripts/sync-moqqy.mjs` | Copies moqqy's client into `public/moqqy` and checks it is unchanged |
| `scripts/deploy.mjs` | Deploys with the settings and secrets from the environment, then checks the address answers |
| `.github/workflows/` | `ci.yml` runs every test; `terminal.yml` builds and tests `cli/` on Linux and macOS and runs `e2e/terminal.mjs`; `deploy.yml` deploys `main` to meet.moqqy.com |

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
(cd cli && cargo test)   # the terminal client, and two terminals in one call
node e2e/terminal.mjs    # a terminal and the browser app in one call (build cli/ first)
```

CI runs all of them on every pull request, checks `public/moqqy` against
moqqy on GitHub, and makes a deploy bundle without deploying. Set the
repository secret `MOQ_RELAY_URL` to check media in the Chrome test too.

## Credits

moqqy-meet is powered by Cloudflare: each call runs in a
[Durable Object](https://developers.cloudflare.com/durable-objects/), and
video and sound go through
[Cloudflare's MoQ relay](https://developers.cloudflare.com/moq/). The MoQ
client is [moqqy](https://github.com/dineshadhi/moqqy).

## License

MIT or Apache-2.0, at your choice.
