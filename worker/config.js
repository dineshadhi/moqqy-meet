// What a deployment can change, read from the Worker's variables and
// secrets (wrangler.jsonc "vars", `wrangler secret put`, or the Cloudflare
// dashboard). Every setting is optional. README.md lists them.
//
// This file has no I/O of its own, so the tests run it under Node.
//
// Copyright the moqqy authors. Licensed under MIT OR Apache-2.0.

/** The parts of the call a deployment can turn off. */
export const FEATURES = ["chat", "screen", "hand"];

/** Who may start a call. */
export const CREATE_MODES = ["open", "key", "turnstile"];

/** The Turnstile action a create check must carry, so a token made for another form does not count. */
export const TURNSTILE_ACTION = "create-meeting";

const DEFAULT_TITLE = "Moqqy Meet";
const DEFAULT_ACCENT = "#1768ee";
const DEFAULT_PREFIX = "moqqy/meet";

/** Cloudflare's draft-18 MoQ relay, used when MOQ_RELAY_URL is only a token. */
export const CLOUDFLARE_RELAY = "https://draft-18.cloudflare.mediaoverquic.com";
const MAX_TITLE = 60;

/** A wrangler var, trimmed; "" when unset. Vars may be strings, numbers or booleans. */
function text(value) {
  if (value === undefined || value === null) return "";
  return String(value).trim();
}

/** A colour the page can use safely in CSS: #rgb or #rrggbb. */
function accent(value) {
  const v = text(value);
  return /^#(?:[0-9a-f]{3}|[0-9a-f]{6})$/i.test(v) ? v.toLowerCase() : DEFAULT_ACCENT;
}

/** A whole number from 0 up, or the fallback. */
function count(value, fallback) {
  const v = text(value);
  if (!/^\d+$/.test(v)) return fallback;
  return Math.min(Number(v), 10_000);
}

/** "chat,screen" style lists; unknown names are ignored. Unset means every feature. */
function features(value) {
  const v = text(value);
  if (!v) return [...FEATURES];
  if (v === "none") return [];
  const wanted = new Set(v.split(/[\s,]+/).map((s) => s.toLowerCase()));
  return FEATURES.filter((f) => wanted.has(f));
}

/** A MoQ namespace prefix: slash-separated parts of letters, digits, - and _. */
function prefix(value) {
  const v = text(value).replace(/^\/+|\/+$/g, "");
  return /^[A-Za-z0-9_-]+(?:\/[A-Za-z0-9_-]+)*$/.test(v) && v.length <= 100 ? v : DEFAULT_PREFIX;
}

/**
 * Who may start a call. MEET_CREATE picks it; unset, it follows the
 * secrets that are there: Turnstile keys mean "turnstile", a create key
 * means "key", and neither means "closed". Only MEET_CREATE "open" lets
 * anyone start one, since every call uses the relay token you pay for.
 * A mode whose secret is missing is "closed" too: nobody can start a call
 * until it is set, which is safer than quietly falling back to open.
 */
function createMode(env) {
  const asked = text(env.MEET_CREATE).toLowerCase();
  const hasTurnstile = !!(text(env.TURNSTILE_SITE_KEY) && text(env.TURNSTILE_SECRET_KEY));
  const hasKey = !!text(env.MEET_CREATE_KEY);
  if (!asked) return hasTurnstile ? "turnstile" : hasKey ? "key" : "closed";
  if (asked === "open") return "open";
  if (asked === "turnstile") return hasTurnstile ? "turnstile" : "closed";
  if (asked === "key") return hasKey ? "key" : "closed";
  return "closed";
}

/**
 * The relay URL people are handed when they join, from MOQ_RELAY_URL, or
 * null. It takes either the whole URL with its token, like
 * https://draft-18.cloudflare.mediaoverquic.com/<token>, or the token alone,
 * which is put on Cloudflare's draft-18 relay. Quotes and spaces around it
 * are dropped. A placeholder left in from .dev.vars.example (anything with
 * < or >) or a value that is neither counts as unset, so the page offers chat
 * only instead of failing to connect.
 */
export function relayUrl(env = {}) {
  const v = text(env.MOQ_RELAY_URL).replace(/^["']+|["']+$/g, "").trim();
  if (!v || /[<>\s]/.test(v)) return null;
  if (/^[A-Za-z0-9._~-]+$/.test(v)) return `${CLOUDFLARE_RELAY}/${v}`;
  try {
    const url = new URL(v);
    if (url.protocol !== "https:" || url.username || url.password) return null;
    return url.href;
  } catch {
    return null;
  }
}

/** The deployment's settings, from env. Never throws. */
export function readConfig(env = {}) {
  const title = text(env.MEET_TITLE).slice(0, MAX_TITLE) || DEFAULT_TITLE;
  const relay = relayUrl(env);
  return {
    title,
    accent: accent(env.MEET_ACCENT),
    features: features(env.MEET_FEATURES),
    create: createMode(env),
    turnstileSiteKey: text(env.TURNSTILE_SITE_KEY),
    maxParticipants: count(env.MEET_MAX_PARTICIPANTS, 0),
    namespacePrefix: prefix(env.MEET_NAMESPACE_PREFIX),
    relay: relay !== null,
    // Only the address: the path holds the relay's token.
    relayOrigin: relay ? new URL(relay).origin : "",
  };
}

/** What the page is told (GET /api/config). No secrets: those stay in the Worker. */
export function publicConfig(config) {
  return {
    title: config.title,
    accent: config.accent,
    features: config.features,
    create: config.create,
    turnstileSiteKey: config.create === "turnstile" ? config.turnstileSiteKey : "",
    maxParticipants: config.maxParticipants,
    media: config.relay,
    // For the check before joining that the network lets QUIC through.
    relayOrigin: config.relayOrigin,
  };
}

/** The room Durable Object's options. */
export function roomOptions(env) {
  const config = readConfig(env);
  return { maxParticipants: config.maxParticipants, namespacePrefix: config.namespacePrefix };
}

/** Compares two strings in time that does not depend on where they differ. */
export function sameSecret(a, b) {
  const x = new TextEncoder().encode(String(a));
  const y = new TextEncoder().encode(String(b));
  let diff = x.length ^ y.length;
  for (let i = 0; i < Math.max(x.length, y.length); i++) diff |= (x[i] ?? 0) ^ (y[i] ?? 0);
  return diff === 0;
}

/**
 * Whether this request may start a call. The page sends JSON:
 * { "key": "..." } for the key mode, { "turnstile": "<token>" } for Turnstile.
 * `verify` checks a Turnstile token (verifyTurnstile from moqqy's meet server).
 */
export async function mayCreate(request, env, verify) {
  const mode = readConfig(env).create;
  if (mode === "open") return true;
  if (mode === "closed") return false;
  const body = await request.json().catch(() => null);
  if (!body || typeof body !== "object") return false;
  if (mode === "key") return typeof body.key === "string" && body.key !== "" && sameSecret(body.key, text(env.MEET_CREATE_KEY));
  return verify(typeof body.turnstile === "string" ? body.turnstile : "", text(env.TURNSTILE_SECRET_KEY), {
    ip: request.headers.get("CF-Connecting-IP") ?? "",
    action: TURNSTILE_ACTION,
  });
}
