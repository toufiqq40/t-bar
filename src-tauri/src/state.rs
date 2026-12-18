#[cfg(target_os = "windows")]
use crate::windows_ops::{hidden_command, output_details};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

/// Recovers a poisoned mutex instead of panicking. Used on shutdown and
/// watchdog paths where an earlier panic must not strand a paused game or a
/// half-written session.
pub(crate) fn lock_recover<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GameEntry {
    pub id: String,
    pub name: String,
    pub exe_path: String,
    pub logo_path: String,
    pub args: String,
    pub working_dir: String,
    pub tracked_exe_path: String,
    pub playtime_seconds: u64,
    pub last_played: u64,
}

impl Default for GameEntry {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            exe_path: String::new(),
            logo_path: String::new(),
            args: String::new(),
            working_dir: String::new(),
            tracked_exe_path: String::new(),
            playtime_seconds: 0,
            last_played: 0,
        }
    }
}

impl GameEntry {
    /// Metadata edits must not overwrite playtime recorded since the form opened.
    pub fn apply_edit(&mut self, mut next: Self, playtime_edited: bool) {
        next.last_played = self.last_played;
        if !playtime_edited {
            next.playtime_seconds = self.playtime_seconds;
        }
        *self = next;
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub use_24h_clock: bool,
    pub afterburner_path: String,
    pub rtss_path: String,
    pub ui_volume: f32,
    pub ui_muted: bool,
    pub auto_start: bool,
    /// Persisted so the overlay's OSD indicator survives a restart instead of
    /// silently disagreeing with the state RTSS kept across sessions.
    pub osd_on: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            use_24h_clock: false,
            afterburner_path: String::new(),
            rtss_path: String::new(),
            ui_volume: 0.6,
            ui_muted: false,
            auto_start: false,
            osd_on: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct LauncherData {
    pub games: Vec<GameEntry>,
    pub settings: Settings,
}

pub struct AppState {
    pub data: Mutex<LauncherData>,
    pub data_path: PathBuf,
    pub icon_cache_path: PathBuf,
    pub bar_operation: Mutex<()>,
    pub bar_visible: Mutex<bool>,
    pub prev_hwnd: Mutex<isize>,
    pub osd_on: Mutex<bool>,
    pub settings_update: Mutex<()>,
    /// Last (width, height, x, y) applied to the overlay window. Re-applying an
    /// identical geometry makes Windows repaint the whole window for nothing.
    pub bar_geometry: Mutex<Option<(u32, u32, i32, i32)>>,
}

impl AppState {
    pub fn new() -> Result<Self, String> {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("."));
        let data_dir = dirs::data_local_dir()
            .ok_or_else(|| "Could not locate your application-data directory.".to_string())?
            .join("com.local.tbar");
        let cache_dir = dirs::cache_dir()
            .ok_or_else(|| "Could not locate your cache directory.".to_string())?
            .join("com.local.tbar");
        Self::from_directories(&data_dir, &cache_dir, &exe_dir)
    }

    fn from_directories(
        data_dir: &Path,
        cache_dir: &Path,
        legacy_dir: &Path,
    ) -> Result<Self, String> {
        fs::create_dir_all(data_dir)
            .map_err(|e| format!("Could not create {}: {e}", data_dir.display()))?;
        let data_path = data_dir.join("games.json");
        let icon_cache_path = cache_dir.join("icons_cache");
        let data = load_or_migrate_data(&data_path, &icon_cache_path, legacy_dir)?;
        let osd_on = data.settings.osd_on;

        Ok(Self {
            data: Mutex::new(data),
            data_path,
            icon_cache_path,
            bar_operation: Mutex::new(()),
            bar_visible: Mutex::new(false),
            prev_hwnd: Mutex::new(0),
            osd_on: Mutex::new(osd_on),
            settings_update: Mutex::new(()),
            bar_geometry: Mutex::new(None),
        })
    }

    /// Removes cached icons that no library entry references any more, so the
    /// cache cannot grow without bound as games are edited, moved or removed.
    pub fn prune_icon_cache(&self) {
        let Ok(data) = self.data.lock() else {
            return;
        };
        let referenced: std::collections::HashSet<String> = data
            .games
            .iter()
            .filter(|game| !game.logo_path.trim().is_empty())
            .map(|game| crate::windows_ops::normalized_path_key(Path::new(&game.logo_path)))
            .collect();
        drop(data);

        let Ok(entries) = fs::read_dir(&self.icon_cache_path) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            if !referenced.contains(&crate::windows_ops::normalized_path_key(&path)) {
                let _ = fs::remove_file(&path);
            }
        }
    }

    /// Applies an update to a clone and commits it only after the disk write succeeds.
    pub fn update<R>(&self, update: impl FnOnce(&mut LauncherData) -> R) -> Result<R, String> {
        let mut guard = self.data.lock().map_err(|e| e.to_string())?;
        let mut next = guard.clone();
        let result = update(&mut next);
        save_data_atomic(&self.data_path, &next)?;
        *guard = next;
        Ok(result)
    }
}

/// Prefer the per-user library. Import the portable file once, without deleting it.
fn load_or_migrate_data(
    path: &Path,
    icon_cache: &Path,
    legacy_dir: &Path,
) -> Result<LauncherData, String> {
    if path.try_exists().map_err(|e| e.to_string())? {
        return load_data(path);
    }
    let legacy_path = legacy_dir.join("games.json");
    if !legacy_path.try_exists().map_err(|e| e.to_string())? {
        return Ok(LauncherData::default());
    }
    let mut data = load_data(&legacy_path)?;
    let legacy_icons = legacy_dir.join("icons_cache");
    for game in &mut data.games {
        let old_icon = Path::new(&game.logo_path);
        if old_icon.starts_with(&legacy_icons) && old_icon.is_file() {
            fs::create_dir_all(icon_cache).map_err(|e| e.to_string())?;
            let target = icon_cache.join(old_icon.file_name().ok_or("Invalid cached icon path.")?);
            fs::copy(old_icon, &target)
                .map_err(|e| format!("Could not migrate {}: {e}", old_icon.display()))?;
            game.logo_path = target.to_string_lossy().into_owned();
        }
    }
    save_data_atomic(path, &data)?;
    Ok(data)
}

pub fn load_data(path: &Path) -> Result<LauncherData, String> {
    let content = match fs::read_to_string(path) {
        Ok(content) => content,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(LauncherData::default());
        }
        Err(e) => return Err(format!("Could not read {}: {e}", path.display())),
    };

    let data: LauncherData = serde_json::from_str(&content).map_err(|e| {
        format!(
            "Could not parse {}: {e}. Fix or back up the file and restart.",
            path.display()
        )
    })?;
    validate_data(&data).map_err(|e| {
        format!(
            "Invalid data in {}: {e}. Fix or back up the file and restart.",
            path.display()
        )
    })?;
    Ok(data)
}

fn validate_data(data: &LauncherData) -> Result<(), String> {
    let mut ids = std::collections::HashSet::new();
    for game in &data.games {
        if game.id.trim().is_empty() || game.id.trim() != game.id {
            return Err("every game must have an ID without surrounding whitespace.".to_string());
        }
        if !ids.insert(game.id.as_str()) {
            return Err(format!("duplicate game ID {:?}.", game.id));
        }
        if game.name.trim().is_empty() || game.exe_path.trim().is_empty() {
            return Err(format!(
                "game {:?} must have a name and executable path.",
                game.id
            ));
        }
    }
    if !data.settings.ui_volume.is_finite() || !(0.0..=1.0).contains(&data.settings.ui_volume) {
        return Err("UI volume must be between 0 and 1.".to_string());
    }
    Ok(())
}

pub fn save_data_atomic(path: &Path, data: &LauncherData) -> Result<(), String> {
    let json = serde_json::to_string_pretty(data).map_err(|e| e.to_string())?;
    let tmp_path = path.with_extension("json.tmp");
    let write_result = (|| -> std::io::Result<()> {
        let mut temp = fs::File::create(&tmp_path)?;
        temp.write_all(json.as_bytes())?;
        temp.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("Write temp failed for {}: {e}", tmp_path.display()));
    }
    if let Err(e) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "Could not replace {} (the previous file was preserved): {e}",
            path.display()
        ));
    }
    Ok(())
}

static ID_COUNTER: AtomicU64 = AtomicU64::new(0);

pub fn generate_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let counter = ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("game_{}_{nanos}_{counter}", std::process::id())
}

pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Uses Task Scheduler so an Administrator app starts silently at login.
#[cfg(target_os = "windows")]
pub fn set_auto_start(enabled: bool) -> Result<(), String> {
    use std::process::Output;

    fn check_output(action: &str, output: Output) -> Result<(), String> {
        if output.status.success() {
            return Ok(());
        }
        let details = output_details(&output);
        if details.is_empty() {
            Err(format!("Could not {action} the T-BAR startup task."))
        } else {
            Err(format!(
                "Could not {action} the T-BAR startup task: {details}"
            ))
        }
    }

    let task_name = "T-BAR";
    if enabled {
        let exe_path = std::env::current_exe().map_err(|e| e.to_string())?;
        let task_run = format!("\"{}\" --minimized", exe_path.display());
        let output = hidden_command("schtasks")
            .args([
                "/Create", "/TN", task_name, "/TR", &task_run, "/SC", "ONLOGON", "/RL", "HIGHEST",
                "/F",
            ])
            .output()
            .map_err(|e| format!("Task Scheduler error: {e}"))?;
        check_output("create", output)
    } else {
        let output = hidden_command("schtasks")
            .args(["/Delete", "/TN", task_name, "/F"])
            .output()
            .map_err(|e| format!("Task Scheduler error: {e}"))?;
        if output.status.success() {
            return Ok(());
        }
        // A task that is already gone (removed by the user, a policy, or an
        // OS reinstall) must never block saving the rest of the settings.
        let remaining = hidden_command("schtasks")
            .args(["/Query", "/TN", task_name])
            .output()
            .map_err(|e| format!("Task Scheduler error: {e}"))?;
        if !remaining.status.success() {
            return Ok(());
        }
        check_output("delete", output)
    }
}

#[cfg(not(target_os = "windows"))]
pub fn set_auto_start(_enabled: bool) -> Result<(), String> {
    Err("Auto-start is only supported on Windows.".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn partial_json_uses_defaults_without_losing_other_fields() {
        let data: LauncherData = serde_json::from_str(
            r#"{"games":[{"id":"g1","name":"Game","exe_path":"C:\\game.exe"}],"settings":{"ui_muted":true}}"#,
        )
        .unwrap();

        assert_eq!(data.games[0].name, "Game");
        assert_eq!(data.games[0].playtime_seconds, 0);
        assert!(data.settings.ui_muted);
        assert_eq!(data.settings.ui_volume, 0.6);
        assert!(data.settings.rtss_path.is_empty());
        assert!(data.games[0].tracked_exe_path.is_empty());
    }

    #[test]
    fn invalid_json_is_an_error_instead_of_an_empty_library() {
        let path = std::env::temp_dir().join(format!("tbar-invalid-{}.json", generate_id()));
        fs::write(&path, "{not json").unwrap();
        let result = load_data(&path);
        let _ = fs::remove_file(path);
        assert!(result.is_err());
    }

    #[test]
    fn missing_json_is_an_empty_library() {
        let path = std::env::temp_dir().join(format!("tbar-missing-{}.json", generate_id()));
        assert!(load_data(&path).unwrap().games.is_empty());
    }

    #[test]
    fn inconsistent_valid_json_is_rejected() {
        let path = std::env::temp_dir().join(format!("tbar-inconsistent-{}.json", generate_id()));
        fs::write(
            &path,
            r#"{"games":[{"id":"same","name":"One","exe_path":"one.exe"},{"id":"same","name":"Two","exe_path":"two.exe"}]}"#,
        )
        .unwrap();
        assert!(load_data(&path).is_err());

        fs::write(&path, r#"{"settings":{"ui_volume":2}}"#).unwrap();
        assert!(load_data(&path).is_err());
        let _ = fs::remove_file(path);
    }

    #[test]
    fn atomic_save_replaces_an_existing_file_and_removes_the_temp_file() {
        let path = std::env::temp_dir().join(format!("tbar-save-{}.json", generate_id()));
        let tmp_path = path.with_extension("json.tmp");
        fs::write(&path, "old contents").unwrap();
        let mut data = LauncherData::default();
        data.games.push(GameEntry {
            id: "g1".to_string(),
            name: "Game".to_string(),
            exe_path: "game.exe".to_string(),
            ..GameEntry::default()
        });

        save_data_atomic(&path, &data).unwrap();
        assert_eq!(load_data(&path).unwrap().games[0].id, "g1");
        assert!(!tmp_path.exists());
        let _ = fs::remove_file(path);
    }

    #[test]
    fn metadata_edits_preserve_concurrently_recorded_playtime() {
        let mut current = GameEntry {
            name: "Old".into(),
            playtime_seconds: 4200,
            last_played: 123,
            ..GameEntry::default()
        };
        let stale_form = GameEntry {
            name: "Renamed".into(),
            playtime_seconds: 3600,
            ..GameEntry::default()
        };
        current.apply_edit(stale_form, false);
        assert_eq!(current.name, "Renamed");
        assert_eq!(current.playtime_seconds, 4200);
        assert_eq!(current.last_played, 123);
        current.apply_edit(GameEntry::default(), true);
        assert_eq!(current.playtime_seconds, 0);
        assert_eq!(current.last_played, 123);
    }

    #[test]
    fn portable_library_and_icons_are_imported_once_without_modifying_originals() {
        let root = std::env::temp_dir().join(generate_id());
        let legacy = root.join("installation");
        let user = root.join("user-data");
        let cache = root.join("user-cache");
        fs::create_dir_all(legacy.join("icons_cache")).unwrap();
        let icon = legacy.join("icons_cache").join("game.png");
        fs::write(&icon, b"cached icon").unwrap();
        let mut original = LauncherData::default();
        original.games.push(GameEntry {
            id: "g1".into(),
            name: "Game".into(),
            exe_path: "game.exe".into(),
            logo_path: icon.to_string_lossy().into_owned(),
            playtime_seconds: 42,
            ..GameEntry::default()
        });
        save_data_atomic(&legacy.join("games.json"), &original).unwrap();
        let state = AppState::from_directories(&user, &cache, &legacy).unwrap();
        let imported = load_data(&state.data_path).unwrap();
        assert_eq!(imported.games[0].playtime_seconds, 42);
        assert_eq!(
            Path::new(&imported.games[0].logo_path),
            cache.join("icons_cache/game.png").as_path()
        );
        assert_eq!(
            fs::read(&imported.games[0].logo_path).unwrap(),
            b"cached icon"
        );
        assert_eq!(
            load_data(&legacy.join("games.json")).unwrap().games[0].logo_path,
            original.games[0].logo_path
        );
        assert!(icon.is_file());
        state
            .update(|data| data.games[0].name = "New user value".into())
            .unwrap();
        let reopened = AppState::from_directories(&user, &cache, &legacy).unwrap();
        assert_eq!(
            reopened.data.lock().unwrap().games[0].name,
            "New user value"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn invalid_migration_never_creates_an_empty_replacement() {
        let root = std::env::temp_dir().join(generate_id());
        let legacy = root.join("installation");
        let user = root.join("user");
        fs::create_dir_all(&legacy).unwrap();
        fs::write(legacy.join("games.json"), "{invalid").unwrap();
        assert!(AppState::from_directories(&user, &root.join("cache"), &legacy).is_err());
        assert!(!user.join("games.json").exists());
        assert_eq!(
            fs::read_to_string(legacy.join("games.json")).unwrap(),
            "{invalid"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn fresh_install_uses_user_storage_without_writing_to_the_installation() {
        let root = std::env::temp_dir().join(generate_id());
        let legacy = root.join("absent-installation");
        let user = root.join("user");
        let state = AppState::from_directories(&user, &root.join("cache"), &legacy).unwrap();
        state.update(|data| data.settings.ui_muted = true).unwrap();
        assert!(
            load_data(&user.join("games.json"))
                .unwrap()
                .settings
                .ui_muted
        );
        assert!(!legacy.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn pruning_drops_unreferenced_icons_and_keeps_live_ones() {
        let root = std::env::temp_dir().join(generate_id());
        let cache = root.join("user-cache");
        let icons = cache.join("icons_cache");
        fs::create_dir_all(&icons).unwrap();
        let keep = icons.join("keep.png");
        let drop = icons.join("drop.png");
        fs::write(&keep, b"keep").unwrap();
        fs::write(&drop, b"drop").unwrap();

        let state = AppState::from_directories(&root.join("user"), &cache, &root.join("absent"))
            .unwrap();
        state
            .update(|data| {
                data.games.push(GameEntry {
                    id: "g1".into(),
                    name: "Game".into(),
                    exe_path: "game.exe".into(),
                    logo_path: keep.to_string_lossy().into_owned(),
                    ..GameEntry::default()
                });
            })
            .unwrap();

        state.prune_icon_cache();
        assert!(keep.is_file(), "an icon in use must survive pruning");
        assert!(!drop.exists(), "an orphaned icon must be removed");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn generated_ids_are_unique() {
        let ids: HashSet<String> = (0..1000).map(|_| generate_id()).collect();
        assert_eq!(ids.len(), 1000);
    }
}
