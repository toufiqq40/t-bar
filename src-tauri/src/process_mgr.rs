use crate::state::{unix_now, AppState};
use crate::windows_ops;
use serde::Serialize;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const AUTO_CLOSE_DELAY_SECS: u64 = 60;

#[derive(Debug, Clone, Serialize)]
pub struct ActiveSessionInfo {
    pub running: bool,
    pub game_id: Option<String>,
    pub game_name: Option<String>,
    pub pid: Option<u32>,
    pub elapsed_seconds: u64,
}

pub struct ProcessManager {
    pub current: Mutex<Option<RunningGame>>,
    pub shutdown_gen: Mutex<u64>,
    pub suspended_pid: Mutex<Option<u32>>,
}

pub struct RunningGame {
    pub game_id: String,
    pub game_name: String,
    pub pid: u32,
    pub started_at: Instant,
}

impl ProcessManager {
    pub fn new() -> Self {
        Self {
            current: Mutex::new(None),
            shutdown_gen: Mutex::new(0),
            suspended_pid: Mutex::new(None),
        }
    }

    pub fn info(&self) -> ActiveSessionInfo {
        let guard = self.current.lock().unwrap();
        if let Some(ref g) = *guard {
            ActiveSessionInfo {
                running: true,
                game_id: Some(g.game_id.clone()),
                game_name: Some(g.game_name.clone()),
                pid: Some(g.pid),
                elapsed_seconds: g.started_at.elapsed().as_secs(),
            }
        } else {
            ActiveSessionInfo {
                running: false,
                game_id: None,
                game_name: None,
                pid: None,
                elapsed_seconds: 0,
            }
        }
    }

    pub fn suspend_active_if_running(&self) {
        let pid_opt = {
            let guard = self.current.lock().unwrap();
            guard.as_ref().map(|g| g.pid)
        };
        if let Some(pid) = pid_opt {
            let mut susp = self.suspended_pid.lock().unwrap();
            if *susp != Some(pid) {
                #[cfg(target_os = "windows")]
                if windows_ops::suspend_process(pid) {
                    *susp = Some(pid);
                }
            }
        }
    }

    pub fn resume_if_suspended(&self) {
        let pid_opt = {
            let mut susp = self.suspended_pid.lock().unwrap();
            susp.take()
        };
        if let Some(pid) = pid_opt {
            #[cfg(target_os = "windows")]
            {
                let _ = windows_ops::resume_process(pid);
            }
        }
    }
}

/// Scans running Windows processes for any game added in T-BAR (even if opened outside T-BAR).
/// If found and not yet tracked, attaches cleanly, starts MSI Afterburner/RTSS, and watches until exit.
pub fn detect_and_attach_running_game(app: &AppHandle) {
    let pm = app.state::<ProcessManager>();
    if pm.current.lock().unwrap().is_some() {
        return;
    }

    let (games, ab_path) = {
        let state = app.state::<AppState>();
        let data = state.data.lock().unwrap();
        (data.games.clone(), data.settings.afterburner_path.clone())
    };

    for game in games {
        let Some(file_name) = Path::new(&game.exe_path).file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        #[cfg(target_os = "windows")]
        if let Some(pid) = windows_ops::find_process_id_by_name(file_name) {
            {
                let mut gen = pm.shutdown_gen.lock().unwrap();
                *gen = gen.wrapping_add(1);
            }
            {
                let mut guard = pm.current.lock().unwrap();
                if guard.is_some() {
                    return;
                }
                *guard = Some(RunningGame {
                    game_id: game.id.clone(),
                    game_name: game.name.clone(),
                    pid,
                    started_at: Instant::now(),
                });
            }

            // Start MSI Afterburner (and RTSS) when attaching to an auto-detected game
            windows_ops::ensure_afterburner_running(ab_path);

            let state = app.state::<AppState>();
            {
                let mut data = state.data.lock().unwrap();
                if let Some(g) = data.games.iter_mut().find(|g| g.id == game.id) {
                    g.last_played = unix_now();
                }
            }
            let _ = state.save();

            let info = pm.info();
            let _ = app.emit("game-state-changed", info);

            // Lightweight watcher exits the moment the attached game closes (0% CPU when idle)
            let app_clone = app.clone();
            let exe_name = file_name.to_string();
            let gid = game.id.clone();
            thread::spawn(move || {
                loop {
                    thread::sleep(Duration::from_secs(2));
                    let still_tracked = {
                        let pm = app_clone.state::<ProcessManager>();
                        let guard = pm.current.lock().unwrap();
                        matches!(guard.as_ref(), Some(g) if g.game_id == gid && g.pid == pid)
                    };
                    if !still_tracked {
                        break;
                    }
                    if windows_ops::find_process_id_by_name(&exe_name).is_none() {
                        finalize_session(&app_clone, &gid);
                        break;
                    }
                }
            });
            return;
        }
    }
}

pub fn launch_game(app: AppHandle, game_id: String) -> Result<ActiveSessionInfo, String> {
    let pm = app.state::<ProcessManager>();
    {
        let guard = pm.current.lock().map_err(|e| e.to_string())?;
        if guard.is_some() {
            return Err("A game is already running.".to_string());
        }
    }

    let state = app.state::<AppState>();
    let (game, ab_path) = {
        let guard = state.data.lock().map_err(|e| e.to_string())?;
        let found = guard
            .games
            .iter()
            .find(|g| g.id == game_id)
            .cloned()
            .ok_or_else(|| "Game not found.".to_string())?;
        (found, guard.settings.afterburner_path.clone())
    };

    let exe_path = Path::new(&game.exe_path);
    if !exe_path.exists() {
        return Err(format!("Executable not found: {}", game.exe_path));
    }

    {
        let mut gen = pm.shutdown_gen.lock().unwrap();
        *gen = gen.wrapping_add(1);
    }
    #[cfg(target_os = "windows")]
    windows_ops::ensure_afterburner_running(ab_path);

    let mut cmd = Command::new(exe_path);
    let work_dir = if !game.working_dir.trim().is_empty() {
        Path::new(&game.working_dir).to_path_buf()
    } else {
        exe_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf()
    };
    cmd.current_dir(work_dir);

    if !game.args.trim().is_empty() {
        for arg in game.args.split_whitespace() {
            cmd.arg(arg);
        }
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to launch game: {e}"))?;
    let pid = child.id();

    {
        let mut data = state.data.lock().unwrap();
        if let Some(g) = data.games.iter_mut().find(|g| g.id == game.id) {
            g.last_played = unix_now();
        }
    }
    let _ = state.save();

    let info = {
        let mut guard = pm.current.lock().map_err(|e| e.to_string())?;
        *guard = Some(RunningGame {
            game_id: game.id.clone(),
            game_name: game.name.clone(),
            pid,
            started_at: Instant::now(),
        });
        ActiveSessionInfo {
            running: true,
            game_id: Some(game.id.clone()),
            game_name: Some(game.name.clone()),
            pid: Some(pid),
            elapsed_seconds: 0,
        }
    };

    let _ = app.emit("game-state-changed", info.clone());

    let app_clone = app.clone();
    let gid = game.id.clone();
    thread::spawn(move || {
        let _ = child.wait();
        finalize_session(&app_clone, &gid);
    });

    Ok(info)
}

pub fn force_kill_current(app: AppHandle) -> Result<ActiveSessionInfo, String> {
    let (pid, gid) = {
        let pm = app.state::<ProcessManager>();
        pm.resume_if_suspended();
        let guard = pm.current.lock().map_err(|e| e.to_string())?;
        match *guard {
            Some(ref g) => (g.pid, g.game_id.clone()),
            None => return Err("No active game to kill.".to_string()),
        }
    };

    let _ = Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .creation_flags(CREATE_NO_WINDOW)
        .status();

    thread::sleep(Duration::from_millis(120));
    finalize_session(&app, &gid);

    let pm = app.state::<ProcessManager>();
    Ok(pm.info())
}

pub fn switch_to_game(app: AppHandle, new_game_id: String) -> Result<ActiveSessionInfo, String> {
    if app.state::<ProcessManager>().info().running {
        let _ = force_kill_current(app.clone());
    }
    launch_game(app, new_game_id)
}

fn finalize_session(app: &AppHandle, expected_game_id: &str) {
    let elapsed_secs = {
        let pm = app.state::<ProcessManager>();
        pm.resume_if_suspended();
        let mut guard = pm.current.lock().unwrap();
        match guard.as_ref() {
            Some(g) if g.game_id == expected_game_id => {
                let secs = g.started_at.elapsed().as_secs();
                *guard = None;
                Some(secs)
            }
            _ => None,
        }
    };

    if let Some(secs) = elapsed_secs {
        let state = app.state::<AppState>();
        {
            let mut data = state.data.lock().unwrap();
            if let Some(game) = data.games.iter_mut().find(|g| g.id == expected_game_id) {
                game.playtime_seconds = game.playtime_seconds.saturating_add(secs);
            }
        }
        let _ = state.save();

        let idle_info = ActiveSessionInfo {
            running: false,
            game_id: None,
            game_name: None,
            pid: None,
            elapsed_seconds: 0,
        };
        let _ = app.emit("game-state-changed", idle_info);
        let _ = app.emit("library-updated", ());

        let my_gen = {
            let pm = app.state::<ProcessManager>();
            let mut gen = pm.shutdown_gen.lock().unwrap();
            *gen = gen.wrapping_add(1);
            *gen
        };
        let app_clone = app.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_secs(AUTO_CLOSE_DELAY_SECS));
            let should_close = {
                let pm = app_clone.state::<ProcessManager>();
                let current_gen = *pm.shutdown_gen.lock().unwrap();
                let is_running = pm.current.lock().unwrap().is_some();
                current_gen == my_gen && !is_running
            };
            if should_close {
                windows_ops::close_afterburner_and_rtss();
            }
        });
    }
}
