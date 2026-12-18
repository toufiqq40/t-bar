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
    assert.equal(timer.textContent, "Idle");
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

test("a bar reopened while a launch is in flight still becomes visible", async () => {
  const stub = await boot({
    session: { running: false, game_id: null, game_name: null, elapsed_seconds: 0 },
  });
  try {
    stub.handlers["bar-opened"]();
    await nextFrames(150);

    let release;
    stub.state.launchGate = new Promise((resolve) => {
      release = resolve;
    });
    stub.handlers["bar-select"]();
    await nextFrames(20);

    // The player reopens the bar before the launch IPC has resolved.
    stub.handlers["bar-opened"]();
    await nextFrames(150);

    release();
    await nextFrames(150);
    const shell = stub.registry.get("barShell");
    assert.equal(countCalls(stub, "launch_game"), 1);
    assert.equal(
      shell.classList.contains("open"),
      true,
      "a late launch result must not cancel the reopened bar"
    );
  } finally {
    stub.stopTimers();
  }
});

test("force kill clears the confirm card instead of leaving the old title", async () => {
  const stub = await boot();
  try {
    stub.handlers["bar-opened"]();
    await nextFrames(150);
    // Right leaves the games for the actions; actions are a vertical column.
    stub.handlers["bar-nav"]({ payload: 1 });
    stub.handlers["bar-nav"]({ payload: 1 });
    stub.handlers["bar-nav-y"]({ payload: 1 });
    stub.handlers["bar-nav-y"]({ payload: 1 });
    stub.handlers["bar-select"]();
    await nextFrames(40);

    const title = stub.registry.get("confirmTitle");
    assert.match(title.textContent, /Elden Ring/);

    stub.handlers["bar-nav-y"]({ payload: -1 });
    await nextFrames(20);
    stub.handlers["bar-select"]();
    await nextFrames(200);

    assert.equal(countCalls(stub, "force_kill_game"), 1);
    assert.equal(stub.state.session.running, false);
    assert.equal(title.textContent, "", "the killed game's name must not linger");
  } finally {
    stub.stopTimers();
  }
});
