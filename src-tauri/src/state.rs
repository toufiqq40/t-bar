use serde::{Deserialize, Serialize};
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameEntry {
    pub id: String,
    pub name: String,
    pub exe_path: String,
    pub logo_path: String,
    pub args: String,
    pub working_dir: String,
    pub playtime_seconds: u64,
    #[serde(default)]
    pub last_played: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    pub use_24h_clock: bool,
    pub afterburner_path: String,
    pub rtss_path: String,
    #[serde(default = "default_hotkey")]
    pub rtss_osd_hotkey: String,
    pub ui_volume: f32,
    pub ui_muted: bool,
    pub auto_start: bool,
}

fn default_hotkey() -> String {
    "Ctrl+Q".to_string()
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            use_24h_clock: false,
            afterburner_path: r"C:\Users\toufiq\Desktop\softwares\MSI Afterburner\MSIAfterburner.exe".to_string(),
            rtss_path: r"C:\Users\toufiq\Desktop\softwares\RivaTuner Statistics Server\RTSS.exe".to_string(),
            rtss_osd_hotkey: default_hotkey(),
            ui_volume: 0.6,
            ui_muted: false,
            auto_start: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LauncherData {
    pub games: Vec<GameEntry>,
    pub settings: Settings,
}

pub struct AppState {
    pub data: Mutex<LauncherData>,
    pub data_path: PathBuf,
    pub bar_visible: Mutex<bool>,
    pub prev_hwnd: Mutex<isize>,
    pub osd_on: Mutex<bool>,
}

impl AppState {
    pub fn new() -> Self {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("."));
        let data_path = exe_dir.join("games.json");
        let data = load_data(&data_path);

        Self {
            data: Mutex::new(data),
            data_path,
            bar_visible: Mutex::new(false),
            prev_hwnd: Mutex::new(0),
            osd_on: Mutex::new(true),
        }
    }

    pub fn save(&self) -> Result<(), String> {
        let guard = self.data.lock().map_err(|e| e.to_string())?;
        save_data_atomic(&self.data_path, &guard)
    }
}

pub fn load_data(path: &PathBuf) -> LauncherData {
    if let Ok(content) = fs::read_to_string(path) {
        if let Ok(parsed) = serde_json::from_str::<LauncherData>(&content) {
            return parsed;
        }
    }
    LauncherData::default()
}

pub fn save_data_atomic(path: &PathBuf, data: &LauncherData) -> Result<(), String> {
    let json = serde_json::to_string_pretty(data).map_err(|e| e.to_string())?;
    let tmp_path = path.with_extension("json.tmp");
    fs::write(&tmp_path, json.as_bytes()).map_err(|e| format!("Write temp failed: {e}"))?;
    fs::rename(&tmp_path, path).map_err(|e| format!("Atomic rename failed: {e}"))?;
    Ok(())
}

pub fn generate_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("game_{nanos}")
}

pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Uses Windows Task Scheduler (/rl highest) so an Administrator app
/// starts silently into the system tray at login with no UAC popup.
#[cfg(target_os = "windows")]
pub fn set_auto_start(enabled: bool) -> Result<(), String> {
    let task_name = "T-BAR";
    if enabled {
        let exe_path = std::env::current_exe().map_err(|e| e.to_string())?;
        let tr = format!("\"{}\" --minimized", exe_path.display());
        let status = Command::new("schtasks")
            .args([
                "/Create",
                "/TN",
                task_name,
                "/TR",
                &tr,
                "/SC",
                "ONLOGON",
                "/RL",
                "HIGHEST",
                "/F",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .map_err(|e| format!("Task Scheduler error: {e}"))?;
        if !status.success() {
            return Err("Could not create Auto-Start task (make sure T-BAR is running as Admin).".to_string());
        }
    } else {
        let _ = Command::new("schtasks")
            .args(["/Delete", "/TN", task_name, "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }
    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub fn set_auto_start(_enabled: bool) -> Result<(), String> {
    Ok(())
}
