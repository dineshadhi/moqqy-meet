// What a deployment can change, read from the Worker's variables and
// secrets (wrangler.jsonc "vars", `wrangler secret put`, or the Cloudflare
// dashboard). Every setting is optional. README.md lists them.
//
// This file has no I/O of its own, so the tests run it under Node.
//
// Copyright the moqqy authors. Licensed under MIT OR Apache-2.0.

/** The parts of the call a deployment can turn off. */
export const FEATURES = ["chat", "screen", "hand"];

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
    maxParticipants: count(env.MEET_MAX_PARTICIPANTS, 0),
    namespacePrefix: prefix(env.MEET_NAMESPACE_PREFIX),
    relay: relay !== null,
  };
}

/** What the page is told (GET /api/config). No secrets: those stay in the Worker. */
export function publicConfig(config) {
  return {
    title: config.title,
    accent: config.accent,
    features: config.features,
    maxParticipants: config.maxParticipants,
    media: config.relay,
  };
}

/** The room Durable Object's options. */
export function roomOptions(env) {
  const config = readConfig(env);
  return { maxParticipants: config.maxParticipants, namespacePrefix: config.namespacePrefix };
}
