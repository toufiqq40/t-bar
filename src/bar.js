import {
  islandBorderRadius,
  islandContentOpacity,
  islandDuration,
  islandScale,
  sampleIsland,
} from "./bar_animation.js";
import { barNavigationTarget, barZoneItems } from "./bar_navigation.js";
import { formatHours, formatTimerHMS } from "./utils.js";

const { invoke, convertFileSrc } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const shell = document.getElementById("barShell");
const islandSurface = document.querySelector(".bar-surface");
const normalView = document.getElementById("normalView");
const confirmView = document.getElementById("confirmView");

let appData = {
  games: [],
  settings: {
    use_24h_clock: false,
    ui_volume: 0.6,
    ui_muted: false,
  },
};

let activeSession = { running: false, game_id: null, game_name: null, elapsed_seconds: 0 };
let overlayStatus = { rtss_running: false, owned_running: false };
let osdOn = true;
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
let statusTimerId = null;
let audioCtx = null;
let isClosing = false;
let iconBust = Date.now();
let barOpenGeneration = 0;
let islandMetrics = islandScale(520, 196);
let islandProgress = 0;
let islandFrameId = null;
let islandAnimationVersion = 0;
let islandCancel = null;

function reportError(err) {
  console.error(err);
  alert(err);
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

    const now = audioCtx.currentTime;
    const osc = audioCtx.createOscillator();
    const gain = audioCtx.createGain();
    osc.connect(gain);
    gain.connect(audioCtx.destination);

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
  invoke("bar_resize", {
    gameCount: count,
    showOsd,
    showExitTools,
    showKill,
    modalOpen,
  }).catch(reportError);
}

function updateStatusStrip() {
  const now = new Date();
  document.getElementById("statusDate").textContent = now.toLocaleDateString(undefined, {
    weekday: "short",
    month: "short",
    day: "numeric",
  });
  document.getElementById("statusTime").textContent = now.toLocaleTimeString(undefined, {
    hour: "numeric",
    minute: "2-digit",
    hour12: !appData.settings?.use_24h_clock,
  });

  const timerEl = document.getElementById("sessionTimer");
  if (activeSession.running) {
    timerEl.textContent = formatTimerHMS(activeSession.elapsed_seconds);
    timerEl.className = "session-badge active";
  } else {
    timerEl.textContent = "Idle";
    timerEl.className = "session-badge idle";
  }
}

function updateActionPills() {
  const actionsStrip = document.getElementById("actionsStrip");
  const pillOsd = document.getElementById("pillOsd");
  const pillExitTools = document.getElementById("pillExitTools");
  const pillKill = document.getElementById("pillKill");
  const showOsd = !!overlayStatus.rtss_running;
  const showExitTools = !!overlayStatus.owned_running;
  const showKill = !!activeSession.running;

  document.getElementById("osdDot").className = `pill-dot ${osdOn ? "on" : "off"}`;
  document.getElementById("osdLabel").textContent = osdOn ? "OSD: ON" : "OSD: OFF";
  pillOsd.classList.toggle("hidden", !showOsd);
  pillExitTools.classList.toggle("hidden", !showExitTools);
  pillKill.classList.toggle("hidden", !showKill);
  actionsStrip.classList.toggle("hidden", !(showOsd || showExitTools || showKill));
}

function renderGames() {
  const strip = document.getElementById("gamesStrip");
  strip.innerHTML = "";

  const recentGames = getSortedRecentGames();
  if (recentGames.length === 0) {
    const empty = document.createElement("div");
    empty.className = "empty-games";
    empty.textContent = "No games yet";
    strip.appendChild(empty);
    return;
  }

  for (const game of recentGames) {
    const tile = document.createElement("button");
    tile.className = "game-tile nav-item";
    tile.dataset.action = "launch";
    tile.dataset.gameId = game.id;
    tile.dataset.gameName = game.name;
    tile.title = game.name;

    if (activeSession.running && activeSession.game_id === game.id) {
      tile.classList.add("running-now");
    }

    const logoBox = document.createElement("div");
    logoBox.className = "logo-box";

    if (game.logo_path && game.logo_path.trim() !== "") {
      const img = document.createElement("img");
      img.src = `${convertFileSrc(game.logo_path)}?v=${iconBust}`;
      img.alt = game.name;
      img.onerror = () => {
        logoBox.textContent = (game.name || "G").trim().charAt(0).toUpperCase();
      };
      logoBox.appendChild(img);
    } else {
      logoBox.textContent = (game.name || "G").trim().charAt(0).toUpperCase();
    }

    const pt = document.createElement("div");
    pt.className = "playtime";
    pt.textContent = formatHours(game.playtime_seconds);

    tile.appendChild(logoBox);
    tile.appendChild(pt);
    tile.addEventListener("click", () => activateItem(tile));
    strip.appendChild(tile);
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
  return Array.from(document.querySelectorAll("#gamesStrip .game-tile.nav-item"));
}

function actionNavItems() {
  return Array.from(document.querySelectorAll("#actionsStrip .nav-item")).filter(
    (el) => !el.classList.contains("hidden")
  );
}

function rebuildNav() {
  if (confirmState) {
    navItems = Array.from(document.querySelectorAll(".confirm-nav"));
  } else {
    const games = gameNavItems();
    const actions = actionNavItems();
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
  document.querySelectorAll(".nav-item, .confirm-nav").forEach((el) => el.classList.remove("focused"));
  if (!confirmState && (focusZone === "games" || focusZone === "actions")) {
    zoneFocusIndices[focusZone] = focusIndex;
  }
  const current = navItems[focusIndex];
  if (current) {
    current.classList.add("focused");
    // Do not compete with the island transform with a second scroll animation.
    current.scrollIntoView({ behavior: "auto", inline: "center", block: "nearest" });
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
      activeSession = await invoke("launch_game", { gameId: clickedId });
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
      overlayStatus = await invoke("exit_overlay_tools");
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
        activeSession = await invoke("force_kill_game");
      } catch (err) {
        reportError(err);
      }
      await refreshAll();
    } else if (stateObj.mode === "switch") {
      try {
        activeSession = await invoke("switch_game", { gameId: stateObj.targetGameId });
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
}

async function refreshAll() {
  const generation = ++refreshGeneration;
  try {
    const [data, session, overlay, osdState] = await Promise.all([
      invoke("get_data"),
      invoke("get_active_session"),
      invoke("get_overlay_status").catch((err) => {
        reportError(err);
        return overlayStatus;
      }),
      invoke("get_osd_state"),
    ]);
    if (generation !== refreshGeneration) return;
    appData = data;
    activeSession = session;
    overlayStatus = overlay;
    osdOn = osdState;
    iconBust = Date.now();
  } catch (err) {
    reportError(err);
    return;
  }
  renderGames();
  updateActionPills();
  updateStatusStrip();
  if (!confirmState) syncBarSize();
  rebuildNav();
}

function startStatusClock() {
  stopStatusClock();
  const generation = statusGeneration;
  statusPollInFlight = false;
  updateStatusStrip();
  statusTimerId = setInterval(async () => {
    if (statusPollInFlight) return;
    statusPollInFlight = true;
    try {
      if (activeSession.running) {
        const session = await invoke("get_active_session");
        if (generation !== statusGeneration) return;
        activeSession = session;
      }
    } catch (err) {
      console.error(err);
    } finally {
      if (generation === statusGeneration) statusPollInFlight = false;
    }
    if (generation === statusGeneration) updateStatusStrip();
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
listen("library-updated", () => refreshAll());
listen("game-state-changed", (e) => {
  if (e.payload) activeSession = e.payload;
  renderGames();
  updateActionPills();
  updateStatusStrip();
  if (!confirmState) syncBarSize();
  rebuildNav();
  refreshAll();
});
listen("overlay-status-changed", (e) => {
  overlayStatus = e.payload;
  updateActionPills();
  if (!confirmState) syncBarSize();
  rebuildNav();
  refreshAll();
});
listen("app-error", (e) => console.error(e.payload));

window.addEventListener("resize", syncIslandMetrics);
syncIslandMetrics();
refreshAll();

