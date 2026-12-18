const { invoke, convertFileSrc } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const shell = document.getElementById("barShell");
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
let overlayStatus = { msi_running: false, rtss_running: false };
let osdOn = true;

// null | { mode: "kill" } | { mode: "switch", targetGameId, targetGameName }
let confirmState = null;

let focusIndex = 0;
let navItems = [];
let statusTimerId = null;
let audioCtx = null;
let isClosing = false;
let iconBust = Date.now();

function playCue(type) {
  const s = appData.settings || {};
  if (s.ui_muted) return;
  const vol = Math.max(0, Math.min(1, s.ui_volume ?? 0.6));
  if (vol <= 0.001) return;

  try {
    if (!audioCtx) audioCtx = new (window.AudioContext || window.webkitAudioContext)();
    if (audioCtx.state === "suspended") audioCtx.resume();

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
  } catch (_) {}
}

function formatHoursOneDecimal(totalSeconds) {
  return `${((Number(totalSeconds) || 0) / 3600).toFixed(1)}h`;
}

function formatTimerHMS(totalSeconds) {
  const s = Math.max(0, Math.floor(totalSeconds));
  const hrs = Math.floor(s / 3600);
  const mins = Math.floor((s % 3600) / 60);
  const secs = s % 60;
  const pad = (n) => String(n).padStart(2, "0");
  return `${pad(hrs)}:${pad(mins)}:${pad(secs)}`;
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

function syncBarSize() {
  const count = (appData.games || []).length;
  const showOsd = !!overlayStatus.rtss_running;
  const showExitMsi = !!(overlayStatus.msi_running || overlayStatus.rtss_running);
  const showKill = !!activeSession.running;
  const modalOpen = !!confirmState;
  invoke("bar_resize", {
    gameCount: count,
    showOsd,
    showExitMsi,
    showKill,
    modalOpen,
  }).catch(() => {});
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
  const pillExitMsi = document.getElementById("pillExitMsi");
  const pillKill = document.getElementById("pillKill");

  document.getElementById("osdDot").className = `pill-dot ${osdOn ? "on" : "off"}`;
  document.getElementById("osdLabel").textContent = osdOn ? "OSD: ON" : "OSD: OFF";

  const showOsd = !!overlayStatus.rtss_running;
  const showExitMsi = !!(overlayStatus.msi_running || overlayStatus.rtss_running);
  const showKill = !!activeSession.running;

  pillOsd.classList.toggle("hidden", !showOsd);
  pillExitMsi.classList.toggle("hidden", !showExitMsi);
  pillKill.classList.toggle("hidden", !showKill);
  actionsStrip.classList.toggle("hidden", !(showOsd || showExitMsi || showKill));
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
    pt.textContent = formatHoursOneDecimal(game.playtime_seconds);

    tile.appendChild(logoBox);
    tile.appendChild(pt);
    tile.addEventListener("click", () => activateItem(tile));
    strip.appendChild(tile);
  }
}

function showConfirmCard(stateObj) {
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
  shell.classList.add("danger-mode");
  syncBarSize();
  rebuildNav();
  // Default focus safely on Cancel (index 1)
  focusIndex = Math.min(1, navItems.length - 1);
  applyFocusVisual();
}

function closeConfirmCard() {
  confirmState = null;
  confirmView.classList.add("hidden");
  normalView.classList.remove("hidden");
  shell.classList.remove("danger-mode");
  syncBarSize();
  rebuildNav();
}

function rebuildNav() {
  if (confirmState) {
    navItems = Array.from(document.querySelectorAll(".confirm-nav"));
  } else {
    navItems = Array.from(document.querySelectorAll(".nav-item")).filter(
      (el) => !el.classList.contains("hidden")
    );
  }
  if (navItems.length === 0) {
    focusIndex = 0;
    return;
  }
  focusIndex = Math.max(0, Math.min(focusIndex, navItems.length - 1));
  applyFocusVisual();
}

function applyFocusVisual() {
  document.querySelectorAll(".nav-item, .confirm-nav").forEach((el) => el.classList.remove("focused"));
  const current = navItems[focusIndex];
  if (current) {
    current.classList.add("focused");
    current.scrollIntoView({ behavior: "smooth", inline: "center", block: "nearest" });
  }
}

function moveFocus(delta) {
  if (navItems.length === 0) return;
  focusIndex = (focusIndex + delta + navItems.length) % navItems.length;
  applyFocusVisual();
  playCue("move");
}

async function activateItem(el) {
  if (!el) return;
  const action = el.dataset.action;

  if (action === "launch") {
    const clickedId = el.dataset.gameId;
    const clickedName = el.dataset.gameName || "Game";

    // Clicking the ALREADY running game smoothly closes T-BAR & resumes it!
    if (activeSession.running && activeSession.game_id === clickedId) {
      closeBar();
      return;
    }

    // Clicking a DIFFERENT game while one is running asks Exit & Switch / Cancel
    if (activeSession.running && activeSession.game_id !== clickedId) {
      playCue("select");
      showConfirmCard({ mode: "switch", targetGameId: clickedId, targetGameName: clickedName });
      return;
    }

    playCue("select");
    try {
      activeSession = await invoke("launch_game", { gameId: clickedId });
      stopStatusClock();
      shell.classList.remove("open", "closing", "danger-mode");
    } catch (err) {
      console.error(err);
    }
  } else if (action === "osd") {
    playCue("select");
    try {
      osdOn = await invoke("toggle_rtss_osd");
      updateActionPills();
    } catch (err) {
      console.error(err);
    }
  } else if (action === "exit-msi") {
    playCue("kill");
    try {
      await invoke("exit_msi_and_rtss");
      overlayStatus = { msi_running: false, rtss_running: false };
      updateActionPills();
      syncBarSize();
      rebuildNav();
    } catch (err) {
      console.error(err);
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
        console.error(err);
      }
      await refreshAll();
    } else if (stateObj.mode === "switch") {
      try {
        activeSession = await invoke("switch_game", { gameId: stateObj.targetGameId });
        stopStatusClock();
        shell.classList.remove("open", "closing", "danger-mode");
      } catch (err) {
        console.error(err);
      }
    }
  }
}

async function refreshAll() {
  iconBust = Date.now();
  try {
    appData = await invoke("get_data");
    activeSession = await invoke("get_active_session");
    overlayStatus = await invoke("get_overlay_status");
    osdOn = await invoke("get_osd_state");
  } catch (err) {
    console.error(err);
  }
  renderGames();
  updateActionPills();
  updateStatusStrip();
  if (!confirmState) syncBarSize();
  rebuildNav();
}

function startStatusClock() {
  stopStatusClock();
  updateStatusStrip();
  statusTimerId = setInterval(async () => {
    try {
      if (activeSession.running) {
        activeSession = await invoke("get_active_session");
      }
    } catch (_) {}
    updateStatusStrip();
  }, 1000);
}

function stopStatusClock() {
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
  isClosing = true;
  playCue("close");
  stopStatusClock();
  shell.classList.remove("open", "danger-mode");
  shell.classList.add("closing");
  setTimeout(async () => {
    shell.classList.remove("closing");
    isClosing = false;
    await invoke("hide_bar");
  }, 165);
}

// Button click handlers
["pillOsd", "pillExitMsi", "pillKill", "confirmYesBtn", "confirmNoBtn"].forEach((id) => {
  const btn = document.getElementById(id);
  if (btn) btn.addEventListener("click", () => activateItem(btn));
});

// Keyboard navigation (confirm card responds to Up/Down ONLY)
window.addEventListener("keydown", (e) => {
  if (e.key === "ArrowUp") {
    e.preventDefault();
    moveFocus(-1);
  } else if (e.key === "ArrowDown") {
    e.preventDefault();
    moveFocus(1);
  } else if (e.key === "ArrowLeft") {
    e.preventDefault();
    if (!confirmState) moveFocus(-1);
  } else if (e.key === "ArrowRight") {
    e.preventDefault();
    if (!confirmState) moveFocus(1);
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
  isClosing = false;
  confirmState = null;
  confirmView.classList.add("hidden");
  normalView.classList.remove("hidden");
  shell.classList.remove("closing", "danger-mode");
  await refreshAll();
  focusIndex = 0;
  applyFocusVisual();
  startStatusClock();
  requestAnimationFrame(() => {
    shell.classList.add("open");
  });
  playCue("open");
});

listen("bar-close", () => closeBar());
listen("bar-nav", (e) => {
  if (confirmState) return; // Force Kill / Switch uses Up/Down ONLY
  moveFocus(Number(e.payload) || 0);
});
listen("bar-nav-y", (e) => moveFocus(Number(e.payload) || 0));
listen("bar-select", () => activateItem(navItems[focusIndex]));
listen("library-updated", () => refreshAll());
listen("game-state-changed", (e) => {
  if (e.payload) {
    activeSession = e.payload;
  }
  renderGames();
  updateActionPills();
  updateStatusStrip();
  if (!confirmState) syncBarSize();
  rebuildNav();
});

// Initial load
refreshAll();

