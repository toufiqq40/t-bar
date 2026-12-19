use crate::launch_plan::LaunchPlan;
use crate::overlay::OverlayManager;
use crate::session_clock::{HandoffTimer, SessionClock};
use crate::state::{unix_now, AppState, Settings, UiEvent};
use crate::windows_ops::{self, ProcessIdentity, ProcessWaitHandle};
use serde::Serialize;
use std::collections::HashSet;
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
const HANDOFF_POLL: Duration = Duration::from_millis(200);
const HANDOFF_TIMEOUT: Duration = Duration::from_secs(120);
/// Transient try_wait failures are retried inside one tick with a bounded
/// backoff before the monitor falls back to its next poll.
const TRY_WAIT_ATTEMPTS: u32 = 4;
const TRY_WAIT_BACKOFF: Duration = Duration::from_millis(150);
/// Delay between attempts when a lost wait handle must be re-established.
const REOPEN_BACKOFF: Duration = Duration::from_millis(400);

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
        // Write-ahead: journal the identity before freezing so a crash
        // between the two still records the freeze for recovery.
        let identity = game.identity;
        journal_add(app, identity)?;
        match windows_ops::suspend_process(identity) {
            Ok(true) => {
                game.clock.suspend_at(Instant::now());
                Ok(true)
            }
            Ok(false) => {
                journal_remove(app, identity);
                Ok(false)
            }
            Err(e) => {
                journal_remove(app, identity);
                Err(e)
            }
        }
    }

    pub fn resume_if_suspended(&self, app: &AppHandle) -> Result<bool, String> {
        let _lifecycle = self.lifecycle.lock().map_err(|e| e.to_string())?;
        let mut current = self.current.lock().map_err(|e| e.to_string())?;
        let Some(game) = current.as_mut() else {
            return Ok(false);
        };
        resume_game(app, game)
    }
}

fn journal_add(app: &AppHandle, identity: ProcessIdentity) -> Result<(), String> {
    crate::suspend_journal::add(&app.state::<AppState>().data_path, identity)
}

/// Best-effort: a stale entry is harmless because recovery resumes it
/// again (a resume of a running process is a no-op) or drops it once the
/// process exits.
fn journal_remove(app: &AppHandle, identity: ProcessIdentity) {
    let _ = crate::suspend_journal::remove(&app.state::<AppState>().data_path, identity);
}

/// Returns Ok(false) if the game was not suspended or had already exited.
/// On error, the clock remains suspended so a later call can retry the same process identity.
fn resume_game(app: &AppHandle, game: &mut RunningGame) -> Result<bool, String> {
    resume_bootstrap(app, game)?;
    if game.exited || !game.clock.is_suspended() {
        return Ok(false);
    }
    let identity = game.identity;
    // A resume error propagates before the journal update, keeping the
    // entry so a later call (or startup recovery) can retry it.
    if windows_ops::resume_process(identity)? {
        journal_remove(app, identity);
        game.clock.resume_at(Instant::now());
        Ok(true)
    } else {
        // The process exited: nothing left to resume.
        journal_remove(app, identity);
        Ok(false)
    }
}

/// If handoff happened while the overlay was open, both processes were paused.
/// Keep each resume idempotent so a failure can be retried without extra resumes.
fn resume_bootstrap(app: &AppHandle, game: &mut RunningGame) -> Result<(), String> {
    if game.bootstrap_suspended {
        if let Some(identity) = game.bootstrap_identity {
            if let Some(wait) = ProcessWaitHandle::open(identity)? {
                if !wait.wait(Duration::ZERO)? {
                    windows_ops::resume_process(identity)?;
                }
            }
            // Either the resume succeeded or the process is confirmed
            // gone; error paths above keep the journal entry.
            journal_remove(app, identity);
        }
        game.bootstrap_suspended = false;
    }
    Ok(())
}

fn emit_error(app: &AppHandle, message: impl Into<String>) {
    let message = message.into();
    // Also log: the bar window may be closed when an error fires, and a
    // silent app-error made failures like a stuck session invisible.
    eprintln!("{message}");
    let _ = app.emit("app-error", message.clone());
    app.state::<AppState>().notify_ui(UiEvent::AppError(message));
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
        // The target can be killed externally while the overlay is open.
        // Never leave its bootstrap paused after dropping this session.
        resume_bootstrap(app, game)?;
        // The session's game process is finished (exited or killed): drop
        // its journal entry only once the process is confirmed gone. A
        // still-living identity keeps its entry for a later recovery.
        // Best-effort: a transient query failure must never block saving
        // playtime — the entry simply stays for startup recovery.
        let identity = game.identity;
        match ProcessWaitHandle::open(identity) {
            Ok(None) => journal_remove(app, identity),
            Ok(Some(wait)) => match wait.wait(Duration::ZERO) {
                Ok(true) => journal_remove(app, identity),
                Ok(false) => {}
                Err(e) => eprintln!(
                    "Could not confirm the game exited for the suspend journal: {e}"
                ),
            },
            Err(e) => eprintln!(
                "Could not confirm the game exited for the suspend journal: {e}"
            ),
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

        match data_snapshot(&app_clone) {
            Ok(data) => {
                if let Err(e) = overlay.close_owned(&data.settings) {
                    emit_error(&app_clone, e);
                }
                match overlay.status(&data.settings) {
                    Ok(status) => {
                        let _ = app_clone.emit("overlay-status-changed", status);
                    }
                    Err(e) => emit_error(&app_clone, e),
                }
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
    app.state::<AppState>().notify_ui(UiEvent::GameStateChanged);
    let _ = app.emit("library-updated", ());
    app.state::<AppState>().notify_ui(UiEvent::LibraryUpdated);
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
        bootstrap_identity: None,
        bootstrap_suspended: false,
        pending_exe: tracked_exe.clone(),
        handoff_wait: None,
        exited: false,
        clock: SessionClock::new(started_at),
    });

    ensure_overlay_tools(app, &settings);
    let _ = app.emit("game-state-changed", info.clone());
    app.state::<AppState>().notify_ui(UiEvent::GameStateChanged);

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
    if game.clock.is_suspended() {
        // Write-ahead, same as the original suspend: journal the new
        // target before freezing it.
        journal_add(app, identity)?;
        match windows_ops::suspend_process(identity) {
            Ok(true) => {}
            Ok(false) => {
                journal_remove(app, identity);
                return Ok(None);
            }
            Err(e) => {
                journal_remove(app, identity);
                return Err(e);
            }
        }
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
    app.state::<AppState>().notify_ui(UiEvent::GameStateChanged);
    Ok(result)
}

/// A single attempt to observe the tracked game through its wait handle.
#[derive(Debug, Clone, PartialEq, Eq)]
enum WaitStep {
    /// The process exited.
    Exited,
    /// Still running; keep waiting.
    Running,
    /// The wait handle failed; monitoring must be re-established from the
    /// tracked identity before waiting again.
    Lost(String),
}

/// The result of re-establishing monitoring from the tracked identity.
#[derive(Debug)]
enum Reopen<H> {
    /// A wait on the same tracked identity is available again.
    Restored(H),
    /// The tracked identity (PID + creation time) no longer exists, so the
    /// game exited.
    IdentityGone,
    /// The session itself is gone; Force Kill or a switch owns finalization.
    SessionGone,
}

/// Why the monitoring driver stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WatchStop {
    /// The process is confirmed exited; the caller must finalize.
    Exited,
    /// Another operation owns the session; the caller must do nothing.
    SessionGone,
}

/// Drives monitoring across wait-handle failures. Every lost handle is
/// re-established from the tracked identity, and transient re-establishment
/// failures retry after a backoff with each distinct error reported once.
/// Monitoring only stops when the process is confirmed exited or the session
/// itself disappears — never because of a transient error.
fn drive_tracked_wait<H>(
    mut handle: H,
    mut step: impl FnMut(&H) -> WaitStep,
    mut reestablish: impl FnMut() -> Result<Reopen<H>, String>,
    mut on_error: impl FnMut(&str),
    backoff: Duration,
) -> WatchStop {
    let mut reported: HashSet<String> = HashSet::new();
    loop {
        match step(&handle) {
            WaitStep::Exited => return WatchStop::Exited,
            WaitStep::Running => {}
            WaitStep::Lost(error) => {
                if reported.insert(error.clone()) {
                    on_error(&error);
                }
                loop {
                    match reestablish() {
                        Ok(Reopen::Restored(restored)) => {
                            handle = restored;
                            break;
                        }
                        Ok(Reopen::IdentityGone) => return WatchStop::Exited,
                        Ok(Reopen::SessionGone) => return WatchStop::SessionGone,
                        Err(error) => {
                            if reported.insert(error.clone()) {
                                on_error(&error);
                            }
                            thread::sleep(backoff);
                        }
                    }
                }
                // Rate-limit a handle that fails again immediately.
                thread::sleep(backoff);
            }
        }
    }
}

/// Retries a transient status probe with a bounded backoff so a single
/// failed try_wait cannot silently stop the monitor. Returns the first
/// successful probe or the last error once `attempts` are exhausted.
fn probe_with_backoff(
    mut probe: impl FnMut() -> Result<bool, String>,
    attempts: u32,
    backoff: Duration,
) -> Result<bool, String> {
    let attempts = attempts.max(1);
    let mut last_error = None;
    for attempt in 0..attempts {
        match probe() {
            Ok(exited) => return Ok(exited),
            Err(error) => {
                last_error = Some(error);
                if attempt + 1 < attempts {
                    thread::sleep(backoff);
                }
            }
        }
    }
    Err(last_error.unwrap_or_else(|| "The process status probe failed.".to_string()))
}

/// A bootstrap may exit before its game appears. Keep the session alive while
/// looking for the configured executable, then wait for that process, not the
/// launcher. A failed handoff is reported rather than silently ending playtime.
fn monitor_handoff(app: &AppHandle, session_id: u64, mut child: Child) {
    let mut deadline = HandoffTimer::new(Instant::now());
    let mut last_error = None;
    let mut last_probe_error: Option<String> = None;
    loop {
        thread::sleep(HANDOFF_POLL);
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
                // A failed wait re-establishes monitoring from the tracked
                // identity instead of leaving the session unmonitored.
                wait_for_actual_game(app, session_id, wait);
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
        // Transient probe failures are retried inside probe_with_backoff; if
        // they persist, skip this tick's deadline check and try again on the
        // next tick instead of abandoning the session.
        let launcher_exited = match probe_with_backoff(
            || {
                child
                    .try_wait()
                    .map(|status| status.is_some())
                    .map_err(|e| e.to_string())
            },
            TRY_WAIT_ATTEMPTS,
            TRY_WAIT_BACKOFF,
        ) {
            Ok(exited) => exited,
            Err(error) => {
                let message = format!(
                    "Could not monitor the launcher: {error}. T-BAR keeps retrying; use Force Kill if this continues."
                );
                if last_probe_error.as_deref() != Some(message.as_str()) {
                    last_probe_error = Some(message.clone());
                    emit_error(app, message);
                }
                continue;
            }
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

/// Re-opens a wait on the session's tracked game identity. The identity is
/// PID plus creation time, so a recycled PID is never mistaken for our game.
fn reestablish_actual_game_wait(
    app: &AppHandle,
    session_id: u64,
) -> Result<Reopen<ProcessWaitHandle>, String> {
    let pm = app.state::<ProcessManager>();
    let _lifecycle = pm.lifecycle.lock().map_err(|e| e.to_string())?;
    let current = pm.current.lock().map_err(|e| e.to_string())?;
    let Some(game) = current
        .as_ref()
        .filter(|game| game.session_id == session_id && !game.exited)
    else {
        // Force Kill or a switch already owns finalization.
        return Ok(Reopen::SessionGone);
    };
    match ProcessWaitHandle::open(game.identity) {
        Ok(Some(wait)) => Ok(Reopen::Restored(wait)),
        // The tracked identity no longer exists: the game exited.
        Ok(None) => Ok(Reopen::IdentityGone),
        Err(error) => Err(format!(
            "Could not re-establish monitoring for the actual game: {error}"
        )),
    }
}

/// Blocks until the tracked game exits. A failed wait handle is
/// re-established from the session's tracked identity (PID + creation time,
/// never the PID alone), so a transient error cannot leave the session
/// unmonitored. Returns only when the process is confirmed exited or the
/// session itself is gone.
fn wait_for_actual_game(app: &AppHandle, session_id: u64, wait: ProcessWaitHandle) {
    let stop = drive_tracked_wait(
        wait,
        |wait| match wait.wait(Duration::MAX) {
            Ok(true) => WaitStep::Exited,
            // Duration::MAX cannot time out; if it ever reports one, keep
            // waiting rather than abandoning the session.
            Ok(false) => WaitStep::Running,
            Err(error) => WaitStep::Lost(format!(
                "Lost track of the actual game: {error}. Re-establishing monitoring from its process identity."
            )),
        },
        || reestablish_actual_game_wait(app, session_id),
        |message| emit_error(app, message),
        REOPEN_BACKOFF,
    );
    match stop {
        WatchStop::Exited => finalize_with_retry(app, session_id),
        // Force Kill or a switch already owns finalization.
        WatchStop::SessionGone => {}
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
    app.state::<AppState>().notify_ui(UiEvent::GameStateChanged);

    let app_clone = app.clone();
    // Same recovery as the handoff monitor: a failed wait re-establishes
    // monitoring from the tracked identity instead of going silent.
    thread::spawn(move || {
        wait_for_actual_game(&app_clone, session_id, wait_handle);
    });
    Ok(())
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

#[cfg(test)]
mod monitor_tests {
    use super::*;
    use std::cell::Cell;

    // --- try_wait failure path ------------------------------------------------

    #[test]
    fn transient_probe_failures_are_retried_until_one_succeeds() {
        let calls = Cell::new(0);
        let result = probe_with_backoff(
            || {
                calls.set(calls.get() + 1);
                if calls.get() < 3 {
                    Err("access denied".into())
                } else {
                    Ok(true)
                }
            },
            4,
            Duration::ZERO,
        );
        assert_eq!(result, Ok(true), "a transient failure must recover");
        assert_eq!(calls.get(), 3);
    }

    #[test]
    fn probe_retries_are_bounded_and_report_the_last_error() {
        let calls = Cell::new(0);
        let error = probe_with_backoff(
            || {
                calls.set(calls.get() + 1);
                Err("still broken".into())
            },
            3,
            Duration::ZERO,
        )
        .unwrap_err();
        assert_eq!(calls.get(), 3, "retries must be bounded");
        assert!(error.contains("still broken"), "{error}");
    }

    #[test]
    fn a_healthy_probe_is_not_delayed_by_the_backoff() {
        let calls = Cell::new(0);
        let result = probe_with_backoff(
            || {
                calls.set(calls.get() + 1);
                Ok(false)
            },
            4,
            Duration::from_secs(60),
        );
        assert_eq!(result, Ok(false));
        assert_eq!(calls.get(), 1, "success must not sleep through the backoff");
    }

    // --- wait-handle failure path ---------------------------------------------

    /// The core regression: a lost wait handle must lead to re-establishment
    /// from the tracked identity, not to an abandoned, unmonitored session.
    #[test]
    fn a_lost_wait_handle_re_establishes_monitoring_instead_of_abandoning_the_session() {
        let mut steps = vec![
            WaitStep::Lost("handle failed".into()),
            WaitStep::Running,
            WaitStep::Exited,
        ]
        .into_iter();
        let mut reopens = 0;
        let mut reports = Vec::new();
        let stop = drive_tracked_wait(
            "handle",
            |_| steps.next().unwrap_or(WaitStep::Exited),
            || {
                reopens += 1;
                Ok(Reopen::Restored("handle"))
            },
            |message| reports.push(message.to_string()),
            Duration::ZERO,
        );
        assert_eq!(stop, WatchStop::Exited);
        assert_eq!(reopens, 1, "the wait must be re-established exactly once");
        assert_eq!(reports, vec!["handle failed".to_string()]);
    }

    #[test]
    fn repeated_identical_failures_are_reported_once() {
        let mut steps = vec![
            WaitStep::Lost("same failure".into()),
            WaitStep::Lost("same failure".into()),
            WaitStep::Exited,
        ]
        .into_iter();
        let mut reopens = 0;
        let mut reports = Vec::new();
        let stop = drive_tracked_wait(
            "handle",
            |_| steps.next().unwrap_or(WaitStep::Exited),
            || {
                reopens += 1;
                Ok(Reopen::Restored("handle"))
            },
            |message| reports.push(message.to_string()),
            Duration::ZERO,
        );
        assert_eq!(stop, WatchStop::Exited);
        assert_eq!(reopens, 2);
        assert_eq!(
            reports.len(),
            1,
            "the same error must not flood the user"
        );
    }

    /// Transient re-establishment failures retry until they recover: the
    /// session never becomes permanently unmonitored.
    #[test]
    fn transient_re_establishment_failures_retry_until_recovery() {
        let mut steps = vec![WaitStep::Lost("wait failed".into()), WaitStep::Exited].into_iter();
        let mut attempts = 0;
        let mut reports = Vec::new();
        let stop = drive_tracked_wait(
            "handle",
            |_| steps.next().unwrap_or(WaitStep::Exited),
            || {
                attempts += 1;
                if attempts < 50 {
                    Err("process query denied".into())
                } else {
                    Ok(Reopen::Restored("handle"))
                }
            },
            |message| reports.push(message.to_string()),
            Duration::ZERO,
        );
        assert_eq!(
            stop,
            WatchStop::Exited,
            "monitoring must recover instead of giving up"
        );
        assert_eq!(attempts, 50);
        assert_eq!(
            reports,
            vec![
                "wait failed".to_string(),
                "process query denied".to_string()
            ],
            "each distinct failure is reported exactly once"
        );
    }

    #[test]
    fn a_vanished_identity_is_treated_as_a_confirmed_exit() {
        let mut steps = vec![WaitStep::Lost("handle failed".into())].into_iter();
        let stop = drive_tracked_wait(
            "handle",
            |_| steps.next().unwrap_or(WaitStep::Exited),
            || Ok(Reopen::IdentityGone),
            |_| {},
            Duration::ZERO,
        );
        assert_eq!(
            stop,
            WatchStop::Exited,
            "a gone PID-plus-creation-time identity means the game exited"
        );
    }

    #[test]
    fn a_gone_session_stops_without_touching_finalization() {
        let mut steps = vec![WaitStep::Lost("handle failed".into())].into_iter();
        let stop = drive_tracked_wait(
            "handle",
            |_| steps.next().unwrap_or(WaitStep::Exited),
            || Ok(Reopen::SessionGone),
            |_| {},
            Duration::ZERO,
        );
        assert_eq!(
            stop,
            WatchStop::SessionGone,
            "Force Kill or a switch owns the session; the driver must not finalize"
        );
    }
}
