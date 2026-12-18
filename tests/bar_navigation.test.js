import test from "node:test";
import assert from "node:assert/strict";
import { barNavigationTarget, barZoneItems } from "../src/bar_navigation.js";

function navigate(overrides = {}) {
  return barNavigationTarget({
    zone: "games",
    index: 0,
    direction: "horizontal",
    delta: 1,
    gameCount: 3,
    actionCount: 3,
    ...overrides,
  });
}

test("left and right traverse games and right enters actions only at the last game", () => {
  assert.deepEqual(navigate(), { zone: "games", index: 1 });
  assert.deepEqual(navigate({ index: 1 }), { zone: "games", index: 2 });
  assert.deepEqual(navigate({ index: 2 }), { zone: "actions", index: 0 });
  assert.deepEqual(navigate({ direction: "horizontal", delta: -1 }), {
    zone: "games",
    index: 0,
  });
  assert.deepEqual(navigate({ index: 2, delta: -1 }), { zone: "games", index: 1 });
});

test("vertical input does not enter or move within games", () => {
  assert.deepEqual(navigate({ index: 1, direction: "vertical", delta: 1 }), {
    zone: "games",
    index: 1,
  });
  assert.deepEqual(navigate({ index: 1, direction: "vertical", delta: -1 }), {
    zone: "games",
    index: 1,
  });
});

test("up and down wrap through all visible right-side actions", () => {
  assert.deepEqual(
    navigate({ zone: "actions", index: 0, direction: "vertical", delta: -1 }),
    { zone: "actions", index: 2 }
  );
  assert.deepEqual(
    navigate({ zone: "actions", index: 2, direction: "vertical", delta: 1 }),
    { zone: "actions", index: 0 }
  );
  assert.deepEqual(
    navigate({ zone: "actions", index: 0, direction: "vertical", delta: 1 }),
    { zone: "actions", index: 1 }
  );
  assert.deepEqual(
    navigate({ zone: "actions", index: 2, direction: "vertical", delta: -1 }),
    { zone: "actions", index: 1 }
  );
  assert.deepEqual(
    navigate({
      zone: "actions",
      index: 1,
      actionCount: 2,
      direction: "vertical",
      delta: 1,
    }),
    { zone: "actions", index: 0 }
  );
});

test("left returns to the remembered game and right stays in actions", () => {
  assert.deepEqual(
    navigate({ zone: "actions", index: 1, delta: -1, preferredGameIndex: 2 }),
    { zone: "games", index: 2 }
  );
  assert.deepEqual(
    navigate({ zone: "actions", index: 1, delta: 1, preferredGameIndex: 2 }),
    { zone: "actions", index: 1 }
  );
});

test("right returns to the remembered action when re-entering the column", () => {
  assert.deepEqual(navigate({ index: 2, preferredActionIndex: 1 }), {
    zone: "actions",
    index: 1,
  });
});

test("changing columns also switches the active item list", () => {
  const games = ["game-1", "game-2"];
  const actions = ["osd", "exit", "kill"];
  assert.equal(barZoneItems("games", games, actions), games);
  assert.equal(barZoneItems("actions", games, actions), actions);
});

test("empty columns and zero input are handled without invalid focus", () => {
  assert.deepEqual(navigate({ index: 2, actionCount: 0 }), { zone: "games", index: 2 });
  assert.deepEqual(
    navigate({ gameCount: 0, zone: "actions", index: 1, delta: -1 }),
    { zone: "actions", index: 1 }
  );
  assert.deepEqual(navigate({ index: 1, delta: 0 }), { zone: "games", index: 1 });
  assert.deepEqual(navigate({ gameCount: 0, actionCount: 0 }), {
    zone: "games",
    index: 0,
  });
});
