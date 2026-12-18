use crate::state::{GameEntry, LauncherData, Settings};
use crate::windows_ops;
use std::path::{Path, PathBuf};

/// Validate all configuration before a switch is allowed to stop the current game.
pub(crate) struct LaunchPlan {
    pub game: GameEntry,
    pub settings: Settings,
    pub exe_path: PathBuf,
    pub work_dir: PathBuf,
    pub args: Vec<String>,
    pub tracked_exe: Option<PathBuf>,
}

impl LaunchPlan {
    pub fn prepare(data: &LauncherData, game_id: &str) -> Result<Self, String> {
        let game = data
            .games
            .iter()
            .find(|game| game.id == game_id)
            .cloned()
            .ok_or_else(|| "Game not found.".to_string())?;
        let exe_path = resolve_executable(&game.exe_path)?;
        let work_dir = if game.working_dir.trim().is_empty() {
            exe_path
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .to_path_buf()
        } else {
            std::fs::canonicalize(game.working_dir.trim())
                .map_err(|e| format!("Working directory not found: {}: {e}", game.working_dir))?
        };
        if !work_dir.is_dir() {
            return Err(format!(
                "Working directory not found: {}",
                work_dir.display()
            ));
        }
        let args = windows_ops::parse_args(&game.args)?;
        let tracked_exe = if game.tracked_exe_path.trim().is_empty() {
            None
        } else {
            let target = resolve_executable(&game.tracked_exe_path)?;
            if target
                .to_string_lossy()
                .eq_ignore_ascii_case(&exe_path.to_string_lossy())
            {
                None
            } else {
                #[cfg(not(target_os = "windows"))]
                return Err(
                    "Tracking a separate game executable is only supported on Windows.".into(),
                );
                #[cfg(target_os = "windows")]
                {
                    if windows_ops::find_process_by_path(&target)?.is_some() {
                        return Err("The actual game executable is already running. Open T-BAR to attach to it first.".into());
                    }
                    Some(target)
                }
            }
        };
        Ok(Self {
            game,
            settings: data.settings.clone(),
            exe_path,
            work_dir,
            args,
            tracked_exe,
        })
    }
}

fn resolve_executable(value: &str) -> Result<PathBuf, String> {
    let path = Path::new(value.trim());
    if !path.is_file() {
        return Err(format!("Executable not found: {}", path.display()));
    }
    if value.contains('\0') {
        return Err("Executable paths cannot contain a null character.".into());
    }
    std::fs::canonicalize(path).map_err(|e| format!("Could not resolve {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::generate_id;

    #[test]
    fn validates_every_target_field_before_launch() {
        let dir = std::env::temp_dir().join(generate_id());
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("game.exe");
        std::fs::write(&exe, "test executable placeholder").unwrap();
        let mut data = LauncherData::default();
        data.games.push(GameEntry {
            id: "game".into(),
            name: "Game".into(),
            exe_path: exe.to_string_lossy().into_owned(),
            ..GameEntry::default()
        });
        assert!(LaunchPlan::prepare(&data, "missing").is_err());
        let plan = LaunchPlan::prepare(&data, "game").unwrap();
        assert!(plan.exe_path.is_absolute());
        assert!(plan.work_dir.is_absolute());
        data.games[0].tracked_exe_path = data.games[0].exe_path.clone();
        assert!(LaunchPlan::prepare(&data, "game")
            .unwrap()
            .tracked_exe
            .is_none());
        data.games[0].tracked_exe_path.clear();
        data.games[0].working_dir = dir.join("missing").to_string_lossy().into_owned();
        assert!(LaunchPlan::prepare(&data, "game").is_err());
        data.games[0].working_dir.clear();
        data.games[0].args = "--name \"unfinished".into();
        assert!(LaunchPlan::prepare(&data, "game").is_err());
        data.games[0].args.clear();
        data.games[0].tracked_exe_path = dir.join("missing.exe").to_string_lossy().into_owned();
        assert!(LaunchPlan::prepare(&data, "game").is_err());
        data.games[0].tracked_exe_path.clear();
        std::fs::remove_file(exe).unwrap();
        assert!(LaunchPlan::prepare(&data, "game").is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
