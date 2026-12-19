import test from "node:test";
import assert from "node:assert/strict";
import { installBarStub, nextFrames } from "./dom_stub.js";

const GAMES = [
  {
    id: "g1",
    name: "Elden Ring",
    exe_path: "C:/games/eldenring.exe",
    logo_path: "C:/games/eldenring.png",
    playtime_seconds: 7200,
  },
  {
    id: "g2",
    name: "Hades",
    exe_path: "C:/games/hades.exe",
    logo_path: "",
    playtime_seconds: 3600,
  },
];

let bootCount = 0;

async function boot(overrides = {}) {
  const stub = installBarStub({
    games: GAMES.map((game) => ({ ...game })),
    session: { running: true, game_id: "g1", game_name: "Elden Ring", elapsed_seconds: 65 },
    ...overrides,
  });
  // Fresh module instance per test: the stub globals are new each time.
  bootCount += 1;
  await import(`../src/bar.js?stub=${bootCount}`);
  await nextFrames(120);
  return stub;
}

const tiles = (stub) => stub.registry.get("gamesStrip").children;
const tileFor = (stub, id) => tiles(stub).find((tile) => tile.dataset.gameId === id);
const countCalls = (stub, command) => stub.calls.filter(([name]) => name === command).length;

test("overlay tiles are reused so game icons are never reloaded", async () => {
  const stub = await boot();
  try {
    const strip = stub.registry.get("gamesStrip");
    assert.equal(strip.children.length, 2);

    const firstTile = tileFor(stub, "g1");
    const firstImage = firstTile.firstChild.children[0];
    assert.match(firstImage.src, /^asset:\/\/C:\/games\/eldenring\.png$/);
    assert.doesNotMatch(firstImage.src, /[?&]v=/, "icon URLs must be stable, not cache-busted");

    // Several refreshes, including one that changes playtime and running state.
    stub.state.games[0].playtime_seconds = 9000;
    stub.state.session = { running: true, game_id: "g2", game_name: "Hades", elapsed_seconds: 3 };
    for (let i = 0; i < 3; i += 1) {
      stub.handlers["game-state-changed"]({ payload: { ...stub.state.session } });
      await nextFrames(80);
    }

    assert.equal(tileFor(stub, "g1"), firstTile, "the tile node must survive a refresh");
    assert.equal(firstTile.firstChild.children[0], firstImage, "the <img> must survive a refresh");
    assert.equal(tileFor(stub, "g1").classList.contains("running-now"), false);
    assert.equal(tileFor(stub, "g2").classList.contains("running-now"), true);
    assert.equal(firstTile.lastChild.textContent, "2.5h", "playtime updates in place");
  } finally {
    stub.stopTimers();
  }
});

test("event bursts collapse into a single refresh", async () => {
  const stub = await boot();
  try {
    const before = countCalls(stub, "get_data");
    stub.handlers["game-state-changed"]({ payload: { running: true, game_id: "g1", elapsed_seconds: 70 } });
    stub.handlers["game-state-changed"]({ payload: { running: true, game_id: "g1", elapsed_seconds: 71 } });
    stub.handlers["library-updated"]();
    stub.handlers["overlay-status-changed"]({ payload: { rtss_running: true, owned_running: false } });
    await nextFrames(200);
    const after = countCalls(stub, "get_data");
    assert.ok(after - before <= 2, `expected at most 2 refreshes, got ${after - before}`);
  } finally {
    stub.stopTimers();
  }
});

test("the window is only resized when the bar layout actually changes", async () => {
  const stub = await boot();
  try {
    const initial = countCalls(stub, "bar_resize");
    stub.state.session = { running: true, game_id: "g1", elapsed_seconds: 90 };
    stub.handlers["game-state-changed"]({ payload: { ...stub.state.session } });
    await nextFrames(150);
    assert.equal(countCalls(stub, "bar_resize"), initial, "unchanged layout must not resize");

    // Opening the confirm card changes the layout once.
    stub.handlers["bar-opened"]();
    await nextFrames(150);
    stub.handlers["bar-nav"]({ payload: 1 });
    stub.handlers["bar-select"]();
    await nextFrames(150);
    const afterCard = countCalls(stub, "bar_resize");
    assert.equal(afterCard, initial + 1);

    stub.handlers["bar-close"]();
    await nextFrames(150);
    assert.equal(countCalls(stub, "bar_resize"), afterCard + 1);
  } finally {
    stub.stopTimers();
  }
});

test("the status clock writes the DOM only when the visible text changes", async () => {
  const stub = await boot();
  try {
    const timer = stub.registry.get("sessionTimer");
    const time = stub.registry.get("statusTime");
    let timerWrites = 0;
    let timeWrites = 0;
    let timerText = timer.textContent;
    let timeText = time.textContent;
    Object.defineProperty(timer, "textContent", {
      get: () => timerText,
      set: (value) => {
        timerWrites += 1;
        timerText = value;
      },
    });
    Object.defineProperty(time, "textContent", {
      get: () => timeText,
      set: (value) => {
        timeWrites += 1;
        timeText = value;
      },
    });

    await nextFrames(2200);
    assert.equal(timerWrites, 0, "an unchanged timer must not be rewritten");
    assert.ok(timeWrites <= 1, `clock must not be rewritten every tick (${timeWrites})`);
    assert.equal(countCalls(stub, "get_active_session") <= 2, true, "no 1s session polling");
  } finally {
    stub.stopTimers();
  }
});

test("confirm cards open, toggle danger styling and cancel cleanly", async () => {
  const stub = await boot();
  try {
    stub.handlers["bar-opened"]();
    await nextFrames(150);
    stub.handlers["bar-nav"]({ payload: 1 });
    stub.handlers["bar-select"]();
    await nextFrames(150);

    const confirmView = stub.registry.get("confirmView");
    assert.equal(confirmView.classList.contains("hidden"), false);
    assert.equal(stub.registry.get("confirmTitle").textContent, "Switch to Hades?");
    assert.equal(stub.registry.get("confirmNoBtn").classList.contains("focused"), true);

    stub.handlers["bar-nav-y"]({ payload: -1 });
    assert.equal(stub.registry.get("confirmYesBtn").classList.contains("focused"), true);
    assert.equal(stub.registry.get("barShell").classList.contains("danger-mode"), true);

    stub.handlers["bar-close"]();
    await nextFrames(100);
    assert.equal(confirmView.classList.contains("hidden"), true);
    assert.equal(stub.registry.get("barShell").classList.contains("open"), true);
    assert.equal(tileFor(stub, "g2").classList.contains("focused"), true);
  } finally {
    stub.stopTimers();
  }
});

test("a failed hide re-opens the island instead of leaving an invisible bar", async () => {
  const stub = await boot();
  try {
    stub.handlers["bar-opened"]();
    await nextFrames(150);
    const shell = stub.registry.get("barShell");
    assert.equal(shell.classList.contains("open"), true);

    stub.state.failHide = true;
    // Await the actual recovery animation. On Windows, timer granularity can
    // make closing + reopening exceed a fixed 500 ms sleep.
    await stub.handlers["bar-close"]();
    assert.equal(shell.classList.contains("open"), true, "island must be visible after a failed hide");
    assert.equal(shell.classList.contains("closing"), false);
    assert.match(String(stub.state.lastAlert), /Could not hide the bar/);

    await stub.handlers["bar-close"]();
    assert.equal(shell.classList.contains("open"), false, "a retry must close the bar");
  } finally {
    stub.stopTimers();
  }
});

test("a null session payload leaves the overlay working", async () => {
  const stub = await boot();
  try {
    stub.handlers["bar-opened"]();
    await nextFrames(150);
    const timer = stub.registry.get("sessionTimer");
    assert.equal(timer.textContent, "00:01:05");

    stub.state.session = null;
    stub.handlers["game-state-changed"]({ payload: null });
    stub.handlers["library-updated"]();
    await nextFrames(200);

    // Nothing was clobbered, and the bar is still navigable.
    assert.equal(timer.textContent, "00:01:05");
    assert.equal(stub.registry.get("sessionTimer").classList.contains("active"), true);
    stub.handlers["bar-nav"]({ payload: 1 });
    assert.equal(tileFor(stub, "g2").classList.contains("focused"), true, "navigation must survive");

    stub.state.session = { running: false, game_id: null, game_name: null, elapsed_seconds: 0 };
    stub.handlers["library-updated"]();
    await nextFrames(200);
    // The badge pauses on the final playtime instead of counting on or
    // switching to a permanent "Idle" chip.
    assert.equal(timer.textContent, "00:01:05", "paused at the final playtime");
    assert.equal(timer.classList.contains("hidden"), false, "the pause lasts a minute");
    assert.equal(timer.classList.contains("idle"), true);
  } finally {
    stub.stopTimers();
  }
});

test("the session badge stays hidden when no session ever ran", async () => {
  const stub = await boot({ session: { running: false, game_id: null, game_name: null, elapsed_seconds: 0 } });
  try {
    stub.handlers["bar-opened"]();
    await nextFrames(150);
    const timer = stub.registry.get("sessionTimer");
    assert.equal(timer.textContent, "Idle");
    assert.equal(timer.classList.contains("hidden"), true, "no session, no badge");
  } finally {
    stub.stopTimers();
  }
});

test("per-action guards block duplicate launches without blocking other actions", async () => {
  const stub = await boot({
    session: { running: false, game_id: null, game_name: null, elapsed_seconds: 0 },
  });
  try {
    stub.state.launchPending = true;
    stub.handlers["bar-opened"]();
    await nextFrames(150);

    // Two rapid activations of the same action: only one IPC call.
    const first = stub.handlers["bar-select"]();
    const second = stub.handlers["bar-select"]();
    await second;
    assert.equal(
      countCalls(stub, "launch_game"),
      1,
      "a duplicate launch must be ignored while one is in flight"
    );

    // Unrelated actions keep working while the launch is still running.
    stub.handlers["bar-nav"]({ payload: 1 });
    stub.handlers["bar-nav"]({ payload: 1 });
    await stub.handlers["bar-select"]();
    assert.equal(
      countCalls(stub, "toggle_rtss_osd"),
      1,
      "an unrelated action must not be blocked by the in-flight launch"
    );

    stub.state.launchPending = false;
    stub.state.resolveLaunch(null);
    await first;
    await nextFrames(20);

    // The guard is released once the first launch settles.
    stub.handlers["bar-nav"]({ payload: -1 });
    stub.handlers["bar-nav"]({ payload: -1 });
    await stub.handlers["bar-select"]();
    assert.equal(
      countCalls(stub, "launch_game"),
      2,
      "the guard must clear after the in-flight launch settles"
    );
  } finally {
    stub.stopTimers();
  }
});

test("rapid OSD toggles collapse into one in-flight request", async () => {
  const stub = await boot();
  try {
    stub.state.osdTogglePending = true;
    stub.handlers["bar-opened"]();
    await nextFrames(150);

    // Walk into the actions column: right through the last game, then
    // right again so focus lands on the OSD pill.
    stub.handlers["bar-nav"]({ payload: 1 });
    stub.handlers["bar-nav"]({ payload: 1 });

    const first = stub.handlers["bar-select"]();
    const second = stub.handlers["bar-select"]();
    await second;
    assert.equal(
      countCalls(stub, "toggle_rtss_osd"),
      1,
      "a second activation while one is in flight must not start another IPC call"
    );

    stub.state.osdTogglePending = false;
    stub.state.resolveOsdToggle(false);
    await first;
    await nextFrames(20);
    assert.equal(stub.registry.get("osdLabel").textContent, "OSD: OFF");

    // Once the first toggle settles, the next activation toggles again.
    await stub.handlers["bar-select"]();
    assert.equal(countCalls(stub, "toggle_rtss_osd"), 2);
  } finally {
    stub.stopTimers();
  }
});

test("keyboard activation does not double-fire after a mouse click", async () => {
  const stub = await boot();
  try {
    const blurTarget = stub.registry.get("pillOsd");
    let blurred = false;
    blurTarget.blur = () => {
      blurred = true;
    };
    const clickHandler = stub.handlers["document:click"];
    assert.equal(typeof clickHandler, "function");
    clickHandler({ target: blurTarget });
    assert.equal(blurred, true, "clicked buttons must release DOM focus");
  } finally {
    stub.stopTimers();
  }
});
