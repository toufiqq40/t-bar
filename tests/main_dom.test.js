import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import vm from "node:vm";
import { El, nextFrames } from "./dom_stub.js";
import * as utils from "../src/utils.js";

// Separate VM per test: exercise the real launcher event handlers, not copies
// of its state-management logic. No production exports are needed for testing.
const launcherSource = fs.readFileSync(new URL("../src/main.js", import.meta.url), "utf8");

async function boot(source = launcherSource, options = {}) {
  // Git may check out CRLF on Windows. Remove the import for the classic-script
  // VM regardless of checkout line endings; utils are supplied by the context.
  source = source.replace(/^import .*;\r?\n/, "");
  const nodes = new Map();
  const handlers = {};
  const calls = [];
  const alerts = [];
  const state = {
    data: {
      games: [{ id: "g1", name: "Game", exe_path: "C:/old.exe", args: "--old",
        working_dir: "C:/old", tracked_exe_path: "", logo_path: "C:/icon.png", playtime_seconds: 3600 }],
      settings: { ui_volume: 0.6, rtss_path: "", afterburner_path: "" },
    },
    selection: "C:/tools/RTSS.exe",
    extractIcon: async () => "C:/new-icon.png",
  };
  class Input extends El {
    constructor(tag) {
      super(tag);
      this.value = "";
      this.checked = false;
      this.handlers = {};
    }
    addEventListener(type, fn) { this.handlers[type] = fn; }
  }
  function get(id) {
    if (!nodes.has(id)) nodes.set(id, new Input("input"));
    return nodes.get(id);
  }
  get("gameModal").classList.add("hidden");
  const context = vm.createContext({
    ...utils, console, setTimeout, clearTimeout,
    alert: (message) => alerts.push(String(message)),
    confirm: options.confirm || (() => true),
    document: { getElementById: get, querySelectorAll: () => [], createElement: (tag) => new Input(tag) },
    window: { __TAURI__: {
      core: {
        convertFileSrc: (path) => path,
        invoke: async (command, args) => {
          calls.push([command, structuredClone(args)]);
          switch (command) {
            case "get_data": return structuredClone(state.data);
            case "get_active_session": return { running: false };
            case "extract_exe_icon": return state.extractIcon();
            case "remove_game": {
              const index = state.data.games.findIndex((item) => item.id === args.gameId);
              if (index >= 0) state.data.games.splice(index, 1);
              return structuredClone(state.data);
            }
            case "add_or_update_game": {
              const game = structuredClone(args.game);
              const index = state.data.games.findIndex((item) => item.id === game.id);
              if (index < 0) state.data.games.push(game);
              else {
                if (!args.playtimeEdited) game.playtime_seconds = state.data.games[index].playtime_seconds;
                state.data.games[index] = game;
              }
              return structuredClone(state.data);
            }
            default: throw new Error(`Unexpected command: ${command}`);
          }
        },
      },
      event: { listen: (name, fn) => { handlers[name] = fn; } },
      dialog: { open: async () => state.selection },
    } },
  });
  vm.runInContext(source, context, { filename: "main.js" });
  await nextFrames(0);
  return {
    get, calls, state, alerts,
    card: () => get("gamesGrid").children[0],
    edit: () => get("gamesGrid").children[0].children[1].children[1].handlers.click(),
    reload: async () => { handlers["library-updated"](); await nextFrames(70); },
    save: () => get("saveGameBtn").handlers.click(),
    remove: () => get("gamesGrid").children[0].children[1].children[2].handlers.click(),
  };
}

for (const [name, newline] of [["LF", "\n"], ["CRLF", "\r\n"]]) {
  test(`launcher VM boots with ${name} checkout line endings`, async () => {
    const app = await boot(launcherSource.replace(/\r?\n/g, newline));
    assert.equal(app.alerts.length, 0);
    app.edit();
    assert.equal(app.get("gameName").value, "Game");
  });
}

test("reused cards edit the latest executable, arguments, directory and tracking path", async () => {
  const app = await boot();
  const card = app.card();
  Object.assign(app.state.data.games[0], {
    exe_path: "C:/new.exe", args: "--new", working_dir: "C:/new", tracked_exe_path: "C:/actual.exe",
  });
  await app.reload();
  assert.equal(app.card(), card, "metadata-only updates may still reuse cards");
  app.edit();
  assert.equal(app.get("gameExe").value, "C:/new.exe");
  assert.equal(app.get("gameArgs").value, "--new");
  assert.equal(app.get("gameWorkDir").value, "C:/new");
  assert.equal(app.get("gameTrackedExe").value, "C:/actual.exe");
  await app.save();
  assert.equal(app.state.data.games[0].exe_path, "C:/new.exe");
  assert.equal(app.state.data.games[0].tracked_exe_path, "C:/actual.exe");
});

for (const [button, field] of [["browseRtssBtn", "setRtss"], ["browseAfterburnerBtn", "setAfterburner"]]) {
  test(`${button} preserves the selection across a background refresh`, async () => {
    const app = await boot();
    await app.get(button).handlers.click();
    await app.reload();
    assert.equal(app.get(field).value, app.state.selection);
  });
}

test("saving untouched playtime preserves a session finalized while the modal was open", async () => {
  const app = await boot();
  app.edit();
  app.state.data.games[0].playtime_seconds += 600;
  await app.reload();
  app.get("gameName").value = "Renamed";
  await app.save();
  const [, args] = app.calls.find(([command]) => command === "add_or_update_game");
  assert.equal(args.playtimeEdited, false);
  assert.equal(app.state.data.games[0].playtime_seconds, 4200);
  assert.equal(app.state.data.games[0].name, "Renamed");
});

test("an explicit playtime edit, including resetting to zero, is sent as intentional", async () => {
  const app = await boot();
  app.edit();
  app.get("gamePlaytimeHours").value = "0";
  await app.save();
  const [, args] = app.calls.find(([command]) => command === "add_or_update_game");
  assert.equal(args.playtimeEdited, true);
  assert.equal(app.state.data.games[0].playtime_seconds, 0);
});

test("canceling during icon extraction cannot save values from a different modal", async () => {
  const app = await boot();
  let resolveIcon;
  app.state.extractIcon = () => new Promise((resolve) => { resolveIcon = resolve; });
  app.edit();
  app.get("gameLogo").value = "";
  const save = app.save();
  app.get("cancelModalBtn").handlers.click();
  app.get("addGameBtn").handlers.click();
  app.get("gameName").value = "Different game";
  resolveIcon("C:/icon.png");
  await save;
  assert.equal(app.calls.some(([command]) => command === "add_or_update_game"), false);
  assert.equal(app.get("gameModal").classList.contains("hidden"), false);
  assert.equal(app.get("gameName").value, "Different game");
  assert.equal(app.get("saveGameBtn").disabled, false);
});

// A native file dialog can outlive the modal that opened it. Completing it
// after cancel + reopen must not write into the newly opened form.
test("a Browse Executable dialog left open cannot write into a reopened modal", async () => {
  const app = await boot();
  let resolvePicker;
  app.state.selection = new Promise((resolve) => { resolvePicker = resolve; });

  app.get("addGameBtn").handlers.click();
  const browse = app.get("browseExeBtn").handlers.click();
  app.get("cancelModalBtn").handlers.click();
  app.edit();

  resolvePicker("C:/stale.exe");
  await browse;

  assert.equal(app.get("gameExe").value, "C:/old.exe");
  assert.equal(app.get("gameName").value, "Game");
  assert.equal(app.get("gameLogo").value, "C:/icon.png");
});

// The executable picker awaits icon extraction after the dialog closes, so
// that second yield needs its own generation check.
test("icon extraction finishing after a modal switch cannot overwrite the new form", async () => {
  const app = await boot();
  let resolvePicker;
  let resolveIcon;
  app.state.selection = new Promise((resolve) => { resolvePicker = resolve; });
  app.state.extractIcon = () => new Promise((resolve) => { resolveIcon = resolve; });

  app.get("addGameBtn").handlers.click();
  const browse = app.get("browseExeBtn").handlers.click();

  resolvePicker("C:/game.exe");
  for (let i = 0; i < 50 && !resolveIcon; i += 1) await nextFrames(0);
  assert.ok(resolveIcon, "icon extraction should have started");

  app.get("cancelModalBtn").handlers.click();
  app.edit();
  resolveIcon("C:/stale-icon.png");
  await browse;

  assert.equal(app.get("gameLogo").value, "C:/icon.png");
});

test("a Browse Logo dialog left open cannot write into a reopened modal", async () => {
  const app = await boot();
  let resolvePicker;
  app.state.selection = new Promise((resolve) => { resolvePicker = resolve; });

  app.get("addGameBtn").handlers.click();
  const browse = app.get("browseLogoBtn").handlers.click();
  app.get("cancelModalBtn").handlers.click();
  app.edit();

  resolvePicker("C:/stale-logo.png");
  await browse;

  assert.equal(app.get("gameLogo").value, "C:/icon.png");
});

// The generation guard must only reject stale dialogs, not the normal flow.
test("browse executable fills the empty form and extracts its icon", async () => {
  const app = await boot();
  app.get("addGameBtn").handlers.click();
  await app.get("browseExeBtn").handlers.click();
  assert.equal(app.get("gameExe").value, "C:/tools/RTSS.exe");
  assert.equal(app.get("gameName").value, "RTSS");
  assert.equal(app.get("gameLogo").value, "C:/new-icon.png");
});

test("a Browse Tracked Executable dialog left open cannot write into a reopened modal", async () => {
  const app = await boot();
  let resolvePicker;
  app.state.selection = new Promise((resolve) => { resolvePicker = resolve; });

  app.state.data.games[0].tracked_exe_path = "C:/actual.exe";
  await app.reload();
  app.get("addGameBtn").handlers.click();
  const browse = app.get("browseTrackedExeBtn").handlers.click();
  app.get("cancelModalBtn").handlers.click();
  app.edit();

  resolvePicker("C:/stale-actual.exe");
  await browse;

  assert.equal(app.get("gameTrackedExe").value, "C:/actual.exe");
});

// A rejected dialog.open() must surface as a reported error, not escape the
// async click handler as an unhandled promise rejection.
for (const button of ["browseRtssBtn", "browseAfterburnerBtn"]) {
  test(`${button} reports a rejected dialog instead of leaking it`, async () => {
    const app = await boot();
    app.state.selection = Promise.reject(new Error("dialog failed"));
    await app.get(button).handlers.click();
    assert.equal(app.alerts.length, 1);
    assert.match(app.alerts[0], /dialog failed/);
  });
}

for (const button of ["browseExeBtn", "browseLogoBtn", "browseTrackedExeBtn"]) {
  test(`${button} reports a rejected dialog instead of leaking it`, async () => {
    const app = await boot();
    app.state.selection = Promise.reject(new Error("dialog failed"));
    app.get("addGameBtn").handlers.click();
    await app.get(button).handlers.click();
    assert.equal(app.alerts.length, 1);
    assert.match(app.alerts[0], /dialog failed/);
  });
}

// The error itself is gated like the write: a dialog that fails after its
// modal closed must not alert over the next modal.
test("a rejected dialog after its modal closed stays silent", async () => {
  const app = await boot();
  let rejectPicker;
  app.state.selection = new Promise((_, reject) => { rejectPicker = reject; });

  app.get("addGameBtn").handlers.click();
  const browse = app.get("browseTrackedExeBtn").handlers.click();
  app.get("cancelModalBtn").handlers.click();
  rejectPicker(new Error("dialog failed"));
  await browse;

  assert.equal(app.alerts.length, 0);
});

// The dialog plugin's confirm returns a Promise, and a Promise is always
// truthy — the un-awaited call deleted the game even on Cancel.
test("canceling the remove dialog keeps the game (async confirm)", async () => {
  const app = await boot(launcherSource, { confirm: async () => false });
  await app.remove();
  assert.equal(
    app.calls.some(([command]) => command === "remove_game"),
    false,
    "a cancelled dialog must not call remove_game"
  );
  assert.equal(app.state.data.games.length, 1);
});

test("confirming the remove dialog removes the game (async confirm)", async () => {
  const app = await boot(launcherSource, { confirm: () => Promise.resolve(true) });
  await app.remove();
  assert.equal(app.calls.some(([command]) => command === "remove_game"), true);
  assert.equal(app.state.data.games.length, 0);
});
