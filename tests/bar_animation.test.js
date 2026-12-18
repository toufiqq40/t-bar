import test from "node:test";
import assert from "node:assert/strict";
import {
  ISLAND_CLOSE_WAIT_MS,
  islandCloseWait,
  islandScale,
} from "../src/bar_animation.js";

test("island scale produces a compact centered pill from the full bar dimensions", () => {
  const scale = islandScale(520, 196);
  assert.ok(Math.abs(scale.x - 124 / 520) < 1e-12);
  assert.ok(Math.abs(scale.y - 34 / 196) < 1e-12);
});

test("island scale is clamped for very wide, narrow, and short bars", () => {
  assert.deepEqual(islandScale(2000, 196), { x: 0.08, y: 34 / 196 });
  assert.deepEqual(islandScale(100, 196), { x: 0.48, y: 34 / 196 });
  assert.deepEqual(islandScale(520, 50), { x: 124 / 520, y: 0.32 });
});

test("invalid layout dimensions use a safe collapsed scale", () => {
  assert.deepEqual(islandScale(0, 196), { x: 0.24, y: 0.18 });
  assert.deepEqual(islandScale(Number.NaN, 196), { x: 0.24, y: 0.18 });
});

test("close waiting matches the animation and is skipped for reduced motion", () => {
  assert.equal(islandCloseWait(false), ISLAND_CLOSE_WAIT_MS);
  assert.equal(islandCloseWait(true), 0);
});
