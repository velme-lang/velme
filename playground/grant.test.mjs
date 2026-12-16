import assert from "node:assert/strict";
import test from "node:test";
import { mayGrant } from "./grant.ts";

const trusted = { isTrusted: true, type: "click" };

test("gate review: browser floor: grant fallback mints only on a trusted click or key when the API is absent", () => {
  assert.equal(mayGrant(undefined, trusted), true);
  assert.equal(mayGrant(undefined, { isTrusted: true, type: "keydown" }), true);
  assert.equal(mayGrant(undefined, { isTrusted: false, type: "click" }), false);
  assert.equal(mayGrant(undefined, { isTrusted: true, type: "mousemove" }), false);
  assert.equal(mayGrant(undefined), false);
});

test("gate review: browser floor: with the API present only isActive decides, never the event", () => {
  assert.equal(mayGrant({ isActive: false }, trusted), false);
  assert.equal(mayGrant({ isActive: true }), true);
});
