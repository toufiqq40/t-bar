//! Validated launch plan + path matching + handoff timing rules (pure logic).
//!
//! Everything here runs before anything is stopped, matching the Safe Game Switching rule:
//! validate target exe, working dir, args, and optional tracked exe FIRST.

use std::path::{Path, PathBuf};

use crate::model::Game;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchPlan {
    pub exe: PathBuf,
    pub working_dir: PathBuf,
    pub args: String,
    pub tracked_exe: Option<PathBuf>,
}

/// Compare executable paths ignoring case, surrounding quotes, and `/` vs `\` separators.
pub fn same_exe_path(a: &str, b: &str) -> bool {
    normalize_exe_path(a) == normalize_exe_path(b)
}

pub fn normalize_exe_path(p: &str) -> String {
    p.trim()
        .trim_matches('"')
        .replace('/', "\\")
        .to_lowercase()
}

fn check_exe_file(label: &str, p: &str) -> Result<PathBuf, String> {
    let s = p.trim().trim_matches('"');
    if s.is_empty() {
        return Err(format!("{label}: please enter or Browse for a file."));
    }
    if !(s.len() >= 4 && s.as_bytes()[s.len() - 4..].eq_ignore_ascii_case(b".exe")) {
        return Err(format!("{label} must be a .exe program:\n{s}"));
    }
    let pb = PathBuf::from(s);
    if !pb.is_file() {
        return Err(format!("{label} was not found on your PC:\n{s}"));
    }
    Ok(pb)
}

/// Full validation used on Launch (and BEFORE killing the currently running game on a switch).
pub fn validate_launch(game: &Game) -> Result<LaunchPlan, String> {
    if game.exe_path.trim().is_empty() {
        return Err(format!("\"{}\" has no Game Executable set.\nUse Edit to choose its .exe first.", game.name));
    }
    let exe = check_exe_file("Game Executable", &game.exe_path)?;

    // Working directory: default to the executable's folder.
    let working_dir = match game.working_dir.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(dir) => {
            let pb = PathBuf::from(dir.trim_matches('"'));
            if !pb.is_dir() {
                return Err(format!("Working Directory folder does not exist:\n{}", pb.display()));
            }
            pb
        }
        None => exe
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from(".")),
    };

    let args = game.args.as_deref().unwrap_or("").trim().to_string();

    let tracked_exe = match game.tracked_exe_path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(t) => Some(check_exe_file("Actual Game Executable", t)?),
        None => None,
    };

    Ok(LaunchPlan { exe, working_dir, args, tracked_exe })
}

/// Path that identifies the real game process for tracking ("target must not already be running").
pub fn target_exe_for_tracking(game: &Game) -> Option<PathBuf> {
    game.tracked_exe_path
        .as_deref()
        .map(|s| s.trim().trim_matches('"'))
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            let s = game.exe_path.trim().trim_matches('"');
            if s.is_empty() { None } else { Some(PathBuf::from(s)) }
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;
    use std::fs;

    #[test]
    fn path_comparison_is_case_and_separator_insensitive() {
        assert!(same_exe_path(r"C:\Games\Halo\Halo.exe", r"c:\games\halo\halo.EXE"));
        assert!(same_exe_path(r#""C:\Games\a\b.exe""#, "c:/games/a/b.exe"));
        assert!(same_exe_path("  D:\\x.exe  ", "d:\\X.EXE"));
        assert!(!same_exe_path(r"C:\Games\a.exe", r"C:\Games\ab.exe"));
        assert!(!same_exe_path(r"C:\Games1\a.exe", r"C:\Games\a.exe"));
    }

    #[test]
    fn missing_exe_fails_validation() {
        let g = Game::new("Ghost", r"Z:\no\such\game.exe");
        assert!(validate_launch(&g).is_err());
        let empty = Game::new("Empty", "   ");
        assert!(validate_launch(&empty).unwrap_err().contains("no Game Executable"));
    }

    #[test]
    fn non_exe_extension_is_rejected() {
        let t = TempDir::new("launch");
        let txt = t.path().join("game.txt");
        fs::write(&txt, b"not an exe").unwrap();
        let g = Game::new("Bad", txt.to_string_lossy());
        assert!(validate_launch(&g).unwrap_err().contains(".exe"));
    }

    #[test]
    fn valid_plan_defaults_working_dir_and_keeps_args() {
        let t = TempDir::new("launchok");
        let exe = t.path().join("my game.exe");
        fs::write(&exe, b"MZ").unwrap();
        let mut g = Game::new("My Game", exe.to_string_lossy());
        g.args = Some(" -windowed -novid ".into());
        let plan = validate_launch(&g).unwrap();
        assert_eq!(plan.exe, exe);
        assert_eq!(plan.working_dir, t.path());
        assert_eq!(plan.args, "-windowed -novid");
        assert_eq!(plan.tracked_exe, None);
    }

    #[test]
    fn invalid_working_dir_and_tracked_exe_are_reported_before_kill() {
        let t = TempDir::new("switchval");
        let exe = t.path().join("g.exe");
        fs::write(&exe, b"MZ").unwrap();
        let mut g = Game::new("G", exe.to_string_lossy());
        g.working_dir = Some(r"Z:\missing\dir".into());
        assert!(validate_launch(&g).unwrap_err().contains("Working Directory"));

        g.working_dir = None;
        g.tracked_exe_path = Some(r"Z:\missing\real_game.exe".into());
        assert!(validate_launch(&g).unwrap_err().contains("Actual Game Executable"));
    }

    #[test]
    fn tracking_target_prefers_tracked_exe() {
        let mut g = Game::new("LauncherGame", r"C:\L\launcher.exe");
        assert_eq!(target_exe_for_tracking(&g), Some(PathBuf::from(r"C:\L\launcher.exe")));
        g.tracked_exe_path = Some(r"C:\L\bin\real.exe".into());
        assert_eq!(target_exe_for_tracking(&g), Some(PathBuf::from(r"C:\L\bin\real.exe")));
    }
}
