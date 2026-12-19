import {
  islandBorderRadius,
  islandContentOpacity,
  islandDuration,
  islandScale,
  sampleIsland,
} from "./bar_animation.js";
import { barNavigationTarget, barZoneItems } from "./bar_navigation.js";
import { formatHours, formatTimerHMS, sessionBadgeVisible } from "./utils.js";

const { invoke, convertFileSrc } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const shell = document.getElementById("barShell");
const islandSurface = document.querySelector(".bar-surface");
const normalView = document.getElementById("normalView");
const confirmView = document.getElementById("confirmView");
// Cached once: getElementById in a 1s tick is pure waste.
const statusDateEl = document.getElementById("statusDate");
const statusTimeEl = document.getElementById("statusTime");
const sessionTimerEl = document.getElementById("sessionTimer");
const gamesStripEl = document.getElementById("gamesStrip");
const actionsStripEl = document.getElementById("actionsStrip");
const pillOsdEl = document.getElementById("pillOsd");
const pillExitToolsEl = document.getElementById("pillExitTools");
const pillKillEl = document.getElementById("pillKill");
const osdDotEl = document.getElementById("osdDot");
const osdLabelEl = document.getElementById("osdLabel");

let appData = {
  games: [],
  settings: {
    use_24h_clock: false,
    ui_volume: 0.6,
    ui_muted: false,
  },
};

const IDLE_SESSION = { running: false, game_id: null, game_name: null, elapsed_seconds: 0 };
let activeSession = { ...IDLE_SESSION };
// When the running session ended; drives the badge's one-minute pause.
// Set once at the first idle after a run and never reset by late or
// repeated payloads — only a new session start clears it.
let sessionEndedAt = null;
// Playtime frozen at the moment the session ended: the paused badge.
let sessionFrozenElapsed = 0;
let overlayStatus = { rtss_running: false, owned_running: false };
let osdOn = true;
const inFlightActions = new Set();
let refreshGeneration = 0;
let statusGeneration = 0;
let statusPollInFlight = false;

// null | { mode: "kill" } | { mode: "switch", targetGameId, targetGameName }
let confirmState = null;

let focusZone = "games";
let focusIndex = 0;
const zoneFocusIndices = { games: 0, actions: 0 };
let confirmReturnFocus = null;
let navItems = [];
let cachedGameItems = [];
let cachedActionItems = [];
let lastFocusedEl = null;
let statusTimerId = null;
let audioCtx = null;
let audioIdleTimerId = null;
let isClosing = false;
let barOpenGeneration = 0;
// Last-rendered status strings: skip Intl formatting + DOM writes when unchanged.
let lastStatusDate = null;
let lastStatusTime = null;
let lastSessionTimer = null;
// Last bar_resize params: skip the IPC + window move when nothing changed.
let lastBarSizeKey = null;
// Refresh coalescing: one in-flight refresh + one queued follow-up.
let refreshInFlight = false;
let refreshQueued = false;
let refreshTimerId = null;
let islandMetrics = islandScale(520, 196);
let islandProgress = 0;
let islandFrameId = null;
let islandAnimationVersion = 0;
let islandCancel = null;

// A malformed or missing payload must never poison the overlay: everything
// downstream reads `activeSession.running` on every tick.
function keepSession(next) {
  if (next && typeof next === "object") {
    // A different game appearing is a new session: drop any paused badge.
    if (next.running && next.game_id !== activeSession.game_id) {
      sessionEndedAt = null;
    }
    // Pause exactly once, on the first idle of the run: later flips (stale
    // refreshes racing the exit event) must not restart the one-minute clock.
    if (activeSession.running && !next.running && sessionEndedAt === null) {
      sessionEndedAt = Date.now();
      sessionFrozenElapsed = activeSession.elapsed_seconds;
    }
    activeSession = next;
  }
  return activeSession;
}

let lastAlertMessage = null;
let lastAlertAt = 0;

function reportError(err) {
  console.error(err);
  // Collapse a burst of identical failures into one dialog so a repeated
  // controller action cannot stack modals on top of the overlay.
  const message = String(err);
  const now = Date.now();
  if (message === lastAlertMessage && now - lastAlertAt < 3000) return;
  lastAlertMessage = message;
  lastAlertAt = now;
  alert(err);
}

// Background refresh/size failures must never block the overlay with alert().
function reportBackgroundError(err) {
  console.error(err);
}

function playCue(type) {
  const s = appData.settings || {};
  if (s.ui_muted) return;
  const vol = Math.max(0, Math.min(1, s.ui_volume ?? 0.6));
  if (vol <= 0.001) return;

  try {
    if (!audioCtx) audioCtx = new (window.AudioContext || window.webkitAudioContext)();
    if (audioCtx.state === "suspended") {
      audioCtx.resume().catch((err) => console.warn("Could not resume navigation audio.", err));
    }

    // Let the audio thread sleep between cues instead of staying awake forever.
    if (audioIdleTimerId !== null) {
      clearTimeout(audioIdleTimerId);
      audioIdleTimerId = null;
    }

    const now = audioCtx.currentTime;
    const osc = audioCtx.createOscillator();
    const gain = audioCtx.createGain();
    osc.connect(gain);
    gain.connect(audioCtx.destination);
    osc.onended = () => {
      osc.disconnect();
      gain.disconnect();
    };

    if (type === "open") {
      osc.type = "sine";
      osc.frequency.setValueAtTime(320, now);
      osc.frequency.exponentialRampToValueAtTime(640, now + 0.13);
      gain.gain.setValueAtTime(0.001, now);
      gain.gain.linearRampToValueAtTime(vol * 0.15, now + 0.02);
      gain.gain.exponentialRampToValueAtTime(0.001, now + 0.21);
      osc.start(now);
      osc.stop(now + 0.22);
    } else if (type === "close") {
      osc.type = "sine";
      osc.frequency.setValueAtTime(520, now);
      osc.frequency.exponentialRampToValueAtTime(240, now + 0.11);
      gain.gain.setValueAtTime(vol * 0.12, now);
      gain.gain.exponentialRampToValueAtTime(0.001, now + 0.13);
      osc.start(now);
      osc.stop(now + 0.14);
    } else if (type === "move") {
      osc.type = "triangle";
      osc.frequency.setValueAtTime(760, now);
      osc.frequency.exponentialRampToValueAtTime(920, now + 0.032);
      gain.gain.setValueAtTime(vol * 0.075, now);
      gain.gain.exponentialRampToValueAtTime(0.001, now + 0.045);
      osc.start(now);
      osc.stop(now + 0.05);
    } else if (type === "select") {
      osc.type = "sine";
      osc.frequency.setValueAtTime(520, now);
      osc.frequency.exponentialRampToValueAtTime(880, now + 0.085);
      gain.gain.setValueAtTime(vol * 0.14, now);
      gain.gain.exponentialRampToValueAtTime(0.001, now + 0.14);
      osc.start(now);
      osc.stop(now + 0.15);
    } else if (type === "kill") {
      osc.type = "sawtooth";
      osc.frequency.setValueAtTime(220, now);
      osc.frequency.exponentialRampToValueAtTime(90, now + 0.17);
      gain.gain.setValueAtTime(vol * 0.12, now);
      gain.gain.exponentialRampToValueAtTime(0.001, now + 0.21);
      osc.start(now);
      osc.stop(now + 0.22);
    }
    audioIdleTimerId = setTimeout(() => {
      audioIdleTimerId = null;
      if (audioCtx && audioCtx.state === "running") {
        audioCtx.suspend().catch(() => {});
      }
    }, 600);
  } catch (_) {
    // Sound is optional and must never interfere with controller or mouse navigation.
  }
}

function getSortedRecentGames() {
  const list = [...(appData.games || [])];
  list.sort((a, b) => {
    const aRun = activeSession.running && activeSession.game_id === a.id ? 1 : 0;
    const bRun = activeSession.running && activeSession.game_id === b.id ? 1 : 0;
    if (aRun !== bRun) return bRun - aRun;
    const lpDiff = (b.last_played || 0) - (a.last_played || 0);
    if (lpDiff !== 0) return lpDiff;
    return (b.playtime_seconds || 0) - (a.playtime_seconds || 0);
  });
  return list;
}

function renderIsland(progress) {
  islandProgress = Math.max(0, Math.min(1, progress));
  const scaleX = islandMetrics.x + (1 - islandMetrics.x) * islandProgress;
  const scaleY = islandMetrics.y + (1 - islandMetrics.y) * islandProgress;
  islandSurface.style.transform = `scale(${scaleX.toFixed(5)}, ${scaleY.toFixed(5)})`;
  islandSurface.style.borderRadius = islandBorderRadius(islandProgress);
  shell.style.setProperty("--island-content-opacity", islandContentOpacity(islandProgress).toFixed(3));
}

function stopIslandAnimation() {
  islandAnimationVersion += 1;
  if (islandFrameId !== null) {
    cancelAnimationFrame(islandFrameId);
    islandFrameId = null;
  }
  if (islandCancel) {
    const cancel = islandCancel;
    islandCancel = null;
    cancel();
  }
}

function syncIslandMetrics() {
  islandMetrics = islandScale(islandSurface.offsetWidth, islandSurface.offsetHeight);
  renderIsland(islandProgress);
}

function resetIsland() {
  stopIslandAnimation();
  renderIsland(0);
}

function prefersReducedMotion() {
  return window.matchMedia?.("(prefers-reduced-motion: reduce)")?.matches ?? false;
}

function animateIsland(target) {
  stopIslandAnimation();
  const from = islandProgress;
  if (prefersReducedMotion() || from === target) {
    renderIsland(target);
    return Promise.resolve(true);
  }

  const version = islandAnimationVersion;
  const duration = islandDuration(from, target);
  const startedAt = performance.now();
  shell.classList.add("island-animating");

  return new Promise((resolve) => {
    let settled = false;
    const finish = (completed) => {
      if (settled) return;
      settled = true;
      if (islandCancel === cancel) islandCancel = null;
      shell.classList.remove("island-animating");
      resolve(completed);
    };
    const cancel = () => finish(false);
    islandCancel = cancel;

    const frame = (now) => {
      if (version !== islandAnimationVersion) {
        finish(false);
        return;
      }
      const sample = sampleIsland(from, target, now - startedAt, duration);
      renderIsland(sample.progress);
      if (sample.done) {
        islandFrameId = null;
        finish(true);
      } else {
        islandFrameId = requestAnimationFrame(frame);
      }
    };
    islandFrameId = requestAnimationFrame(frame);
  });
}

function syncBarSize() {
  const count = (appData.games || []).length;
  const showOsd = !!overlayStatus.rtss_running;
  const showExitTools = !!overlayStatus.owned_running;
  const showKill = !!activeSession.running;
  const modalOpen = !!confirmState;
  const key = `${count}|${showOsd}|${showExitTools}|${showKill}|${modalOpen}`;
  if (key === lastBarSizeKey) return;
  lastBarSizeKey = key;
  invoke("bar_resize", {
    gameCount: count,
    showOsd,
    showExitTools,
    showKill,
    modalOpen,
  }).catch((err) => {
    lastBarSizeKey = null;
    reportBackgroundError(err);
  });
}

function updateStatusStrip() {
  const now = new Date();
  // The clock only shows HH:MM, so the expensive Intl formatting runs at most
  // once per minute instead of once per second.
  const use24h = !!appData.settings?.use_24h_clock;
  const minuteKey = `${now.getFullYear()}-${now.getMonth()}-${now.getDate()}-${now.getHours()}-${now.getMinutes()}-${use24h}`;
  if (minuteKey !== lastStatusTime) {
    lastStatusTime = minuteKey;
    const dateText = now.toLocaleDateString(undefined, {
      weekday: "short",
      month: "short",
      day: "numeric",
    });
    if (dateText !== lastStatusDate) {
      lastStatusDate = dateText;
      statusDateEl.textContent = dateText;
    }
    statusTimeEl.textContent = now.toLocaleTimeString(undefined, {
      hour: "numeric",
      minute: "2-digit",
      hour12: !use24h,
    });
  }

  // Paused sessions show the frozen final playtime — never a live count
  // and never a permanent "Idle" chip.
  const paused = sessionEndedAt !== null;
  const timerText = paused
    ? formatTimerHMS(sessionFrozenElapsed)
    : activeSession.running
      ? formatTimerHMS(activeSession.elapsed_seconds)
      : "Idle";
  if (timerText !== lastSessionTimer) {
    lastSessionTimer = timerText;
    sessionTimerEl.textContent = timerText;
  }
  const sessionOver = paused || !activeSession.running;
  sessionTimerEl.classList.toggle("active", !sessionOver);
  sessionTimerEl.classList.toggle("idle", sessionOver);
  // The badge vanishes one minute after the pause began.
  sessionTimerEl.classList.toggle(
    "hidden",
    !sessionBadgeVisible(activeSession.running, sessionEndedAt, Date.now()),
  );
}

function updateActionPills() {
  const showOsd = !!overlayStatus.rtss_running;
  const showExitTools = !!overlayStatus.owned_running;
  const showKill = !!activeSession.running;

  osdDotEl.className = `pill-dot ${osdOn ? "on" : "off"}`;
  osdLabelEl.textContent = osdOn ? "OSD: ON" : "OSD: OFF";
  pillOsdEl.classList.toggle("hidden", !showOsd);
  pillExitToolsEl.classList.toggle("hidden", !showExitTools);
  pillKillEl.classList.toggle("hidden", !showKill);
  actionsStripEl.classList.toggle("hidden", !(showOsd || showExitTools || showKill));
}

// Tiles are reused by game id across refreshes: no DOM rebuild, no image
// reload, no layout thrash when only playtime or the running flag changed.
const tileByGameId = new Map();

function buildTile(game) {
  const tile = document.createElement("button");
  tile.className = "game-tile nav-item";
  tile.dataset.action = "launch";
  tile.dataset.gameId = game.id;

  const logoBox = document.createElement("div");
  logoBox.className = "logo-box";

  const pt = document.createElement("div");
  pt.className = "playtime";

  tile.appendChild(logoBox);
  tile.appendChild(pt);
  tile.addEventListener("click", () => activateItem(tile));
  return tile;
}

function syncTile(tile, game) {
  if (tile.dataset.gameName !== game.name) {
    tile.dataset.gameName = game.name;
    tile.title = game.name;
  }

  const runningNow = activeSession.running && activeSession.game_id === game.id;
  if (tile.classList.contains("running-now") !== runningNow) {
    tile.classList.toggle("running-now", runningNow);
  }

  const logoBox = tile.firstChild;
  const logoPath = game.logo_path || "";
  if (tile.dataset.logoPath !== logoPath) {
    tile.dataset.logoPath = logoPath;
    logoBox.textContent = "";
    if (logoPath.trim() !== "") {
      const img = document.createElement("img");
      img.src = convertFileSrc(logoPath);
      img.alt = game.name;
      img.onerror = () => {
        logoBox.textContent = (game.name || "G").trim().charAt(0).toUpperCase();
      };
      logoBox.appendChild(img);
    } else {
      logoBox.textContent = (game.name || "G").trim().charAt(0).toUpperCase();
    }
  }

  const pt = tile.lastChild;
  const hoursText = formatHours(game.playtime_seconds);
  if (pt.textContent !== hoursText) pt.textContent = hoursText;
}

function renderGames() {
  const strip = gamesStripEl;
  const recentGames = getSortedRecentGames();

  if (recentGames.length === 0) {
    for (const tile of tileByGameId.values()) tile.remove();
    tileByGameId.clear();
    if (!strip.querySelector(".empty-games")) {
      const empty = document.createElement("div");
      empty.className = "empty-games";
      empty.textContent = "No games yet";
      strip.appendChild(empty);
    }
    return;
  }

  strip.querySelector(".empty-games")?.remove();

  const seen = new Set();
  for (const game of recentGames) {
    seen.add(game.id);
    let tile = tileByGameId.get(game.id);
    if (!tile) {
      tile = buildTile(game);
      tileByGameId.set(game.id, tile);
    }
    syncTile(tile, game);
    // appendChild moves an existing node into place without recreating it.
    strip.appendChild(tile);
  }
  for (const [id, tile] of tileByGameId) {
    if (!seen.has(id)) {
      tile.remove();
      tileByGameId.delete(id);
    }
  }
}

function showConfirmCard(stateObj) {
  confirmReturnFocus = { zone: focusZone, index: focusIndex };
  confirmState = stateObj;
  const titleEl = document.getElementById("confirmTitle");
  const subEl = document.getElementById("confirmSub");
  const yesBtn = document.getElementById("confirmYesBtn");

  if (stateObj.mode === "kill") {
    titleEl.textContent = `Quit ${activeSession.game_name || "Game"}?`;
    subEl.textContent = "Closes the game immediately and saves playtime.";
    yesBtn.textContent = "Force Kill";
  } else {
    titleEl.textContent = `Switch to ${stateObj.targetGameName}?`;
    subEl.textContent = `Exit ${activeSession.game_name || "current game"} first.`;
    yesBtn.textContent = "Exit & Switch";
  }

  normalView.classList.add("hidden");
  confirmView.classList.remove("hidden");
  // Force Kill warning colors are selection-driven; switch keeps its existing style.
  shell.classList.toggle("danger-mode", stateObj.mode !== "kill");
  syncBarSize();
  // Default focus safely on Cancel (index 1) before the first focus render.
  focusIndex = 1;
  rebuildNav();
}

function closeConfirmCard() {
  confirmState = null;
  if (confirmReturnFocus) {
    focusZone = confirmReturnFocus.zone;
    focusIndex = confirmReturnFocus.index;
    zoneFocusIndices[focusZone] = focusIndex;
    confirmReturnFocus = null;
  }
  confirmView.classList.add("hidden");
  normalView.classList.remove("hidden");
  shell.classList.remove("danger-mode");
  syncBarSize();
  rebuildNav();
}

function gameNavItems() {
  return cachedGameItems;
}

function actionNavItems() {
  return cachedActionItems;
}

// Refresh the cached item lists. Only called when games/actions/confirm
// change, never on a navigation tick.
function syncNavCache() {
  cachedGameItems = Array.from(gamesStripEl.querySelectorAll(".game-tile.nav-item"));
  cachedActionItems = Array.from(actionsStripEl.querySelectorAll(".nav-item")).filter(
    (el) => !el.classList.contains("hidden")
  );
}

function rebuildNav() {
  syncNavCache();
  if (confirmState) {
    navItems = Array.from(document.querySelectorAll(".confirm-nav"));
  } else {
    const games = cachedGameItems;
    const actions = cachedActionItems;
    if (focusZone === "games" && games.length === 0 && actions.length > 0) {
      focusZone = "actions";
    } else if (focusZone === "actions" && actions.length === 0 && games.length > 0) {
      focusZone = "games";
    }
    navItems = barZoneItems(focusZone, games, actions);
    focusIndex = zoneFocusIndices[focusZone] ?? focusIndex;
  }
  if (navItems.length === 0) {
    focusIndex = 0;
    applyFocusVisual();
    return;
  }
  focusIndex = Math.max(0, Math.min(focusIndex, navItems.length - 1));
  applyFocusVisual();
}

function applyFocusVisual() {
  if (lastFocusedEl && lastFocusedEl !== navItems[focusIndex]) {
    lastFocusedEl.classList.remove("focused");
  }
  if (!confirmState && (focusZone === "games" || focusZone === "actions")) {
    zoneFocusIndices[focusZone] = focusIndex;
  }
  const current = navItems[focusIndex];
  lastFocusedEl = current || null;
  if (current) {
    current.classList.add("focused");
    // Do not compete with the island transform with a second scroll animation.
    // Skip the scroll entirely when the tile is already fully visible.
    if (current.classList.contains("game-tile")) {
      const stripRect = gamesStripEl.getBoundingClientRect();
      const rect = current.getBoundingClientRect();
      if (rect.left < stripRect.left || rect.right > stripRect.right) {
        current.scrollIntoView({ behavior: "auto", inline: "center", block: "nearest" });
      }
    }
  }
  if (confirmState?.mode === "kill") {
    shell.classList.toggle("danger-mode", current?.dataset.action === "confirm-yes");
  }
}

function moveConfirmFocus(delta) {
  const step = Math.sign(delta) || 0;
  if (step === 0 || navItems.length < 2) return;
  const next = (focusIndex + step + navItems.length) % navItems.length;
  if (next === focusIndex) return;
  focusIndex = next;
  applyFocusVisual();
  playCue("move");
}

function navigateBar(direction, delta) {
  if (confirmState) {
    if (direction === "vertical") moveConfirmFocus(delta);
    return;
  }

  const games = gameNavItems();
  const actions = actionNavItems();
  const target = barNavigationTarget({
    zone: focusZone,
    index: focusIndex,
    direction,
    delta,
    gameCount: games.length,
    actionCount: actions.length,
    preferredGameIndex: zoneFocusIndices.games,
    preferredActionIndex: zoneFocusIndices.actions,
  });
  if (target.zone === focusZone && target.index === focusIndex) return;
  focusZone = target.zone;
  focusIndex = target.index;
  zoneFocusIndices[focusZone] = focusIndex;
  navItems = barZoneItems(focusZone, games, actions);
  applyFocusVisual();
  playCue("move");
}

function focusElement(el) {
  if (confirmState) {
    const index = navItems.indexOf(el);
    if (index >= 0) {
      focusIndex = index;
      applyFocusVisual();
    }
    return;
  }

  const zone = el.classList.contains("game-tile")
    ? "games"
    : el.closest("#actionsStrip")
      ? "actions"
      : null;
  if (!zone) return;
  focusZone = zone;
  rebuildNav();
  const index = navItems.indexOf(el);
  if (index >= 0) {
    focusIndex = index;
    applyFocusVisual();
  }
}

async function activateItem(el) {
  if (!el) return;
  focusElement(el);
  const action = el.dataset.action;

  // Per-action in-flight guard: a rapid repeat of the same action is
  // ignored while one is still running, but navigation and unrelated
  // actions keep working. Cleared in finally so a failed operation
  // releases it too.
  if (action && inFlightActions.has(action)) return;
  if (action) inFlightActions.add(action);

  try {
    if (action === "launch") {
      const clickedId = el.dataset.gameId;
      const clickedName = el.dataset.gameName || "Game";
      if (activeSession.running && activeSession.game_id === clickedId) {
        await closeBar();
        return;
      }
      if (activeSession.running && activeSession.game_id !== clickedId) {
        playCue("select");
        showConfirmCard({ mode: "switch", targetGameId: clickedId, targetGameName: clickedName });
        return;
      }

      playCue("select");
      try {
        sessionEndedAt = null;
        keepSession(await invoke("launch_game", { gameId: clickedId }));
        stopStatusClock();
        barOpenGeneration += 1;
        isClosing = false;
        resetIsland();
        shell.classList.remove("open", "closing", "danger-mode");
      } catch (err) {
        reportError(err);
      }
    } else if (action === "osd") {
      playCue("select");
      try {
        osdOn = await invoke("toggle_rtss_osd");
        updateActionPills();
      } catch (err) {
        reportError(err);
      }
    } else if (action === "exit-tools") {
      playCue("kill");
      try {
        const nextStatus = await invoke("exit_overlay_tools");
        if (nextStatus) overlayStatus = nextStatus;
        updateActionPills();
        syncBarSize();
        rebuildNav();
      } catch (err) {
        reportError(err);
      }
    } else if (action === "kill") {
      playCue("select");
      showConfirmCard({ mode: "kill" });
    } else if (action === "confirm-no") {
      playCue("move");
      closeConfirmCard();
    } else if (action === "confirm-yes") {
      const stateObj = confirmState;
      playCue("kill");
      closeConfirmCard();
      if (!stateObj) return;

      if (stateObj.mode === "kill") {
        try {
          // Force Kill ends the run too: restart the one-minute pause.
          sessionEndedAt = null;
          keepSession(await invoke("force_kill_game"));
        } catch (err) {
          reportError(err);
        }
        await refreshAll();
      } else if (stateObj.mode === "switch") {
        try {
          sessionEndedAt = null;
          keepSession(await invoke("switch_game", { gameId: stateObj.targetGameId }));
          stopStatusClock();
          barOpenGeneration += 1;
          isClosing = false;
          resetIsland();
          shell.classList.remove("open", "closing", "danger-mode");
        } catch (err) {
          reportError(err);
        }
      }
    }
  } finally {
    if (action) inFlightActions.delete(action);
  }
}

async function refreshAll() {
  if (refreshInFlight) {
    refreshQueued = true;
    return;
  }
  refreshInFlight = true;
  const generation = ++refreshGeneration;
  let fetched = false;
  try {
    const [data, session, overlay, osdState] = await Promise.all([
      invoke("get_data"),
      invoke("get_active_session"),
      invoke("get_overlay_status").catch((err) => {
        reportBackgroundError(err);
        return overlayStatus;
      }),
      invoke("get_osd_state"),
    ]);
    if (generation === refreshGeneration) {
      // Ignore a failed/empty payload instead of storing it.
      if (data && Array.isArray(data.games)) appData = data;
      if (overlay && typeof overlay === "object") overlayStatus = overlay;
      if (typeof osdState === "boolean") osdOn = osdState;
      keepSession(session);
      fetched = true;
    }
  } catch (err) {
    reportBackgroundError(err);
  } finally {
    refreshInFlight = false;
  }
  if (fetched) {
    renderGames();
    updateActionPills();
    updateStatusStrip();
    if (!confirmState) syncBarSize();
    rebuildNav();
  }
  if (refreshQueued) {
    refreshQueued = false;
    refreshAll();
  }
}

// Backend event bursts (game-state-changed + library-updated fire together)
// collapse into a single refresh instead of two overlapping ones.
function scheduleRefresh() {
  if (refreshTimerId !== null) return;
  refreshTimerId = setTimeout(() => {
    refreshTimerId = null;
    refreshAll();
  }, 40);
}

function startStatusClock() {
  stopStatusClock();
  const generation = statusGeneration;
  statusPollInFlight = false;
  updateStatusStrip();
  // The game is suspended while the bar is open, so elapsed time is frozen
  // and the backend already pushes game-state-changed on exit. A 5s liveness
  // poll is plenty; the clock itself is pure local work gated on change.
  let ticks = 0;
  statusTimerId = setInterval(async () => {
    if (generation !== statusGeneration) return;
    updateStatusStrip();
    ticks += 1;
    if (ticks % 5 !== 0 || !activeSession.running || statusPollInFlight) return;
    statusPollInFlight = true;
    try {
      const session = await invoke("get_active_session");
      if (generation !== statusGeneration) return;
      keepSession(session);
      updateStatusStrip();
    } catch (err) {
      console.error(err);
    } finally {
      if (generation === statusGeneration) statusPollInFlight = false;
    }
  }, 1000);
}

function stopStatusClock() {
  statusGeneration += 1;
  statusPollInFlight = false;
  if (statusTimerId !== null) {
    clearInterval(statusTimerId);
    statusTimerId = null;
  }
}

async function closeBar() {
  if (isClosing) return;
  if (confirmState) {
    closeConfirmCard();
    playCue("move");
    return;
  }

  const generation = ++barOpenGeneration;
  isClosing = true;
  playCue("close");
  stopStatusClock();
  syncIslandMetrics();
  shell.classList.remove("open", "danger-mode");
  shell.classList.add("closing");

  try {
    const completed = await animateIsland(0);
    if (!completed || !isClosing || generation !== barOpenGeneration) return;

    await invoke("hide_bar");
    if (generation !== barOpenGeneration) return;
    resetIsland();
    shell.classList.remove("open", "closing");
  } catch (err) {
    if (generation !== barOpenGeneration) return;
    shell.classList.remove("closing");
    shell.classList.add("open");
    startStatusClock();
    reportError(err);
    await animateIsland(1);
  } finally {
    if (generation === barOpenGeneration) isClosing = false;
  }
}

// Button click handlers
["pillOsd", "pillExitTools", "pillKill", "confirmYesBtn", "confirmNoBtn"].forEach((id) => {
  const btn = document.getElementById(id);
  if (btn) btn.addEventListener("click", () => activateItem(btn));
});

// Keyboard and controller share spatial navigation; confirm cards use Up/Down only.
window.addEventListener("keydown", (e) => {
  if (e.key === "ArrowUp") {
    e.preventDefault();
    navigateBar("vertical", -1);
  } else if (e.key === "ArrowDown") {
    e.preventDefault();
    navigateBar("vertical", 1);
  } else if (e.key === "ArrowLeft") {
    e.preventDefault();
    navigateBar("horizontal", -1);
  } else if (e.key === "ArrowRight") {
    e.preventDefault();
    navigateBar("horizontal", 1);
  } else if (e.key === "Enter" || e.key === " ") {
    e.preventDefault();
    activateItem(navItems[focusIndex]);
  } else if (e.key === "Escape" || e.key === "Backspace") {
    e.preventDefault();
    closeBar();
  }
});

// Tauri events from Rust backend
listen("bar-opened", async () => {
  const generation = ++barOpenGeneration;
  isClosing = false;
  confirmState = null;
  confirmReturnFocus = null;
  confirmView.classList.add("hidden");
  normalView.classList.remove("hidden");
  resetIsland();
  shell.classList.remove("open", "closing", "danger-mode");
  syncIslandMetrics();
  await refreshAll();
  if (generation !== barOpenGeneration) return;

  focusZone = "games";
  focusIndex = 0;
  zoneFocusIndices.games = 0;
  zoneFocusIndices.actions = 0;
  rebuildNav();
  startStatusClock();
  syncIslandMetrics();
  shell.classList.add("open");
  animateIsland(1);
  playCue("open");
});

listen("bar-close", () => closeBar());
listen("bar-nav", (e) => navigateBar("horizontal", Number(e.payload) || 0));
listen("bar-nav-y", (e) => navigateBar("vertical", Number(e.payload) || 0));
listen("bar-select", () => activateItem(navItems[focusIndex]));
// One debounced refresh renders everything once, however many events fired.
listen("library-updated", () => scheduleRefresh());
listen("game-state-changed", (e) => {
  keepSession(e.payload);
  scheduleRefresh();
});
listen("overlay-status-changed", (e) => {
  if (e.payload && typeof e.payload === "object") overlayStatus = e.payload;
  scheduleRefresh();
});
listen("app-error", (e) => console.error(e.payload));

// A clicked button keeps DOM focus in WebView2, which would make the next
// Space/Enter fire both the native click and the keydown handler below.
document.addEventListener("click", (e) => {
  const btn = e.target.closest("button");
  if (btn) btn.blur();
});

// Resize fires continuously while dragging; coalesce into one rAF sync.
let resizeFrameId = null;
window.addEventListener("resize", () => {
  if (resizeFrameId !== null) return;
  resizeFrameId = requestAnimationFrame(() => {
    resizeFrameId = null;
    syncIslandMetrics();
  });
});
syncIslandMetrics();
refreshAll();

