// scripts/deploy.mjs: the wrangler arguments and secrets for a deploy.

import { test } from "node:test";
import assert from "node:assert/strict";
import { planDeploy, DEFAULT_CREATE } from "../scripts/deploy.mjs";

test("a deploy with no settings serves workers.dev and needs Turnstile to start a call", () => {
  const plan = planDeploy({});
  assert.deepEqual(plan.args, ["deploy", "--var", `MEET_CREATE:${DEFAULT_CREATE}`]);
  assert.equal(plan.domain, "");
  assert.deepEqual(plan.secrets, {});
});

test("the domain and every set setting reach wrangler", () => {
  const plan = planDeploy({
    MEET_DOMAIN: "Meet.Moqqy.com",
    MEET_TITLE: "Acme: Calls",
    MEET_ACCENT: "#123456",
    MEET_FEATURES: "chat,hand",
    MEET_CREATE: "key",
    MEET_MAX_PARTICIPANTS: "8",
    TURNSTILE_SITE_KEY: "",
  });
  assert.deepEqual(plan.args, [
    "deploy",
    "--domain",
    "meet.moqqy.com",
    "--var",
    "MEET_TITLE:Acme: Calls",
    "--var",
    "MEET_ACCENT:#123456",
    "--var",
    "MEET_FEATURES:chat,hand",
    "--var",
    "MEET_CREATE:key",
    "--var",
    "MEET_MAX_PARTICIPANTS:8",
  ]);
});

test("set secrets are uploaded, unset ones are left alone", () => {
  const plan = planDeploy({ MOQ_RELAY_URL: "https://relay.example/t", TURNSTILE_SECRET_KEY: " s " , MEET_CREATE_KEY: "" });
  assert.deepEqual(plan.secrets, { MOQ_RELAY_URL: "https://relay.example/t", TURNSTILE_SECRET_KEY: "s" });
  assert.ok(!plan.args.some((a) => a.includes("relay.example")), "secrets never go on the command line");
});

test("a dry run bundles only and carries no secrets", () => {
  const plan = planDeploy({ MEET_DOMAIN: "meet.moqqy.com", MOQ_RELAY_URL: "https://relay.example/t" }, { dryRun: true });
  assert.deepEqual(plan.secrets, {});
  assert.deepEqual(plan.args.slice(-3), ["--dry-run", "--outdir", "dist"]);
});

test("values that can't be used are refused", () => {
  assert.throws(() => planDeploy({ MEET_DOMAIN: "https://meet.moqqy.com" }), /not a hostname/);
  assert.throws(() => planDeploy({ MEET_DOMAIN: "meet" }), /not a hostname/);
  assert.throws(() => planDeploy({ MEET_TITLE: "a\nb" }), /one line/);
});
