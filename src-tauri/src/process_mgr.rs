use crate::launch_plan::LaunchPlan;
use crate::overlay::OverlayManager;
use crate::session_clock::{HandoffTimer, SessionClock};
use crate::state::{unix_now, AppState, Settings};
use crate::windows_ops::{self, ProcessIdentity, ProcessWaitHandle};
use serde::Serialize;
use std::path::PathBuf;
use std::process::{Child, Command};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

const AUTO_CLOSE_DELAY: Duration = Duration::from_secs(60);
const KILL_TIMEOUT: Duration = Duration::from_secs(5);
const FINALIZE_ATTEMPTS: usize = 3;
// A handoff polls the process list, so back off while waiting for a slow
// launcher instead of scanning five times a second for two minutes.
const HANDOFF_POLL_MIN: Duration = Duration::from_millis(100);
const HANDOFF_POLL_MAX: Duration = Duration::from_secs(1);
const HANDOFF_TIMEOUT: Duration = Duration::from_secs(120);
const WATCHDOG_INTERVAL: Duration = Duration::from_secs(5);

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
    // Once handed off, retain the launcher identity for Force Kill cleanup.
    bootstrap_identity: Option<ProcessIdentity>,
    bootstrap_suspended: bool,
    pending_exe: Option<PathBuf>,
    handoff_wait: Option<ProcessWaitHandle>,
    exited: bool,
    clock: SessionClock,
}

impl RunningGame {
    fn publish_handoff(&mut self, identity: ProcessIdentity, wait: ProcessWaitHandle) {
        self.bootstrap_identity = Some(self.identity);
        self.bootstrap_suspended = self.clock.is_suspended();
        self.identity = identity;
        self.pending_exe = None;
        self.handoff_wait = Some(wait);
    }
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

    pub fn suspend_active_if_running(&self, app: &AppHandle) -> Result<bool, String> {
        let _lifecycle = self.lifecycle.lock().map_err(|e| e.to_string())?;
        handoff_if_ready(app, self, None)?;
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

    /// Best-effort resume for application shutdown. Never fails and never
    /// blocks: leaving the game paused would freeze it after T-BAR quits.
    pub fn resume_for_shutdown(&self) {
        let mut current = crate::state::lock_recover(&self.current);
        if let Some(game) = current.as_mut() {
            if let Err(e) = resume_game(game) {
                eprintln!("Could not resume the paused game during shutdown: {e}");
            }
        }
    }

    /// Reconciles a session whose monitor never reported an exit (for example
    /// because its watcher thread is gone). Runs on a timer.
    pub fn reconcile(&self, app: &AppHandle) {
        // Suspending/attaching is Windows-only; elsewhere a session has no
        // process identity to wait on.
        if !cfg!(windows) {
            return;
        }
        let session = {
            let current = crate::state::lock_recover(&self.current);
            current.as_ref().map(|game| {
                (
                    game.session_id,
                    game.identity,
                    game.pending_exe.is_some(),
                    game.exited,
                )
            })
        };
        // A pending handoff belongs to the launcher monitor: the launcher
        // exiting early is normal and must not end the session.
        let Some((session_id, identity, pending, exited)) = session else {
            return;
        };
        if exited || pending {
            return;
        }
        let gone = match ProcessWaitHandle::open(identity) {
            Ok(Some(wait)) => matches!(wait.wait(Duration::ZERO), Ok(true)),
            Ok(None) => true,
            // Transient query failures are retried on the next tick.
            Err(_) => false,
        };
        if gone {
            finalize_with_retry(app, session_id);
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
    resume_bootstrap(game)?;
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

/// If handoff happened while the overlay was open, both processes were paused.
/// Keep each resume idempotent so a failure can be retried without extra resumes.
fn resume_bootstrap(game: &mut RunningGame) -> Result<(), String> {
    if game.bootstrap_suspended {
        if let Some(identity) = game.bootstrap_identity {
            if let Some(wait) = ProcessWaitHandle::open(identity)? {
                if !wait.wait(Duration::ZERO)? {
                    windows_ops::resume_process(identity)?;
                }
            }
        }
        game.bootstrap_suspended = false;
    }
    Ok(())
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
    match app.state::<OverlayManager>().ensure_running(settings) {
        Ok(true) => reset_osd_after_tool_start(app),
        Ok(false) => {}
        Err(e) => emit_error(app, e),
    }
}

/// A freshly started MSI Afterburner/RTSS shows its OSD again, so the toggle
/// T-BAR remembered no longer describes the screen.
fn reset_osd_after_tool_start(app: &AppHandle) {
    let state = app.state::<AppState>();
    if let Ok(mut on) = state.osd_on.lock() {
        *on = true;
    }
    if let Err(e) = state.update(|data| data.settings.osd_on = true) {
        emit_error(app, format!("The OSD state could not be saved: {e}"));
    }
}

/// Undoes `ensure_overlay_tools` when the game never started. Only tools this
/// process started are closed.
fn close_owned_overlay(app: &AppHandle) {
    if let Err(e) = app.state::<OverlayManager>().close_owned() {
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
        // The target can be killed externally while the overlay is open.
        // Never leave its bootstrap paused after dropping this session.
        resume_bootstrap(game)?;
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
    plan: LaunchPlan,
) -> Result<ActiveSessionInfo, String> {
    if pm.current.lock().map_err(|e| e.to_string())?.is_some() {
        return Err("A game is already running.".to_string());
    }
    let LaunchPlan {
        game,
        settings,
        exe_path,
        work_dir,
        args,
        tracked_exe,
    } = plan;

    // Overlay tools must already be running when the game window appears,
    // otherwise the first frames render without an OSD.
    ensure_overlay_tools(app, &settings);

    let mut child = match Command::new(&exe_path)
        .current_dir(&work_dir)
        .args(args)
        .spawn()
    {
        Ok(child) => child,
        Err(e) => {
            close_owned_overlay(app);
            return Err(format!("Failed to launch game: {e}"));
        }
    };
    let pid = child.id();
    let started_at = Instant::now();
    let identity = match windows_ops::identify_process(pid) {
        Ok(Some(identity)) => identity,
        Ok(None) => {
            let _ = child.wait();
            close_owned_overlay(app);
            return Err("The game exited during startup.".to_string());
        }
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            close_owned_overlay(app);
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
        bootstrap_identity: None,
        bootstrap_suspended: false,
        pending_exe: tracked_exe.clone(),
        handoff_wait: None,
        exited: false,
        clock: SessionClock::new(started_at),
    });

    let _ = app.emit("game-state-changed", info.clone());

    let app_clone = app.clone();
    thread::spawn(move || {
        if tracked_exe.is_some() {
            monitor_handoff(&app_clone, session_id, child);
        } else {
            match child.wait() {
                Ok(_) => finalize_with_retry(&app_clone, session_id),
                Err(e) => emit_error(
                    &app_clone,
                    format!(
                        "Lost track of game process {pid}: {e}. Use Force Kill to reconcile it."
                    ),
                ),
            }
        }
    });
    Ok(info)
}

/// Caller holds lifecycle. A handoff never attaches by filename alone and the
/// wait handle pins the target identity before it is published to the UI.
fn handoff_if_ready(
    app: &AppHandle,
    pm: &ProcessManager,
    expected_session: Option<u64>,
) -> Result<Option<ProcessWaitHandle>, String> {
    let mut current = pm.current.lock().map_err(|e| e.to_string())?;
    let Some(game) = current.as_mut() else {
        return Ok(None);
    };
    if expected_session.is_some_and(|id| id != game.session_id) || game.exited {
        return Ok(None);
    }
    let Some(path) = game.pending_exe.as_ref() else {
        return Ok(if expected_session.is_some() {
            game.handoff_wait.take()
        } else {
            None
        });
    };
    let Some(identity) = windows_ops::find_process_by_path(path)? else {
        return Ok(None);
    };
    let Some(wait) = ProcessWaitHandle::open(identity)? else {
        return Ok(None);
    };
    // Transfer an overlay pause too. Keep the bootstrap paused until close;
    // resume_bootstrap tracks its resume separately, including error retries.
    if game.clock.is_suspended() && !windows_ops::suspend_process(identity)? {
        return Ok(None);
    }
    game.publish_handoff(identity, wait);
    // A pause/kill call can discover the target before the monitor does. Keep
    // its handle pinned until the monitor takes ownership of the wait.
    let result = if expected_session.is_some() {
        game.handoff_wait.take()
    } else {
        None
    };
    drop(current);
    let _ = app.emit("game-state-changed", pm.info()?);
    Ok(result)
}

/// A bootstrap may exit before its game appears. Keep the session alive while
/// looking for the configured executable, then wait for that process, not the
/// launcher. A failed handoff is reported rather than silently ending playtime.
fn monitor_handoff(app: &AppHandle, session_id: u64, mut child: Child) {
    let mut deadline = HandoffTimer::new(Instant::now());
    let mut last_error = None;
    let mut poll_delay = HANDOFF_POLL_MIN;
    loop {
        thread::sleep(poll_delay);
        let pm = app.state::<ProcessManager>();
        let outcome = (|| -> Result<Option<ProcessWaitHandle>, String> {
            let _lifecycle = pm.lifecycle.lock().map_err(|e| e.to_string())?;
            {
                let current = pm.current.lock().map_err(|e| e.to_string())?;
                if !current
                    .as_ref()
                    .is_some_and(|game| game.session_id == session_id && !game.exited)
                {
                    // A Force Kill or switch already owns finalization.
                    return Ok(None);
                }
            }
            handoff_if_ready(app, &pm, Some(session_id))
        })();
        match outcome {
            Ok(Some(wait)) => {
                // Reap the bootstrap separately if it remains alive after handoff.
                thread::spawn(move || {
                    let _ = child.wait();
                });
                match wait.wait(Duration::MAX) {
                    Ok(true) => finalize_with_retry(app, session_id),
                    Ok(false) => emit_error(app, "The actual-game wait unexpectedly timed out."),
                    Err(e) => emit_error(
                        app,
                        format!(
                            "Lost track of the actual game: {e}. Use Force Kill to reconcile it."
                        ),
                    ),
                }
                return;
            }
            Ok(None) => {}
            Err(e) => {
                // Retry transient process-query failures without flooding dialogs.
                if last_error.as_ref() != Some(&e) {
                    emit_error(app, e.clone());
                    last_error = Some(e);
                }
            }
        }
        let (still_current, suspended) = match pm.current.lock() {
            Ok(current) => match current.as_ref() {
                Some(game) if game.session_id == session_id && !game.exited => {
                    (true, game.clock.is_suspended())
                }
                _ => (false, false),
            },
            Err(_) => return,
        };
        if !still_current {
            return;
        }
        let now = Instant::now();
        let launcher_exited = match child.try_wait() {
            Ok(status) => status.is_some(),
            Err(e) => {
                emit_error(
                    app,
                    format!("Could not monitor the launcher: {e}. Use Force Kill to reconcile it."),
                );
                return;
            }
        };
        poll_delay = if launcher_exited {
            // The real game should appear right after the launcher exits.
            HANDOFF_POLL_MIN
        } else {
            (poll_delay * 2).min(HANDOFF_POLL_MAX)
        };
        if deadline.expired_at(now, launcher_exited, suspended, HANDOFF_TIMEOUT) {
            // Serialize the timeout with handoffs discovered by pause/kill.
            let timed_out = (|| -> Result<bool, String> {
                let _lifecycle = pm.lifecycle.lock().map_err(|e| e.to_string())?;
                let mut current = pm.current.lock().map_err(|e| e.to_string())?;
                if let Some(game) = current.as_mut().filter(|game| {
                    game.session_id == session_id && game.pending_exe.is_some() && !game.exited
                }) {
                    game.exited = true;
                    game.clock.finish_at(Instant::now());
                    Ok(true)
                } else {
                    Ok(false)
                }
            })();
            match timed_out {
                Ok(true) => {
                    emit_error(app, "The launcher exited, but the configured actual game did not appear within 120 seconds. Check its executable path.");
                    finalize_with_retry(app, session_id);
                    return;
                }
                Ok(false) => {}
                Err(e) => {
                    emit_error(app, e);
                    return;
                }
            }
        }
    }
}

pub fn launch_game(app: AppHandle, game_id: String) -> Result<ActiveSessionInfo, String> {
    let pm = app.state::<ProcessManager>();
    let _lifecycle = pm.lifecycle.lock().map_err(|e| e.to_string())?;
    let plan = LaunchPlan::prepare(&data_snapshot(&app)?, &game_id)?;
    launch_game_locked(&app, &pm, plan)
}

fn force_kill_locked(app: &AppHandle, pm: &ProcessManager) -> Result<ActiveSessionInfo, String> {
    // Resolve a target which may have appeared since the monitor's last tick.
    // Do this while holding lifecycle so it cannot race a switch/finalization.
    handoff_if_ready(app, pm, None)?;
    let (identity, bootstrap_identity, session_id, exited) = {
        let current = pm.current.lock().map_err(|e| e.to_string())?;
        let Some(game) = current.as_ref() else {
            return Err("No active game to kill.".to_string());
        };
        (
            game.identity,
            game.bootstrap_identity,
            game.session_id,
            game.exited,
        )
    };

    if !exited {
        // Stop the launcher first so it cannot respawn the actual game.
        if let Some(bootstrap) = bootstrap_identity {
            windows_ops::kill_process_tree(bootstrap, KILL_TIMEOUT)?;
        }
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
    let plan = LaunchPlan::prepare(&data_snapshot(&app)?, &new_game_id)?;
    if pm.info()?.running {
        force_kill_locked(&app, &pm)?;
    }
    launch_game_locked(&app, &pm, plan)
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
        .map(|(index, game)| {
            let path = if game.tracked_exe_path.trim().is_empty() {
                &game.exe_path
            } else {
                &game.tracked_exe_path
            };
            (index, PathBuf::from(path))
        })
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
        bootstrap_identity: None,
        bootstrap_suspended: false,
        pending_exe: None,
        handoff_wait: None,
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

/// Keeps the session bookkeeping honest if a watcher thread disappears:
/// without it a stuck session would make every later launch report
/// "A game is already running" until the app restarts.
pub fn spawn_watchdog(app: AppHandle) {
    thread::spawn(move || loop {
        thread::sleep(WATCHDOG_INTERVAL);
        app.state::<ProcessManager>().reconcile(&app);
    });
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::*;

    #[test]
    fn a_handoff_discovered_by_pause_keeps_its_wait_handle_for_the_monitor() {
        let identity = windows_ops::identify_process(std::process::id())
            .unwrap()
            .unwrap();
        let wait = ProcessWaitHandle::open(identity).unwrap().unwrap();
        let start = Instant::now();
        let mut game = RunningGame {
            session_id: 1,
            game_id: "game".into(),
            game_name: "Game".into(),
            identity,
            bootstrap_identity: None,
            bootstrap_suspended: false,
            pending_exe: Some(PathBuf::from("game.exe")),
            handoff_wait: None,
            exited: false,
            clock: SessionClock::new(start),
        };
        game.clock.suspend_at(start + Duration::from_secs(10));
        game.publish_handoff(identity, wait);
        assert!(game.pending_exe.is_none());
        assert_eq!(game.bootstrap_identity, Some(identity));
        assert!(game.clock.is_suspended());
        assert!(game.bootstrap_suspended);
        assert_eq!(game.clock.elapsed().as_secs(), 10);
        let monitor_wait = game
            .handoff_wait
            .take()
            .expect("monitor must retain a pinned handle");
        assert!(!monitor_wait.wait(Duration::ZERO).unwrap());
        assert!(game.handoff_wait.is_none());
    }
}
