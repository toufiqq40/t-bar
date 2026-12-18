use crate::overlay::OverlayManager;
use crate::session_clock::SessionClock;
use crate::state::{unix_now, AppState, Settings};
use crate::windows_ops::{self, ProcessIdentity, ProcessWaitHandle};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

const AUTO_CLOSE_DELAY: Duration = Duration::from_secs(60);
const KILL_TIMEOUT: Duration = Duration::from_secs(5);
const FINALIZE_ATTEMPTS: usize = 3;

#[derive(Debug, Clone, Serialize)]
pub struct ActiveSessionInfo {
    pub running: bool,
    pub game_id: Option<String>,
    pub game_name: Option<String>,
    pub pid: Option<u32>,
    pub elapsed_seconds: u64,
}

impl ActiveSessionInfo {
    fn idle() -> Self {
        Self {
            running: false,
            game_id: None,
            game_name: None,
            pid: None,
            elapsed_seconds: 0,
        }
    }
}

#[derive(Debug)]
struct RunningGame {
    session_id: u64,
    game_id: String,
    game_name: String,
    identity: ProcessIdentity,
    exited: bool,
    clock: SessionClock,
}

pub struct ProcessManager {
    current: Mutex<Option<RunningGame>>,
    pub(crate) lifecycle: Mutex<()>,
    next_session_id: AtomicU64,
}

impl ProcessManager {
    pub fn new() -> Self {
        Self {
            current: Mutex::new(None),
            lifecycle: Mutex::new(()),
            next_session_id: AtomicU64::new(0),
        }
    }

    fn next_session_id(&self) -> u64 {
        self.next_session_id.fetch_add(1, Ordering::Relaxed) + 1
    }

    pub fn info(&self) -> Result<ActiveSessionInfo, String> {
        let guard = self.current.lock().map_err(|e| e.to_string())?;
        Ok(match guard.as_ref() {
            Some(game) => ActiveSessionInfo {
                running: true,
                game_id: Some(game.game_id.clone()),
                game_name: Some(game.game_name.clone()),
                pid: Some(game.identity.pid),
                elapsed_seconds: game.clock.elapsed().as_secs(),
            },
            None => ActiveSessionInfo::idle(),
        })
    }

    pub fn suspend_active_if_running(&self) -> Result<bool, String> {
        let _lifecycle = self.lifecycle.lock().map_err(|e| e.to_string())?;
        let mut current = self.current.lock().map_err(|e| e.to_string())?;
        let Some(game) = current.as_mut() else {
            return Ok(false);
        };
        if game.exited {
            return Ok(false);
        }
        if game.clock.is_suspended() {
            return Ok(true);
        }
        if windows_ops::suspend_process(game.identity)? {
            game.clock.suspend_at(Instant::now());
            Ok(true)
        } else {
            Ok(false)
        }
    }

    pub fn resume_if_suspended(&self) -> Result<bool, String> {
        let _lifecycle = self.lifecycle.lock().map_err(|e| e.to_string())?;
        let mut current = self.current.lock().map_err(|e| e.to_string())?;
        let Some(game) = current.as_mut() else {
            return Ok(false);
        };
        resume_game(game)
    }
}

/// Returns Ok(false) if the game was not suspended or had already exited.
/// On error, the clock remains suspended so a later call can retry the same process identity.
fn resume_game(game: &mut RunningGame) -> Result<bool, String> {
    if game.exited || !game.clock.is_suspended() {
        return Ok(false);
    }
    if windows_ops::resume_process(game.identity)? {
        game.clock.resume_at(Instant::now());
        Ok(true)
    } else {
        Ok(false)
    }
}

fn emit_error(app: &AppHandle, message: impl Into<String>) {
    let _ = app.emit("app-error", message.into());
}

fn data_snapshot(app: &AppHandle) -> Result<crate::state::LauncherData, String> {
    Ok(app
        .state::<AppState>()
        .data
        .lock()
        .map_err(|e| e.to_string())?
        .clone())
}

fn mark_played(app: &AppHandle, game_id: &str) -> Result<(), String> {
    app.state::<AppState>().update(|data| {
        if let Some(game) = data.games.iter_mut().find(|g| g.id == game_id) {
            game.last_played = unix_now();
        }
    })
}

fn ensure_overlay_tools(app: &AppHandle, settings: &Settings) {
    if let Err(e) = app.state::<OverlayManager>().ensure_running(settings) {
        emit_error(app, e);
    }
}

fn finalize_locked(app: &AppHandle, pm: &ProcessManager, session_id: u64) -> Result<bool, String> {
    let (game_id, elapsed_seconds) = {
        let mut current = pm.current.lock().map_err(|e| e.to_string())?;
        let Some(game) = current.as_mut() else {
            return Ok(false);
        };
        if game.session_id != session_id {
            return Ok(false);
        }
        game.clock.finish_at(Instant::now());
        (game.game_id.clone(), game.clock.elapsed().as_secs())
    };

    let mut found = false;
    app.state::<AppState>().update(|data| {
        if let Some(game) = data.games.iter_mut().find(|g| g.id == game_id) {
            game.playtime_seconds = game.playtime_seconds.saturating_add(elapsed_seconds);
            found = true;
        }
    })?;
    if !found {
        return Err(format!(
            "Could not save playtime: game {game_id} no longer exists."
        ));
    }

    let mut current = pm.current.lock().map_err(|e| e.to_string())?;
    if current
        .as_ref()
        .is_some_and(|game| game.session_id == session_id)
    {
        *current = None;
        Ok(true)
    } else {
        Ok(false)
    }
}

fn schedule_overlay_cleanup(app: &AppHandle) {
    let overlay = app.state::<OverlayManager>();
    let generation = overlay.begin_cleanup();
    let app_clone = app.clone();
    thread::spawn(move || {
        thread::sleep(AUTO_CLOSE_DELAY);
        let pm = app_clone.state::<ProcessManager>();
        let Ok(_lifecycle) = pm.lifecycle.lock() else {
            return;
        };
        let overlay = app_clone.state::<OverlayManager>();
        if !overlay.cleanup_is_current(generation) {
            return;
        }
        match pm.info() {
            Ok(info) if !info.running => {}
            Ok(_) => return,
            Err(e) => {
                emit_error(&app_clone, e);
                return;
            }
        }

        if let Err(e) = overlay.close_owned() {
            emit_error(&app_clone, e);
        }
        let status = data_snapshot(&app_clone).and_then(|data| overlay.status(&data.settings));
        match status {
            Ok(status) => {
                let _ = app_clone.emit("overlay-status-changed", status);
            }
            Err(e) => emit_error(&app_clone, e),
        }
    });
}

fn complete_finalization(
    app: &AppHandle,
    pm: &ProcessManager,
    session_id: u64,
) -> Result<bool, String> {
    if !finalize_locked(app, pm, session_id)? {
        return Ok(false);
    }
    let _ = app.emit("game-state-changed", ActiveSessionInfo::idle());
    let _ = app.emit("library-updated", ());
    schedule_overlay_cleanup(app);
    Ok(true)
}

fn finalize_session(app: &AppHandle, session_id: u64) -> Result<bool, String> {
    let pm = app.state::<ProcessManager>();
    let _lifecycle = pm.lifecycle.lock().map_err(|e| e.to_string())?;
    {
        let mut current = pm.current.lock().map_err(|e| e.to_string())?;
        if let Some(game) = current
            .as_mut()
            .filter(|game| game.session_id == session_id)
        {
            game.exited = true;
            game.clock.finish_at(Instant::now());
        }
    }
    complete_finalization(app, &pm, session_id)
}

fn finalize_with_retry(app: &AppHandle, session_id: u64) {
    let mut last_error = None;
    for attempt in 0..FINALIZE_ATTEMPTS {
        match finalize_session(app, session_id) {
            Ok(_) => return,
            Err(e) => {
                last_error = Some(e);
                if attempt + 1 < FINALIZE_ATTEMPTS {
                    thread::sleep(Duration::from_millis(250));
                }
            }
        }
    }
    if let Some(e) = last_error {
        emit_error(
            app,
            format!("{e} The exited session is retained so Force Kill can retry saving it."),
        );
    }
}

fn launch_game_locked(
    app: &AppHandle,
    pm: &ProcessManager,
    game_id: String,
) -> Result<ActiveSessionInfo, String> {
    if pm.current.lock().map_err(|e| e.to_string())?.is_some() {
        return Err("A game is already running.".to_string());
    }

    let data = data_snapshot(app)?;
    let game = data
        .games
        .iter()
        .find(|g| g.id == game_id)
        .cloned()
        .ok_or_else(|| "Game not found.".to_string())?;
    let exe_path = PathBuf::from(&game.exe_path);
    if !exe_path.is_file() {
        return Err(format!("Executable not found: {}", game.exe_path));
    }
    let work_dir = if game.working_dir.trim().is_empty() {
        exe_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf()
    } else {
        PathBuf::from(game.working_dir.trim())
    };
    if !work_dir.is_dir() {
        return Err(format!(
            "Working directory not found: {}",
            work_dir.display()
        ));
    }
    let args = windows_ops::parse_args(&game.args)?;

    let mut child = Command::new(&exe_path)
        .current_dir(&work_dir)
        .args(args)
        .spawn()
        .map_err(|e| format!("Failed to launch game: {e}"))?;
    let pid = child.id();
    let started_at = Instant::now();
    let identity = match windows_ops::identify_process(pid) {
        Ok(Some(identity)) => identity,
        Ok(None) => {
            let _ = child.wait();
            return Err("The game exited during startup.".to_string());
        }
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("Could not identify the launched game: {e}"));
        }
    };

    if let Err(e) = mark_played(app, &game.id) {
        let cleanup_error = {
            #[cfg(target_os = "windows")]
            {
                windows_ops::kill_process_tree(identity, Duration::from_secs(2)).err()
            }
            #[cfg(not(target_os = "windows"))]
            {
                child.kill().err().map(|kill_error| kill_error.to_string())
            }
        };
        if cleanup_error.is_none() {
            let _ = child.wait();
        }
        let mut message =
            format!("The game could not be tracked because its session save failed: {e}");
        if let Some(cleanup_error) = cleanup_error {
            message.push_str(&format!(" Cleanup also failed: {cleanup_error}"));
        }
        return Err(message);
    }

    let session_id = pm.next_session_id();
    let info = ActiveSessionInfo {
        running: true,
        game_id: Some(game.id.clone()),
        game_name: Some(game.name.clone()),
        pid: Some(pid),
        elapsed_seconds: started_at.elapsed().as_secs(),
    };
    *pm.current.lock().map_err(|e| e.to_string())? = Some(RunningGame {
        session_id,
        game_id: game.id.clone(),
        game_name: game.name.clone(),
        identity,
        exited: false,
        clock: SessionClock::new(started_at),
    });

    ensure_overlay_tools(app, &data.settings);
    let _ = app.emit("game-state-changed", info.clone());

    let app_clone = app.clone();
    thread::spawn(move || match child.wait() {
        Ok(_) => finalize_with_retry(&app_clone, session_id),
        Err(e) => emit_error(
            &app_clone,
            format!("Lost track of game process {pid}: {e}. Use Force Kill to reconcile it."),
        ),
    });
    Ok(info)
}

pub fn launch_game(app: AppHandle, game_id: String) -> Result<ActiveSessionInfo, String> {
    let pm = app.state::<ProcessManager>();
    let _lifecycle = pm.lifecycle.lock().map_err(|e| e.to_string())?;
    launch_game_locked(&app, &pm, game_id)
}

fn force_kill_locked(app: &AppHandle, pm: &ProcessManager) -> Result<ActiveSessionInfo, String> {
    let (identity, session_id, exited) = {
        let current = pm.current.lock().map_err(|e| e.to_string())?;
        let Some(game) = current.as_ref() else {
            return Err("No active game to kill.".to_string());
        };
        (game.identity, game.session_id, game.exited)
    };

    if !exited {
        windows_ops::kill_process_tree(identity, KILL_TIMEOUT)?;
    }
    // Also retries the disk save when the process had already exited naturally.
    complete_finalization(app, pm, session_id)?;
    pm.info()
}

pub fn force_kill_current(app: AppHandle) -> Result<ActiveSessionInfo, String> {
    let pm = app.state::<ProcessManager>();
    let _lifecycle = pm.lifecycle.lock().map_err(|e| e.to_string())?;
    force_kill_locked(&app, &pm)
}

pub fn switch_to_game(app: AppHandle, new_game_id: String) -> Result<ActiveSessionInfo, String> {
    let pm = app.state::<ProcessManager>();
    let _lifecycle = pm.lifecycle.lock().map_err(|e| e.to_string())?;
    if pm.info()?.running {
        force_kill_locked(&app, &pm)?;
    }
    launch_game_locked(&app, &pm, new_game_id)
}

/// Attaches to an existing game only when its canonical executable path matches.
pub fn detect_and_attach_running_game(app: &AppHandle) -> Result<(), String> {
    let pm = app.state::<ProcessManager>();
    let _lifecycle = pm.lifecycle.lock().map_err(|e| e.to_string())?;
    if pm.current.lock().map_err(|e| e.to_string())?.is_some() {
        return Ok(());
    }

    let data = data_snapshot(app)?;
    // One process snapshot for the whole library instead of one per game.
    // Games whose executable is missing are skipped, so keep their library
    // index alongside the path to map the match back to the right game.
    let candidates: Vec<(usize, PathBuf)> = data
        .games
        .iter()
        .enumerate()
        .map(|(index, game)| (index, PathBuf::from(&game.exe_path)))
        .filter(|(_, path)| path.is_file())
        .collect();
    if candidates.is_empty() {
        return Ok(());
    }
    let paths: Vec<PathBuf> = candidates.iter().map(|(_, path)| path.clone()).collect();
    let Some((slot, identity)) = windows_ops::find_process_among_paths(&paths)? else {
        return Ok(());
    };
    let Some((game_index, _)) = candidates.get(slot) else {
        return Ok(());
    };
    let game = &data.games[*game_index];
    let Some(wait_handle) = ProcessWaitHandle::open(identity)? else {
        return Ok(());
    };

    mark_played(app, &game.id)?;
    let session_id = pm.next_session_id();
    let info = ActiveSessionInfo {
        running: true,
        game_id: Some(game.id.clone()),
        game_name: Some(game.name.clone()),
        pid: Some(identity.pid),
        elapsed_seconds: 0,
    };
    *pm.current.lock().map_err(|e| e.to_string())? = Some(RunningGame {
        session_id,
        game_id: game.id.clone(),
        game_name: game.name.clone(),
        identity,
        exited: false,
        clock: SessionClock::new(Instant::now()),
    });
    ensure_overlay_tools(app, &data.settings);
    let _ = app.emit("game-state-changed", info);

    let pid = identity.pid;
    let app_clone = app.clone();
    thread::spawn(move || match wait_handle.wait(Duration::MAX) {
        Ok(true) => finalize_with_retry(&app_clone, session_id),
        Ok(false) => emit_error(&app_clone, "The game wait unexpectedly timed out."),
        Err(e) => emit_error(
            &app_clone,
            format!("Lost track of attached game process {pid}: {e}."),
        ),
    });
    Ok(())
}
