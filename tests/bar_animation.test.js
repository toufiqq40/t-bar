import test from "node:test";
import assert from "node:assert/strict";
import {
  ISLAND_CIRCLE_DIAMETER,
  ISLAND_CLOSE_DURATION_MS,
  ISLAND_OPEN_DURATION_MS,
  islandBorderRadius,
  islandContentOpacity,
  islandDuration,
  islandScale,
  sampleIsland,
} from "../src/bar_animation.js";

test("collapsed scale renders a very tiny dot with equal width and height", () => {
  const scale = islandScale(520, 196);
  assert.ok(Math.abs(scale.x * 520 - ISLAND_CIRCLE_DIAMETER) < 1e-12);
  assert.ok(Math.abs(scale.y * 196 - ISLAND_CIRCLE_DIAMETER) < 1e-12);
  assert.equal(ISLAND_CIRCLE_DIAMETER, 4);
});

test("dot scale stays circular and bounded in very small layouts", () => {
  const narrow = islandScale(8, 196);
  const narrowSize = Math.min(ISLAND_CIRCLE_DIAMETER, 8, 196);
  assert.ok(Math.abs(narrow.x * 8 - narrowSize) < 1e-12);
  assert.ok(Math.abs(narrow.y * 196 - narrowSize) < 1e-12);

  const short = islandScale(520, 6);
  const shortSize = Math.min(ISLAND_CIRCLE_DIAMETER, 520, 6);
  assert.ok(Math.abs(short.x * 520 - shortSize) < 1e-12);
  assert.ok(Math.abs(short.y * 6 - shortSize) < 1e-12);
});

test("invalid layout dimensions use a tiny-dot fallback", () => {
  assert.deepEqual(islandScale(0, 196), {
    x: ISLAND_CIRCLE_DIAMETER / 520,
    y: ISLAND_CIRCLE_DIAMETER / 196,
  });
  assert.deepEqual(islandScale(Number.NaN, 196), {
    x: ISLAND_CIRCLE_DIAMETER / 520,
    y: ISLAND_CIRCLE_DIAMETER / 196,
  });
});

test("duration follows distance and direction for uninterrupted and reversed motion", () => {
  assert.equal(ISLAND_OPEN_DURATION_MS, 320);
  assert.equal(ISLAND_CLOSE_DURATION_MS, 260);
  assert.equal(islandDuration(0, 1), ISLAND_OPEN_DURATION_MS);
  assert.equal(islandDuration(1, 0), ISLAND_CLOSE_DURATION_MS);
  assert.equal(islandDuration(0.25, 1), ISLAND_OPEN_DURATION_MS * 0.75);
  assert.equal(islandDuration(1, 0.25), ISLAND_CLOSE_DURATION_MS * 0.75);
  assert.equal(islandDuration(0.5, 0.5), 0);
});

test("elapsed-time sampling is independent of display refresh rate", () => {
  const at60Hz = sampleIsland(0, 1, 1000 / 60, ISLAND_OPEN_DURATION_MS);
  const at144Hz = sampleIsland(0, 1, 1000 / 144, ISLAND_OPEN_DURATION_MS);
  assert.notEqual(at60Hz.progress, at144Hz.progress);

  const halfwayTime = ISLAND_OPEN_DURATION_MS / 2;
  const sameTime60 = sampleIsland(0, 1, halfwayTime, ISLAND_OPEN_DURATION_MS);
  const sameTime144 = sampleIsland(0, 1, halfwayTime, ISLAND_OPEN_DURATION_MS);
  assert.deepEqual(sameTime60, sameTime144);
  assert.ok(Math.abs(sameTime60.progress - Math.SQRT1_2) < 1e-12);
  assert.equal(sameTime60.done, false);
});

test("sampling reaches exact endpoints and supports reversing from mid-animation", () => {
  assert.deepEqual(sampleIsland(0.8, 0.2, 0, 200), { progress: 0.8, done: false });
  const midpoint = sampleIsland(0.8, 0.2, 100, 200);
  const expectedMidpoint = 0.8 - 0.6 * Math.SQRT1_2;
  assert.ok(Math.abs(midpoint.progress - expectedMidpoint) < 1e-12);
  assert.equal(midpoint.done, false);
  assert.deepEqual(sampleIsland(0.8, 0.2, 200, 200), { progress: 0.2, done: true });
  assert.deepEqual(sampleIsland(0.8, 0.2, 500, 200), { progress: 0.2, done: true });
  assert.deepEqual(sampleIsland(0.4, 0.4, 0, 0), { progress: 0.4, done: true });
});

test("border radius morphs from a circle to the rounded game bar", () => {
  assert.equal(islandBorderRadius(0), "calc(50.000% + 0.000px)");
  assert.equal(islandBorderRadius(0.5), "calc(25.000% + 13.000px)");
  assert.equal(islandBorderRadius(1), "calc(0.000% + 26.000px)");
  assert.equal(islandBorderRadius(-1), islandBorderRadius(0));
  assert.equal(islandBorderRadius(2), islandBorderRadius(1));
});

test("content stays hidden until the surface has expanded and fades in smoothly", () => {
  assert.equal(islandContentOpacity(0), 0);
  assert.equal(islandContentOpacity(0.74), 0);
  assert.ok(Math.abs(islandContentOpacity(0.87) - 0.5) < 1e-12);
  assert.equal(islandContentOpacity(1), 1);
  assert.equal(islandContentOpacity(2), 1);
});

test("sine ease-out responds early without an abrupt initial jump", () => {
  const earlyOpen = sampleIsland(0, 1, ISLAND_OPEN_DURATION_MS * 0.25, ISLAND_OPEN_DURATION_MS);
  assert.ok(earlyOpen.progress > 0.25);
  assert.ok(earlyOpen.progress < 0.5);

  const earlyClose = sampleIsland(1, 0, ISLAND_CLOSE_DURATION_MS * 0.25, ISLAND_CLOSE_DURATION_MS);
  assert.ok(earlyClose.progress > 0.5);
  assert.ok(earlyClose.progress < 0.75);
});
