//! Auto-Start with Windows through Task Scheduler.
//!
//! The Registry `Run` key is NOT used: Windows silently blocks it for `requireAdministrator` apps.
//! A scheduled task with `/RL HIGHEST` at logon starts T-BAR elevated, without a UAC prompt.

use std::path::Path;

pub const TASK_NAME: &str = "T-BAR";

/// `schtasks /Create /TN "T-BAR" /TR "\"<exe>\" --minimized" /SC ONLOGON /RL HIGHEST /F`
pub fn create_args(task: &str, exe: &Path) -> Vec<String> {
    vec![
        "/Create".into(),
        "/TN".into(),
        task.into(),
        "/TR".into(),
        // The inner quotes keep paths with spaces working; std adds the outer escaping.
        format!("\"{}\" --minimized", exe.display()),
        "/SC".into(),
        "ONLOGON".into(),
        "/RL".into(),
        "HIGHEST".into(),
        "/F".into(),
    ]
}

/// `schtasks /Delete /TN "T-BAR" /F`
pub fn delete_args(task: &str) -> Vec<String> {
    vec!["/Delete".into(), "/TN".into(), task.into(), "/F".into()]
}

/// `schtasks /Query /TN "T-BAR"` (exit code 0 = task exists)
pub fn query_args(task: &str) -> Vec<String> {
    vec!["/Query".into(), "/TN".into(), task.into()]
}

#[cfg(windows)]
fn run_schtasks_status(args: &[String]) -> Result<(Option<i32>, String), String> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = Command::new("schtasks")
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("could not run schtasks: {e}"))?;
    let text = format!("{} {}", String::from_utf8_lossy(&out.stderr), String::from_utf8_lossy(&out.stdout));
    Ok((out.status.code(), text.trim().to_string()))
}

#[cfg(windows)]
fn run_schtasks(args: &[String]) -> Result<(), String> {
    let (code, text) = run_schtasks_status(args)?;
    if code == Some(0) {
        Ok(())
    } else {
        Err(text)
    }
}

#[cfg(not(windows))]
fn run_schtasks(_args: &[String]) -> Result<(), String> {
    Err("Task Scheduler is only available on Windows".to_string())
}

#[cfg(windows)]
fn query_task_exists(task: &str) -> Result<bool, String> {
    let (code, text) = run_schtasks_status(&query_args(task))?;
    match code {
        Some(0) => Ok(true),
        Some(1) => {
            // schtasks returns exit code 1 when the task is not found (or access denied).
            let low = text.to_ascii_lowercase();
            if low.contains("access is denied") || low.contains("0x80070005") {
                Err(text)
            } else {
                Ok(false)
            }
        }
        _ => Err(text),
    }
}

pub fn is_enabled_named(task: &str) -> bool {
    run_schtasks(&query_args(task)).is_ok()
}

/// True when `exe` lives inside Cargo's build directory (`target\debug` or `target\release`).
/// Auto-Start should only be registered from the final deployed build EXE.
pub fn is_dev_target_path(exe: &Path) -> bool {
    let norm = exe.to_string_lossy().replace('/', "\\").to_lowercase();
    let parts: Vec<&str> = norm.split('\\').filter(|s| !s.is_empty()).collect();
    for i in 0..parts.len() {
        if parts[i] == "target" {
            if matches!(parts.get(i + 1).copied(), Some("debug" | "release")) {
                if let Some(name) = parts.last() {
                    if *name == "t-bar.exe" {
                        return true;
                    }
                }
            }
            if let Some(triple) = parts.get(i + 1).copied() {
                if triple.contains("windows") && matches!(parts.get(i + 2).copied(), Some("debug" | "release")) {
                    return true;
                }
            }
        }
    }
    false
}

/// Reject registering Auto-Start from a temporary Cargo build folder.
pub fn validate_final_exe(exe: &Path) -> Result<(), String> {
    if is_dev_target_path(exe) {
        return Err(format!(
            "Auto-Start can only be enabled from the final T-BAR.exe (not a build folder):\n{}",
            exe.display()
        ));
    }
    Ok(())
}

pub fn enable_named(task: &str, exe: &Path) -> Result<(), String> {
    validate_final_exe(exe)?;
    run_schtasks(&create_args(task, exe)).map_err(|e| format!("Could not enable auto-start: {e}"))
}

pub fn disable_named(task: &str) -> Result<(), String> {
    #[cfg(not(windows))]
    {
        let _ = task;
        return Err("Auto-start is only supported on Windows.".to_string());
    }
    #[cfg(windows)]
    match run_schtasks(&delete_args(task)) {
        Ok(()) => Ok(()),
        // Only treat as success if schtasks actually runs and confirms the task is absent.
        Err(e) => match query_task_exists(task) {
            Ok(false) => Ok(()),
            Ok(true) => Err(format!("Could not disable auto-start: {e}")),
            Err(qe) => Err(format!("Could not disable auto-start: {e} (query failed: {qe})")),
        },
    }
}

pub fn is_enabled() -> bool {
    is_enabled_named(TASK_NAME)
}

pub fn enable(exe: &Path) -> Result<(), String> {
    enable_named(TASK_NAME, exe)
}

pub fn disable() -> Result<(), String> {
    disable_named(TASK_NAME)
}

/// Make the real task match the saved setting.
pub fn apply(enabled: bool, exe: &Path) -> Result<(), String> {
    if enabled {
        enable(exe)
    } else {
        disable()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn create_command_matches_spec() {
        let exe = PathBuf::from(r"C:\T-BAR\T-BAR.exe");
        let a = create_args("T-BAR", &exe);
        assert_eq!(
            a,
            vec!["/Create", "/TN", "T-BAR", "/TR", "\"C:\\T-BAR\\T-BAR.exe\" --minimized", "/SC", "ONLOGON", "/RL", "HIGHEST", "/F"]
        );
    }

    #[test]
    fn path_with_spaces_stays_quoted() {
        let exe = PathBuf::from(r"C:\Program Files\T BAR\T-BAR.exe");
        let a = create_args("T-BAR", &exe);
        assert_eq!(a[4], "\"C:\\Program Files\\T BAR\\T-BAR.exe\" --minimized");
    }

    #[test]
    fn delete_and_query() {
        assert_eq!(delete_args("T-BAR"), vec!["/Delete", "/TN", "T-BAR", "/F"]);
        assert_eq!(query_args("T-BAR"), vec!["/Query", "/TN", "T-BAR"]);
    }

    #[test]
    fn rejects_cargo_target_dirs_for_autostart() {
        assert!(is_dev_target_path(Path::new(r"C:\Users\me\TBar\t-bar\target\release\T-BAR.exe")));
        assert!(is_dev_target_path(Path::new(r"C:\Users\me\TBar\t-bar\target\debug\T-BAR.exe")));
        assert!(is_dev_target_path(Path::new("c:/work/target/RELEASE/T-BAR.exe")));
        assert!(!is_dev_target_path(Path::new(r"C:\T-BAR\T-BAR.exe")));
        assert!(!is_dev_target_path(Path::new(r"D:\Apps\T-BAR\T-BAR.exe")));
        assert!(validate_final_exe(Path::new(r"C:\T-BAR\T-BAR.exe")).is_ok());
        assert!(validate_final_exe(Path::new(r"C:\proj\target\release\T-BAR.exe")).is_err());
    }

    #[cfg(not(windows))]
    #[test]
    fn non_windows_reports_unavailable() {
        assert!(!is_enabled());
        assert!(enable(Path::new("x")).is_err());
    }
}
