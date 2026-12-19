use crate::state::Settings;
use crate::windows_ops::{self, ProcessIdentity};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Default)]
pub struct OverlayStatus {
    pub rtss_running: bool,
    pub owned_running: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolKind {
    Afterburner,
    Rtss,
}

impl ToolKind {
    const ALL: [Self; 2] = [Self::Afterburner, Self::Rtss];

    fn configured_path(self, settings: &Settings) -> &str {
        match self {
            Self::Afterburner => settings.afterburner_path.trim(),
            Self::Rtss => settings.rtss_path.trim(),
        }
    }

    fn default_name(self) -> &'static str {
        match self {
            Self::Afterburner => "MSIAfterburner.exe",
            Self::Rtss => "RTSS.exe",
        }
    }

    fn display_name(self) -> &'static str {
        match self {
            Self::Afterburner => "MSI Afterburner",
            Self::Rtss => "RTSS",
        }
    }

    fn args(self) -> &'static [&'static str] {
        match self {
            Self::Afterburner => &["-m"],
            Self::Rtss => &[],
        }
    }
}

#[derive(Debug)]
struct OwnedTool {
    kind: ToolKind,
    identity: ProcessIdentity,
    path: PathBuf,
}

#[derive(Default)]
struct OverlayState {
    owned: Vec<OwnedTool>,
}

pub struct OverlayManager {
    state: Mutex<OverlayState>,
    cleanup_generation: AtomicU64,
}

impl OverlayManager {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(OverlayState::default()),
            cleanup_generation: AtomicU64::new(0),
        }
    }

    pub fn cancel_cleanup(&self) {
        self.cleanup_generation.fetch_add(1, Ordering::SeqCst);
    }

    pub fn begin_cleanup(&self) -> u64 {
        self.cleanup_generation.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub fn cleanup_is_current(&self, generation: u64) -> bool {
        self.cleanup_generation.load(Ordering::SeqCst) == generation
    }

    fn find_running(
        &self,
        kind: ToolKind,
        settings: &Settings,
    ) -> Result<Option<ProcessIdentity>, String> {
        let configured = kind.configured_path(settings);
        if configured.is_empty() {
            return windows_ops::find_process_by_name(kind.default_name());
        }
        let path = Path::new(configured);
        if path.is_file() {
            windows_ops::find_process_by_path(path)
        } else {
            Ok(None)
        }
    }

    fn ensure_tool(
        &self,
        state: &mut OverlayState,
        kind: ToolKind,
        settings: &Settings,
    ) -> Result<(), String> {
        let configured = kind.configured_path(settings);
        if configured.is_empty() {
            return Ok(());
        }
        let path = Path::new(configured);
        if !path.is_file() {
            return Err(format!(
                "{} was not found at {}",
                kind.display_name(),
                path.display()
            ));
        }

        if self.find_running(kind, settings)?.is_some() {
            // Existing processes are not owned; retain any owned records for cleanup.
            return Ok(());
        }

        let (identity, canonical) = windows_ops::spawn_tool(path, kind.args())?;
        state.owned.push(OwnedTool {
            kind,
            identity,
            path: canonical,
        });
        Ok(())
    }

    /// Starts missing configured tools. Existing tools are never marked as owned.
    pub fn ensure_running(&self, settings: &Settings) -> Result<(), String> {
        self.cancel_cleanup();
        let mut state = self.state.lock().map_err(|e| e.to_string())?;
        let mut errors = Vec::new();
        for kind in ToolKind::ALL {
            if let Err(e) = self.ensure_tool(&mut state, kind, settings) {
                errors.push(e);
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }

    pub fn status(&self, settings: &Settings) -> Result<OverlayStatus, String> {
        let mut state = self.state.lock().map_err(|e| e.to_string())?;
        let rtss_running = self.find_running(ToolKind::Rtss, settings)?.is_some();

        let mut retained = Vec::new();
        let mut errors = Vec::new();
        for tool in state.owned.drain(..) {
            match windows_ops::process_matches(tool.identity, &tool.path) {
                Ok(true) => retained.push(tool),
                Ok(false) => {}
                Err(e) => {
                    errors.push(e);
                    retained.push(tool);
                }
            }
        }
        state.owned = retained;
        let status = OverlayStatus {
            rtss_running,
            owned_running: !state.owned.is_empty(),
        };
        if errors.is_empty() {
            Ok(status)
        } else {
            Err(errors.join("; "))
        }
    }

    /// Closes only processes started by T-BAR and still matching their original path.
    /// Closes the overlay tools T-BAR manages: every tool it started plus
    /// any currently running instance that matches the configured path (or
    /// the default tool name), so RTSS and MSI Afterburner are closed after
    /// a game even when T-BAR did not launch them itself.
    pub fn close_owned(&self, settings: &Settings) -> Result<(), String> {
        self.cancel_cleanup();
        let mut state = self.state.lock().map_err(|e| e.to_string())?;
        let owned = std::mem::take(&mut state.owned);
        let mut retained = Vec::new();
        let mut errors = Vec::new();
        let mut closed_pids: Vec<u32> = Vec::new();

        for tool in owned {
            match windows_ops::process_matches(tool.identity, &tool.path) {
                Ok(false) => {}
                Ok(true) => {
                    if let Err(e) =
                        windows_ops::kill_process_tree(tool.identity, Duration::from_secs(5))
                    {
                        errors.push(format!(
                            "Could not close {} (PID {}): {e}",
                            tool.kind.display_name(),
                            tool.identity.pid
                        ));
                        retained.push(tool);
                    } else {
                        closed_pids.push(tool.identity.pid);
                    }
                }
                Err(e) => {
                    errors.push(e);
                    retained.push(tool);
                }
            }
        }

        // Tools that were already running when T-BAR saw them are not in
        // the owned list, but they are still T-BAR's configured tools:
        // close them too. kill_process_tree re-verifies the identity
        // (PID + creation time) before signalling anything.
        for kind in ToolKind::ALL {
            match self.find_running(kind, settings) {
                Ok(Some(identity)) if !closed_pids.contains(&identity.pid) => {
                    if let Err(e) =
                        windows_ops::kill_process_tree(identity, Duration::from_secs(5))
                    {
                        errors.push(format!(
                            "Could not close {} (PID {}): {e}",
                            kind.display_name(),
                            identity.pid
                        ));
                    }
                }
                Ok(_) => {}
                Err(e) => errors.push(e),
            }
        }
        state.owned = retained;

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::OverlayManager;

    #[test]
    fn a_new_cleanup_generation_invalidates_older_timers() {
        let manager = OverlayManager::new();
        let old = manager.begin_cleanup();
        assert!(manager.cleanup_is_current(old));
        manager.cancel_cleanup();
        assert!(!manager.cleanup_is_current(old));
        let new = manager.begin_cleanup();
        assert!(manager.cleanup_is_current(new));
        assert!(!manager.cleanup_is_current(old));
    }
}
