import { formatHours, playtimeSecondsForSave, secondsToHoursInput } from "./utils.js";

const { invoke, convertFileSrc } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const dialog = window.__TAURI__.dialog;

let appData = { games: [], settings: {} };
let activeSession = { running: false, game_id: null, game_name: null, elapsed_seconds: 0 };
let confirmKillArmed = false;
let controllerIdx = 0;
let loadGeneration = 0;

function reportError(err) {
  console.error(err);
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
    renderSettings();
  } catch (err) {
    alert(err);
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
    activeSession = await invoke("force_kill_game");
  } catch (err) {
    alert(err);
  }
  confirmKillArmed = false;
  await loadAll();
});

function applyCardFocus() {
  const cards = Array.from(document.querySelectorAll(".game-card"));
  cards.forEach((c, idx) => {
    if (idx === controllerIdx) {
      c.classList.add("card-focused");
      c.scrollIntoView({ behavior: "smooth", block: "nearest" });
    } else {
      c.classList.remove("card-focused");
    }
  });
}

function renderGames() {
  const grid = document.getElementById("gamesGrid");
  grid.innerHTML = "";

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
        activeSession = await invoke("launch_game", { gameId: game.id });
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
    editBtn.addEventListener("click", () => openModal(game));

    const delBtn = document.createElement("button");
    delBtn.className = "btn danger small";
    delBtn.textContent = "Remove";
    delBtn.addEventListener("click", async () => {
      if (!confirm(`Remove "${game.name}" from T-BAR?`)) return;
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
  });
}

function renderSettings() {
  const s = appData.settings || {};
  document.getElementById("setAutoStart").checked = !!s.auto_start;
  document.getElementById("set24h").checked = !!s.use_24h_clock;
  document.getElementById("setMuted").checked = !!s.ui_muted;
  const volPct = Math.round((s.ui_volume ?? 0.6) * 100);
  document.getElementById("setVolume").value = volPct;
  document.getElementById("volumeLabel").textContent = `${volPct}%`;
  document.getElementById("setAfterburner").value = s.afterburner_path || "";
  document.getElementById("setRtss").value = s.rtss_path || "";
  updateQuickSoundBtn();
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
  const p = await pickFile([{ name: "Executable", extensions: ["exe"] }]);
  if (p) document.getElementById("setAfterburner").value = p;
});

document.getElementById("browseRtssBtn").addEventListener("click", async () => {
  const p = await pickFile([{ name: "Executable", extensions: ["exe"] }]);
  if (p) document.getElementById("setRtss").value = p;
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
    updateQuickSoundBtn();
    const msg = document.getElementById("saveMsg");
    msg.textContent = "Saved!";
    setTimeout(() => {
      msg.textContent = "";
    }, 2200);
  } catch (err) {
    alert(err);
  }
});

const modal = document.getElementById("gameModal");

function openModal(game = null) {
  document.getElementById("modalTitle").textContent = game ? "Edit Game" : "Add Game";
  document.getElementById("gameId").value = game ? game.id : "";
  document.getElementById("gameName").value = game ? game.name : "";
  document.getElementById("gameExe").value = game ? game.exe_path : "";
  document.getElementById("gameLogo").value = game ? game.logo_path : "";
  document.getElementById("gameArgs").value = game ? game.args : "";
  document.getElementById("gameWorkDir").value = game ? game.working_dir : "";
  const playtimeSeconds = game ? Number(game.playtime_seconds) || 0 : 0;
  const playtimeInput = document.getElementById("gamePlaytimeHours");
  playtimeInput.value = secondsToHoursInput(playtimeSeconds);
  playtimeInput.dataset.originalValue = playtimeInput.value;
  modal.dataset.originalPlaytimeSeconds = String(playtimeSeconds);
  modal.classList.remove("hidden");
}

function closeModal() {
  modal.classList.add("hidden");
}

document.getElementById("addGameBtn").addEventListener("click", () => openModal(null));
document.getElementById("cancelModalBtn").addEventListener("click", closeModal);

document.getElementById("browseExeBtn").addEventListener("click", async () => {
  const p = await pickFile([{ name: "Executable", extensions: ["exe"] }]);
  if (p) {
    document.getElementById("gameExe").value = p;
    if (!document.getElementById("gameName").value.trim()) {
      const base = p.split(/[\\/]/).pop().replace(/\.exe$/i, "");
      document.getElementById("gameName").value = base;
    }
    if (!document.getElementById("gameLogo").value.trim()) {
      try {
        const iconPath = await invoke("extract_exe_icon", { exePath: p });
        document.getElementById("gameLogo").value = iconPath;
      } catch (err) {
        console.warn("Could not extract the executable icon; using a placeholder.", err);
      }
    }
  }
});

document.getElementById("browseLogoBtn").addEventListener("click", async () => {
  const p = await pickFile([{ name: "Images", extensions: ["png", "jpg", "jpeg", "webp", "ico"] }]);
  if (p) document.getElementById("gameLogo").value = p;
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
  try {
    let logo_path = document.getElementById("gameLogo").value.trim();
    if (!logo_path) {
      try {
        logo_path = await invoke("extract_exe_icon", { exePath: exe_path });
      } catch (err) {
        console.warn("Could not extract the executable icon; saving without one.", err);
        logo_path = "";
      }
    }

    const playtimeInput = document.getElementById("gamePlaytimeHours");
    const game = {
      id: document.getElementById("gameId").value,
      name,
      exe_path,
      logo_path,
      args: document.getElementById("gameArgs").value.trim(),
      working_dir: document.getElementById("gameWorkDir").value.trim(),
      playtime_seconds: playtimeSecondsForSave(
        playtimeInput.value,
        playtimeInput.dataset.originalValue,
        modal.dataset.originalPlaytimeSeconds ?? "0"
      ),
    };
    appData = await invoke("add_or_update_game", { game });
    closeModal();
    renderGames();
  } catch (err) {
    reportError(err);
  } finally {
    saveBtn.disabled = false;
  }
});

async function loadAll() {
  const generation = ++loadGeneration;
  const [data, session] = await Promise.all([
    invoke("get_data"),
    invoke("get_active_session"),
  ]);
  if (generation !== loadGeneration) return;
  appData = data;
  activeSession = session;
  renderGames();
  renderSettings();
  renderBanner();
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
    activeSession = await invoke("launch_game", { gameId: game.id });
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

listen("library-updated", () => loadAll().catch(reportError));
listen("game-state-changed", (e) => {
  activeSession = e.payload || { running: false };
  renderBanner();
  loadAll().catch(reportError);
});
listen("app-error", (e) => reportError(e.payload));

loadAll().catch(reportError);
