//! Fail-safe HidHide integration for controller isolation while the Game Bar is open.
//!
//! Safety layers (prevents a controller from ever staying permanently hidden):
//! 1. Silent no-op if `HidHideCLI.exe` is not installed.
//! 2. Whitelists the running `T-BAR.exe` via `--app-reg` BEFORE cloaking; refuses to cloak if registration fails.
//! 3. Respects existing user cloaking: if HidHide is already active (e.g. DS4Windows), T-BAR does not modify it.
//! 4. Writes `hidhide_journal.json` BEFORE `--cloak-on` and clears it after `--cloak-off`.
//! 5. Spawns a tiny hidden detached watchdog process that waits for `T-BAR.exe`'s PID to exit;
//!    if T-BAR dies unexpectedly (crash / Task Manager End Task / `taskkill /F`) while the journal
//!    still exists, the watchdog automatically runs `HidHideCLI.exe --cloak-off` and removes the journal.
//! 6. Emergency synchronous uncloak hooks in `WM_DESTROY` and the panic handler, plus startup recovery
//!    if a journal survived a power loss or BSOD.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const JOURNAL_FILE: &str = "hidhide_journal.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HidHideJournal {
    pub cli_path: String,
    pub exe_path: String,
    pub session_id: u64,
}

pub fn journal_path(data_dir: &Path) -> PathBuf {
    data_dir.join(JOURNAL_FILE)
}

pub fn write_journal(data_dir: &Path, entry: &HidHideJournal) -> std::io::Result<()> {
    fs::create_dir_all(data_dir)?;
    let json = serde_json::to_string_pretty(entry).unwrap_or_default();
    fs::write(journal_path(data_dir), json)
}

pub fn read_journal(data_dir: &Path) -> Option<HidHideJournal> {
    let text = fs::read_to_string(journal_path(data_dir)).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn clear_journal(data_dir: &Path) {
    let _ = fs::remove_file(journal_path(data_dir));
}

/// Pure parser for `HidHideCLI.exe --cloak-state` output.
/// Returns `Some(true)` if cloaking is active, `Some(false)` if inactive, `None` if unrecognized.
pub fn parse_cloak_state(output: &str) -> Option<bool> {
    let lower = output.to_lowercase();
    if lower.contains("on") || lower.contains("true") || lower.contains("enabled") || lower.contains("active") {
        // Distinguish "inactive" / "disabled" which contain "active"/"enabled" substrings.
        if lower.contains("inactive") || lower.contains("disabled") {
            return Some(false);
        }
        return Some(true);
    }
    if lower.contains("off") || lower.contains("false") || lower.contains("inactive") || lower.contains("disabled") {
        return Some(false);
    }
    None
}

#[cfg(windows)]
pub mod win32 {
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::Mutex;

    use super::{clear_journal, parse_cloak_state, read_journal, write_journal, HidHideJournal};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const DETACHED_PROCESS: u32 = 0x0000_0008;

    static CLOAKED_BY_US: AtomicBool = AtomicBool::new(false);
    static SESSION_COUNTER: AtomicU64 = AtomicU64::new(1);
    static ACTIVE_CLI: Mutex<Option<String>> = Mutex::new(None);
    static ACTIVE_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

    /// Locate `HidHideCLI.exe` if installed.
    pub fn find_cli() -> Option<PathBuf> {
        let candidates = [
            r"C:\Program Files\Nefarius Software Solutions\HidHide\x64\HidHideCLI.exe",
            r"C:\Program Files\Nefarius Software Solutions\HidHide\HidHideCLI.exe",
            r"C:\Program Files (x86)\Nefarius Software Solutions\HidHide\x64\HidHideCLI.exe",
        ];
        for c in candidates {
            let p = PathBuf::from(c);
            if p.is_file() {
                return Some(p);
            }
        }
        None
    }

    fn run_cli(cli: &Path, args: &[&str]) -> Result<String, String> {
        let out = Command::new(cli)
            .args(args)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("HidHideCLI failed: {e}"))?;
        let text = format!(
            "{} {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        if out.status.success() {
            Ok(text.trim().to_string())
        } else {
            Err(text.trim().to_string())
        }
    }

    /// Spawn a tiny detached watchdog that waits for T-BAR's PID to terminate.
    /// If the journal file still exists (meaning T-BAR crashed or was force-killed),
    /// it automatically turns cloaking off and deletes the journal.
    fn spawn_watchdog(cli: &Path, data_dir: &Path, session_id: u64) {
        let pid = std::process::id();
        let cli_esc = cli.to_string_lossy().replace('\'', "''");
        let jpath = super::journal_path(data_dir);
        let j_esc = jpath.to_string_lossy().replace('\'', "''");
        let needle = format!("\"session_id\": {session_id}");
        let script = format!(
            "Wait-Process -Id {pid} -ErrorAction SilentlyContinue; \
             if (Test-Path -LiteralPath '{j_esc}') {{ \
               $raw = Get-Content -LiteralPath '{j_esc}' -Raw -ErrorAction SilentlyContinue; \
               if ($raw -like '*{needle}*') {{ \
                 & '{cli_esc}' --cloak-off | Out-Null; \
                 Remove-Item -LiteralPath '{j_esc}' -Force -ErrorAction SilentlyContinue; \
               }} \
             }}"
        );
        let _ = Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &script])
            .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS)
            .spawn();
    }

    /// Startup recovery: if a journal exists from a prior crash/power-loss, immediately uncloak.
    pub fn recover_at_startup(data_dir: &Path) {
        if let Some(entry) = read_journal(data_dir) {
            let cli = PathBuf::from(&entry.cli_path);
            let cli_to_use = if cli.is_file() { Some(cli) } else { find_cli() };
            if let Some(c) = cli_to_use {
                let _ = run_cli(&c, &["--cloak-off"]);
            }
            clear_journal(data_dir);
        }
    }

    /// Called when the Game Bar opens (run on a background thread so UI never stalls).
    /// Silently does nothing if HidHide is not installed or if already cloaked by the user.
    pub fn cloak_on_if_available(data_dir: &Path) {
        if CLOAKED_BY_US.load(Ordering::SeqCst) {
            return;
        }
        let Some(cli) = find_cli() else { return };
        let Ok(cur_exe) = std::env::current_exe() else { return };

        // Respect user's existing HidHide state (do not steal or turn off DS4Windows cloaking).
        if let Ok(state_out) = run_cli(&cli, &["--cloak-state"]) {
            if parse_cloak_state(&state_out) == Some(true) {
                return;
            }
        }

        // Always whitelist T-BAR BEFORE enabling cloak; refuse to cloak if this fails.
        let exe_arg = cur_exe.to_string_lossy().into_owned();
        if run_cli(&cli, &["--app-reg", &exe_arg]).is_err() {
            return;
        }

        let sid = SESSION_COUNTER.fetch_add(1, Ordering::SeqCst);
        let entry = HidHideJournal {
            cli_path: cli.to_string_lossy().into_owned(),
            exe_path: exe_arg,
            session_id: sid,
        };
        if write_journal(data_dir, &entry).is_err() {
            return;
        }

        if let Ok(mut g) = ACTIVE_CLI.lock() {
            *g = Some(entry.cli_path.clone());
        }
        if let Ok(mut g) = ACTIVE_DIR.lock() {
            *g = Some(data_dir.to_path_buf());
        }

        spawn_watchdog(&cli, data_dir, sid);

        if run_cli(&cli, &["--cloak-on"]).is_ok() {
            CLOAKED_BY_US.store(true, Ordering::SeqCst);
        } else {
            clear_journal(data_dir);
        }
    }

    /// Uncloak if (and only if) T-BAR itself turned cloaking on.
    /// Safe to call multiple times from any thread.
    pub fn uncloak_sync() {
        let was_cloaked = CLOAKED_BY_US.swap(false, Ordering::SeqCst);
        let cli_opt = ACTIVE_CLI.lock().ok().and_then(|mut g| g.take()).map(PathBuf::from);
        let dir_opt = ACTIVE_DIR.lock().ok().and_then(|mut g| g.take());

        let has_journal = dir_opt.as_deref().and_then(read_journal).is_some();
        if !was_cloaked && !has_journal {
            return;
        }

        let cli = cli_opt.filter(|p| p.is_file()).or_else(find_cli);
        if let Some(c) = cli {
            let _ = run_cli(&c, &["--cloak-off"]);
        }
        if let Some(d) = dir_opt {
            clear_journal(&d);
        }
    }

    /// Non-blocking uncloak for smooth Game Bar close animation.
    pub fn uncloak_async() {
        if !CLOAKED_BY_US.load(Ordering::SeqCst) {
            return;
        }
        std::thread::spawn(|| {
            uncloak_sync();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cloak_state_output() {
        assert_eq!(parse_cloak_state("off"), Some(false));
        assert_eq!(parse_cloak_state("on"), Some(true));
        assert_eq!(parse_cloak_state("Cloaking is currently inactive"), Some(false));
        assert_eq!(parse_cloak_state("Cloaking is currently active"), Some(true));
        assert_eq!(parse_cloak_state("false"), Some(false));
        assert_eq!(parse_cloak_state("true"), Some(true));
        assert_eq!(parse_cloak_state(""), None);
    }

    #[test]
    fn journal_round_trip() {
        let dir = std::env::temp_dir().join(format!("tbar_hh_test_{}", std::process::id()));
        let entry = HidHideJournal {
            cli_path: r"C:\HidHide\HidHideCLI.exe".into(),
            exe_path: r"C:\T-BAR.exe".into(),
            session_id: 42,
        };
        write_journal(&dir, &entry).unwrap();
        assert_eq!(read_journal(&dir), Some(entry));
        clear_journal(&dir);
        assert_eq!(read_journal(&dir), None);
        let _ = fs::remove_dir_all(&dir);
    }
}
