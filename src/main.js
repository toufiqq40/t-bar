import { formatHours, playtimeSecondsForSave, secondsToHoursInput } from "./utils.js";

const { invoke, convertFileSrc } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const dialog = window.__TAURI__.dialog;

let appData = { games: [], settings: {} };
const IDLE_SESSION = { running: false, game_id: null, game_name: null, elapsed_seconds: 0 };
let activeSession = { ...IDLE_SESSION };
let confirmKillArmed = false;
let controllerIdx = 0;
let loadGeneration = 0;
let loadTimerId = null;
let loadInFlight = false;
let loadQueued = false;
let gamesSignature = null;
let cardEls = [];
let lastFocusedCard = null;
let lastScrolledIdx = -1;
let settingsDirty = false;
let lastAlertMessage = null;
let lastAlertAt = 0;

// Same guard as the overlay: a null payload must not break every later render.
function keepSession(next) {
  if (next && typeof next === "object") activeSession = next;
  return activeSession;
}

function reportError(err) {
  console.error(err);
  // Collapse a burst of identical failures into one dialog.
  const message = String(err);
  const now = Date.now();
  if (message === lastAlertMessage && now - lastAlertAt < 3000) return;
  lastAlertMessage = message;
  lastAlertAt = now;
  alert(err);
}

document.querySelectorAll(".tab").forEach((btn) => {
  btn.addEventListener("click", () => {
    document.querySelectorAll(".tab").forEach((t) => t.classList.remove("active"));
    document.querySelectorAll(".view").forEach((v) => v.classList.remove("active"));
    btn.classList.add("active");
    document.getElementById(`view-${btn.dataset.tab}`).classList.add("active");
  });
});

function updateQuickSoundBtn() {
  const btn = document.getElementById("quickSoundBtn");
  const muted = !!(appData.settings && appData.settings.ui_muted);
  btn.textContent = muted ? "Sound: OFF" : "Sound: ON";
  btn.style.borderColor = muted ? "rgba(255,255,255,0.16)" : "#00e5ff";
  btn.style.color = muted ? "#94a3b8" : "#67f3ff";
}

document.getElementById("quickSoundBtn").addEventListener("click", async () => {
  const s = appData.settings || {};
  const updated = {
    auto_start: !!s.auto_start,
    use_24h_clock: !!s.use_24h_clock,
    ui_muted: !s.ui_muted,
    ui_volume: s.ui_volume ?? 0.6,
    afterburner_path: s.afterburner_path || "",
    rtss_path: s.rtss_path || "",
  };
  try {
    appData.settings = await invoke("save_settings", { settings: updated });
    updateQuickSoundBtn();
    document.getElementById("setMuted").checked = !!appData.settings.ui_muted;
  } catch (err) {
    reportError(err);
  }
});

function renderBanner() {
  const banner = document.getElementById("activeBanner");
  const text = document.getElementById("activeBannerText");
  const killBtn = document.getElementById("bannerKillBtn");

  if (activeSession.running) {
    banner.classList.remove("hidden");
    text.textContent = `Running: ${activeSession.game_name || "Game"}`;
    killBtn.textContent = confirmKillArmed ? "Click again to Confirm Kill" : "Force Kill";
  } else {
    confirmKillArmed = false;
    banner.classList.add("hidden");
  }
}

document.getElementById("bannerKillBtn").addEventListener("click", async () => {
  if (!confirmKillArmed) {
    confirmKillArmed = true;
    renderBanner();
    return;
  }
  try {
    keepSession(await invoke("force_kill_game"));
  } catch (err) {
    reportError(err);
  }
  confirmKillArmed = false;
  await loadAll();
});

function applyCardFocus() {
  if (lastFocusedCard && lastFocusedCard !== cardEls[controllerIdx]) {
    lastFocusedCard.classList.remove("card-focused");
  }
  const card = cardEls[controllerIdx];
  lastFocusedCard = card || null;
  if (card) {
    card.classList.add("card-focused");
    if (lastScrolledIdx !== controllerIdx) {
      lastScrolledIdx = controllerIdx;
      card.scrollIntoView({ behavior: "smooth", block: "nearest" });
    }
  }
}

function gamesFingerprint() {
  return (appData.games || [])
    .map((g) => `${g.id}\u0000${g.name}\u0000${g.logo_path}\u0000${g.playtime_seconds}`)
    .join("\u0001");
}

function renderGames() {
  const grid = document.getElementById("gamesGrid");

  // Rebuilding the grid re-decodes every logo. Skip it when nothing changed
  // (session-only updates fire loadAll too).
  const signature = gamesFingerprint();
  if (signature === gamesSignature && cardEls.length === (appData.games || []).length) {
    return;
  }
  gamesSignature = signature;
  lastFocusedCard = null;
  lastScrolledIdx = -1;
  grid.innerHTML = "";
  cardEls = [];

  if (!appData.games || appData.games.length === 0) {
    grid.innerHTML = `
      <div class="empty-state">
        No games added yet. Click <strong>+ Add Game</strong> above to add your first PC game.
      </div>`;
    controllerIdx = 0;
    return;
  }

  controllerIdx = Math.max(0, Math.min(controllerIdx, appData.games.length - 1));

  appData.games.forEach((game, idx) => {
    const card = document.createElement("div");
    card.className = "game-card";
    if (idx === controllerIdx) card.classList.add("card-focused");
    card.dataset.gameId = game.id;

    const top = document.createElement("div");
    top.className = "game-card-top";

    const logo = document.createElement("div");
    logo.className = "card-logo";
    if (game.logo_path && game.logo_path.trim() !== "") {
      const img = document.createElement("img");
      img.src = convertFileSrc(game.logo_path);
      img.alt = game.name;
      img.onerror = () => {
        logo.textContent = (game.name || "G").trim().charAt(0).toUpperCase();
      };
      logo.appendChild(img);
    } else {
      logo.textContent = (game.name || "G").trim().charAt(0).toUpperCase();
    }

    const info = document.createElement("div");
    info.className = "card-info";
    const title = document.createElement("div");
    title.className = "card-title";
    title.textContent = game.name;
    const meta = document.createElement("div");
    meta.className = "card-meta";
    meta.textContent = formatHours(game.playtime_seconds);
    info.appendChild(title);
    info.appendChild(meta);

    top.appendChild(logo);
    top.appendChild(info);

    const actions = document.createElement("div");
    actions.className = "card-actions";

    const launchBtn = document.createElement("button");
    launchBtn.className = "btn primary small";
    launchBtn.textContent = "Launch";
    launchBtn.addEventListener("click", async () => {
      if (launchBtn.disabled) return;
      launchBtn.disabled = true;
      try {
        keepSession(await invoke("launch_game", { gameId: game.id }));
        renderBanner();
      } catch (err) {
        reportError(err);
      } finally {
        launchBtn.disabled = false;
      }
    });

    const editBtn = document.createElement("button");
    editBtn.className = "btn small";
    editBtn.textContent = "Edit";
    editBtn.addEventListener("click", () => {
      const current = (appData.games || []).find((entry) => entry.id === game.id);
      if (current) openModal(current);
    });

    const delBtn = document.createElement("button");
    delBtn.className = "btn danger small";
    delBtn.textContent = "Remove";
    delBtn.addEventListener("click", async () => {
      // The dialog plugin replaces window.confirm with an async function, so a
      // missing await here deletes the game even when Cancel is chosen.
      if (!(await confirm(`Remove "${game.name}" from T-BAR?`))) return;
      delBtn.disabled = true;
      try {
        appData = await invoke("remove_game", { gameId: game.id });
        renderGames();
      } catch (err) {
        reportError(err);
      } finally {
        delBtn.disabled = false;
      }
    });

    actions.appendChild(launchBtn);
    actions.appendChild(editBtn);
    actions.appendChild(delBtn);

    card.appendChild(top);
    card.appendChild(actions);
    card.addEventListener("mouseenter", () => {
      controllerIdx = idx;
      applyCardFocus();
    });
    grid.appendChild(card);
    cardEls.push(card);
  });
}

function renderSettings() {
  const s = appData.settings || {};
  updateQuickSoundBtn();
  // Never overwrite values the user is currently editing.
  if (settingsDirty) return;
  document.getElementById("setAutoStart").checked = !!s.auto_start;
  document.getElementById("set24h").checked = !!s.use_24h_clock;
  document.getElementById("setMuted").checked = !!s.ui_muted;
  const volPct = Math.round((s.ui_volume ?? 0.6) * 100);
  document.getElementById("setVolume").value = volPct;
  document.getElementById("volumeLabel").textContent = `${volPct}%`;
  document.getElementById("setAfterburner").value = s.afterburner_path || "";
  document.getElementById("setRtss").value = s.rtss_path || "";
}

for (const id of ["setAutoStart", "set24h", "setMuted", "setVolume", "setAfterburner", "setRtss"]) {
  const el = document.getElementById(id);
  if (!el) continue;
  const markDirty = () => {
    settingsDirty = true;
  };
  el.addEventListener(el.type === "checkbox" ? "change" : "input", markDirty);
}

document.getElementById("setVolume").addEventListener("input", (e) => {
  document.getElementById("volumeLabel").textContent = `${e.target.value}%`;
});

async function pickFile(filters) {
  const selected = await dialog.open({
    multiple: false,
    directory: false,
    filters,
  });
  return typeof selected === "string" ? selected : null;
}

document.getElementById("browseAfterburnerBtn").addEventListener("click", async () => {
  try {
    const p = await pickFile([{ name: "Executable", extensions: ["exe"] }]);
    if (p) {
      document.getElementById("setAfterburner").value = p;
      settingsDirty = true;
    }
  } catch (err) {
    reportError(err);
  }
});

document.getElementById("browseRtssBtn").addEventListener("click", async () => {
  try {
    const p = await pickFile([{ name: "Executable", extensions: ["exe"] }]);
    if (p) {
      document.getElementById("setRtss").value = p;
      settingsDirty = true;
    }
  } catch (err) {
    reportError(err);
  }
});

document.getElementById("saveSettingsBtn").addEventListener("click", async () => {
  const settings = {
    auto_start: document.getElementById("setAutoStart").checked,
    use_24h_clock: document.getElementById("set24h").checked,
    ui_muted: document.getElementById("setMuted").checked,
    ui_volume: Number(document.getElementById("setVolume").value) / 100,
    afterburner_path: document.getElementById("setAfterburner").value.trim(),
    rtss_path: document.getElementById("setRtss").value.trim(),
  };
  try {
    appData.settings = await invoke("save_settings", { settings });
    settingsDirty = false;
    updateQuickSoundBtn();
    const msg = document.getElementById("saveMsg");
    msg.textContent = "Saved!";
    setTimeout(() => {
      msg.textContent = "";
    }, 2200);
  } catch (err) {
    reportError(err);
  }
});

const modal = document.getElementById("gameModal");
let modalGeneration = 0;

function openModal(game = null) {
  modalGeneration += 1;
  document.getElementById("modalTitle").textContent = game ? "Edit Game" : "Add Game";
  document.getElementById("gameId").value = game ? game.id : "";
  document.getElementById("gameName").value = game ? game.name : "";
  document.getElementById("gameExe").value = game ? game.exe_path : "";
  document.getElementById("gameLogo").value = game ? game.logo_path : "";
  document.getElementById("gameArgs").value = game ? game.args : "";
  document.getElementById("gameWorkDir").value = game ? game.working_dir : "";
  document.getElementById("gameTrackedExe").value = game?.tracked_exe_path || "";
  const playtimeSeconds = game ? Number(game.playtime_seconds) || 0 : 0;
  const playtimeInput = document.getElementById("gamePlaytimeHours");
  playtimeInput.value = secondsToHoursInput(playtimeSeconds);
  playtimeInput.dataset.originalValue = playtimeInput.value;
  modal.dataset.originalPlaytimeSeconds = String(playtimeSeconds);
  modal.classList.remove("hidden");
}

function closeModal() {
  modalGeneration += 1;
  modal.classList.add("hidden");
}

document.getElementById("addGameBtn").addEventListener("click", () => openModal(null));
document.getElementById("cancelModalBtn").addEventListener("click", closeModal);

document.getElementById("browseExeBtn").addEventListener("click", async () => {
  const generation = modalGeneration;
  try {
    const p = await pickFile([{ name: "Executable", extensions: ["exe"] }]);
    // A dialog left open across cancel/reopen must not write into the new form.
    if (!p || generation !== modalGeneration) return;
    document.getElementById("gameExe").value = p;
    if (!document.getElementById("gameName").value.trim()) {
      const base = p.split(/[\\/]/).pop().replace(/\.exe$/i, "");
      document.getElementById("gameName").value = base;
    }
    if (!document.getElementById("gameLogo").value.trim()) {
      try {
        const iconPath = await invoke("extract_exe_icon", { exePath: p });
        // Icon extraction yields a second time; re-check before writing.
        if (generation !== modalGeneration) return;
        document.getElementById("gameLogo").value = iconPath;
      } catch (err) {
        console.warn("Could not extract the executable icon; using a placeholder.", err);
      }
    }
  } catch (err) {
    if (generation === modalGeneration) reportError(err);
  }
});

document.getElementById("browseLogoBtn").addEventListener("click", async () => {
  const generation = modalGeneration;
  try {
    const p = await pickFile([{ name: "Images", extensions: ["png", "jpg", "jpeg", "webp", "ico"] }]);
    if (p && generation === modalGeneration) document.getElementById("gameLogo").value = p;
  } catch (err) {
    if (generation === modalGeneration) reportError(err);
  }
});

document.getElementById("browseTrackedExeBtn").addEventListener("click", async () => {
  const generation = modalGeneration;
  try {
    const p = await pickFile([{ name: "Executable", extensions: ["exe"] }]);
    if (p && generation === modalGeneration) document.getElementById("gameTrackedExe").value = p;
  } catch (err) {
    if (generation === modalGeneration) reportError(err);
  }
});

document.getElementById("saveGameBtn").addEventListener("click", async () => {
  const saveBtn = document.getElementById("saveGameBtn");
  if (saveBtn.disabled) return;
  const name = document.getElementById("gameName").value.trim();
  const exe_path = document.getElementById("gameExe").value.trim();
  if (!name || !exe_path) {
    alert("Please enter both a Game Name and an Executable (.exe) path.");
    return;
  }

  saveBtn.disabled = true;
  const generation = modalGeneration;
  try {
    // Snapshot the entire form before icon extraction yields to another modal.
    const playtimeInput = document.getElementById("gamePlaytimeHours");
    const originalSeconds = Number(modal.dataset.originalPlaytimeSeconds ?? "0");
    const game = {
      id: document.getElementById("gameId").value,
      name,
      exe_path,
      logo_path: document.getElementById("gameLogo").value.trim(),
      args: document.getElementById("gameArgs").value.trim(),
      working_dir: document.getElementById("gameWorkDir").value.trim(),
      tracked_exe_path: document.getElementById("gameTrackedExe").value.trim(),
      playtime_seconds: playtimeSecondsForSave(
        playtimeInput.value,
        playtimeInput.dataset.originalValue,
        originalSeconds
      ),
    };
    const playtimeEdited = game.playtime_seconds !== originalSeconds;
    if (!game.logo_path) {
      try {
        game.logo_path = await invoke("extract_exe_icon", { exePath: exe_path });
      } catch (err) {
        console.warn("Could not extract the executable icon; saving without one.", err);
      }
    }
    if (generation !== modalGeneration) return;
    appData = await invoke("add_or_update_game", { game, playtimeEdited });
    if (generation === modalGeneration) closeModal();
    renderGames();
  } catch (err) {
    reportError(err);
  } finally {
    saveBtn.disabled = false;
  }
});

async function loadAll() {
  if (loadInFlight) {
    loadQueued = true;
    return;
  }
  loadInFlight = true;
  const generation = ++loadGeneration;
  let fetched = false;
  try {
    const [data, session] = await Promise.all([
      invoke("get_data"),
      invoke("get_active_session"),
    ]);
    if (generation === loadGeneration) {
      if (data && Array.isArray(data.games)) appData = data;
      keepSession(session);
      fetched = true;
    }
  } catch (err) {
    reportError(err);
  } finally {
    loadInFlight = false;
  }
  if (fetched) {
    renderGames();
    renderSettings();
    renderBanner();
  }
  if (loadQueued) {
    loadQueued = false;
    await loadAll();
  }
}

// Event bursts collapse into one reload instead of several overlapping ones.
function scheduleLoad() {
  if (loadTimerId !== null) return;
  loadTimerId = setTimeout(() => {
    loadTimerId = null;
    loadAll().catch(reportError);
  }, 40);
}

/* Controller navigation in Main Launcher Window */
listen("main-nav", (e) => {
  if (!modal.classList.contains("hidden")) return;
  const total = (appData.games || []).length;
  if (total === 0) return;
  const delta = Number(e.payload) || 1;
  controllerIdx = (controllerIdx + delta + total) % total;
  applyCardFocus();
});

listen("main-select", async () => {
  if (!modal.classList.contains("hidden")) return;
  const game = (appData.games || [])[controllerIdx];
  if (!game) return;
  try {
    keepSession(await invoke("launch_game", { gameId: game.id }));
    renderBanner();
  } catch (err) {
    reportError(err);
  }
});

listen("main-close", async () => {
  if (!modal.classList.contains("hidden")) {
    closeModal();
  } else {
    try {
      await invoke("hide_main_window");
    } catch (err) {
      reportError(err);
    }
  }
});

listen("library-updated", () => scheduleLoad());
listen("game-state-changed", (e) => {
  keepSession(e.payload);
  renderBanner();
  scheduleLoad();
});
listen("app-error", (e) => reportError(e.payload));

loadAll().catch(reportError);
