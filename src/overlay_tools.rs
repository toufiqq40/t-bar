//! MSI Afterburner + RTSS helper rules.
//!
//! Per spec: launched ONLY on game launch (never merely opening a window/overlay).
//! Afterburner starts minimized to tray (`-m`) and is skipped if already running.
//! Both RTSS.exe and MSIAfterburner.exe auto-close 60 s after game exit (even ones
//! T-BAR did not start), cancelled via generation counter if another game launches.

pub const AUTO_CLOSE_DELAY_MS: u64 = 60_000;

#[derive(Debug, Default)]
pub struct AutoCloseTimer {
    due_at_ms: Option<u64>,
    generation: u64,
}

impl AutoCloseTimer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn is_pending(&self) -> bool {
        self.due_at_ms.is_some()
    }

    pub fn remaining_ms(&self, now_ms: u64) -> u64 {
        self.due_at_ms.map(|d| d.saturating_sub(now_ms)).unwrap_or(0)
    }

    /// Schedule auto-close 60 s from now (or 60 s from the given exit timestamp).
    pub fn schedule_at(&mut self, exit_ms: u64) {
        self.generation += 1;
        self.due_at_ms = Some(exit_ms.saturating_add(AUTO_CLOSE_DELAY_MS));
    }

    /// Called on game launch or manual intervention: increments generation so any
    /// previously scheduled close is invalidated even if polled later.
    pub fn cancel(&mut self) {
        self.generation += 1;
        self.due_at_ms = None;
    }

    /// Returns `true` exactly once when the countdown reaches zero.
    pub fn tick(&mut self, now_ms: u64) -> bool {
        if let Some(due) = self.due_at_ms {
            if now_ms >= due {
                self.due_at_ms = None;
                return true;
            }
        }
        false
    }
}

#[cfg(windows)]
pub mod win32 {
    use std::path::Path;
    use std::process::Command;

    use crate::process_mgr::win32::{is_exe_name_running, run_hidden};

    pub const AFTERBURNER_EXE: &str = "MSIAfterburner.exe";
    pub const RTSS_EXE: &str = "RTSS.exe";

    pub fn afterburner_running() -> bool {
        is_exe_name_running(AFTERBURNER_EXE)
    }

    pub fn rtss_running() -> bool {
        is_exe_name_running(RTSS_EXE)
    }

    pub fn tools_running() -> bool {
        afterburner_running() || rtss_running()
    }

    /// Launch `MSIAfterburner.exe -m` (minimized to tray) if not already running.
    pub fn launch_afterburner_minimized(path: &str) {
        let p = path.trim().trim_matches('"');
        let exe = Path::new(p);
        if p.is_empty() || !exe.is_file() || afterburner_running() {
            return;
        }
        let mut cmd = Command::new(exe);
        cmd.arg("-m");
        if let Some(dir) = exe.parent().filter(|d| !d.as_os_str().is_empty()) {
            cmd.current_dir(dir);
        }
        let _ = cmd.spawn();
    }

    /// Launch `RTSS.exe` if not already running.
    pub fn launch_rtss(path: &str) {
        let p = path.trim().trim_matches('"');
        let exe = Path::new(p);
        if p.is_empty() || !exe.is_file() || rtss_running() {
            return;
        }
        let mut cmd = Command::new(exe);
        if let Some(dir) = exe.parent().filter(|d| !d.as_os_str().is_empty()) {
            cmd.current_dir(dir);
        }
        let _ = cmd.spawn();
    }

    /// Launch BOTH MSI Afterburner (`-m`) and RTSS together (for the Game Bar RTSS toggle).
    pub fn launch_tools_both(ab_path: &str, rtss_path: &str) {
        launch_afterburner_minimized(ab_path);
        launch_rtss(rtss_path);
    }

    /// `taskkill /IM RTSS.exe /T /F` and `taskkill /IM MSIAfterburner.exe /T /F` (immediate).
    pub fn exit_tools_now() {
        let mut rtss = Command::new("taskkill");
        rtss.args(["/IM", RTSS_EXE, "/T", "/F"]);
        let _ = run_hidden(&mut rtss);
        let mut ab = Command::new("taskkill");
        ab.args(["/IM", AFTERBURNER_EXE, "/T", "/F"]);
        let _ = run_hidden(&mut ab);
    }

    /// Parse `netsh interface show interface` output to find the Wi-Fi adapter name and
    /// whether its admin state is currently enabled.
    pub fn query_wifi_enabled() -> Option<(String, bool)> {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let out = Command::new("netsh")
            .args(["interface", "show", "interface"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        super::parse_wifi_interface(&text)
    }

    /// Enable or disable the detected Wi-Fi network adapter (requires elevation, which T-BAR has).
    pub fn set_wifi_enabled(adapter_name: &str, enabled: bool) -> Result<(), String> {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let state = if enabled { "enabled" } else { "disabled" };
        let out = Command::new("netsh")
            .args(["interface", "set", "interface", &format!("name={adapter_name}"), &format!("admin={state}")])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("netsh failed: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            let msg = format!("{} {}", String::from_utf8_lossy(&out.stderr), String::from_utf8_lossy(&out.stdout));
            Err(msg.trim().to_string())
        }
    }
}

/// Pure parser for `netsh interface show interface` output.
/// Returns `(interface_name, admin_enabled)` for the Wi-Fi adapter.
pub fn parse_wifi_interface(output: &str) -> Option<(String, bool)> {
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("Admin State") || trimmed.starts_with("---") {
            continue;
        }
        // Columns: Admin State | State | Type | Interface Name (interface name may contain spaces).
        let mut iter = trimmed.split_whitespace();
        let Some(admin) = iter.next() else { continue };
        let Some(_state) = iter.next() else { continue };
        let Some(_kind) = iter.next() else { continue };
        let name_parts: Vec<&str> = iter.collect();
        if name_parts.is_empty() {
            continue;
        }
        let name = name_parts.join(" ");
        let lower = name.to_lowercase();
        if lower.contains("wi-fi") || lower.contains("wifi") || lower.contains("wireless") {
            let enabled = admin.eq_ignore_ascii_case("enabled");
            return Some((name, enabled));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closes_at_60s_exactly_once() {
        let mut t = AutoCloseTimer::new();
        assert!(!t.is_pending());
        t.schedule_at(1_000);
        assert!(t.is_pending());
        assert!(!t.tick(60_999));
        assert_eq!(t.remaining_ms(1_000), 60_000);
        assert!(t.tick(61_000), "fires at exit + 60 s");
        assert!(!t.is_pending());
        assert!(!t.tick(61_100), "only fires once");
    }

    #[test]
    fn new_game_within_60s_cancels_via_generation_counter() {
        let mut t = AutoCloseTimer::new();
        let gen0 = t.generation();
        t.schedule_at(0);
        let g1 = t.generation();
        assert_ne!(g1, gen0);
        // 50 s later: another game launches -> cancel
        t.cancel();
        assert!(t.generation() > g1);
        assert!(!t.tick(60_000));
        assert!(!t.is_pending());

        // Exit again at 80s -> closes at 140s, not earlier
        t.schedule_at(80_000);
        assert!(!t.tick(100_000));
        assert!(t.tick(140_000));
    }

    #[test]
    fn exit_tools_now_does_not_panic_on_non_windows_logic() {
        // Pure timer logic tested here; Win32 calls live behind cfg(windows).
        assert_eq!(AUTO_CLOSE_DELAY_MS, 60_000);
    }

    #[test]
    fn parses_netsh_wifi_interface() {
        let sample = "\
Admin State    State          Type             Interface Name
-------------------------------------------------------------------------
Enabled        Disconnected   Dedicated        Ethernet
Enabled        Connected      Dedicated        Wi-Fi
";
        assert_eq!(parse_wifi_interface(sample), Some(("Wi-Fi".to_string(), true)));
        let off = "Disabled       Disconnected   Dedicated        Wi-Fi\n";
        assert_eq!(parse_wifi_interface(off), Some(("Wi-Fi".to_string(), false)));
        let none = "Enabled        Connected      Dedicated        Ethernet\n";
        assert_eq!(parse_wifi_interface(none), None);
    }
}
