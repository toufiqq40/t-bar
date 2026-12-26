//! Pure state machine for automatic G-Helper AC mode switching.
//!
//! No Windows API calls here — all rules and edge cases are unit-tested with `cargo test --lib`.

use std::path::Path;

pub const COOLDOWN_TEMP_C: f32 = 50.0;
pub const COOLDOWN_HOLD_MS: u64 = 3_000;
/// Wait briefly after AC returns so G-Helper finishes restoring its own AC profile first.
pub const AC_SETTLE_MS: u64 = 1_500;
/// Wait this long after sending a restore hotkey before retrying if `config.json` still hasn't updated.
pub const RESTORE_VERIFY_TIMEOUT_MS: u64 = 5_000;
/// Stop retrying in the current session after this many retries on AC (keeps `ghelper_restore.json` for next launch).
pub const MAX_RESTORE_RETRIES: u8 = 5;
pub const SAVED_MODE_FILE: &str = "ghelper_restore.json";

/// G-Helper performance modes and their config/hotkey mappings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GHelperMode {
    /// G-Helper `performance_mode = 0` (`Ctrl+Shift+Alt+F17`).
    Balanced,
    /// G-Helper `performance_mode = 1` (`Ctrl+Shift+Alt+F18`).
    Turbo,
    /// G-Helper `performance_mode = 2` (`Ctrl+Shift+Alt+F16`).
    Silent,
}

impl GHelperMode {
    pub fn from_config_int(v: i64) -> Option<Self> {
        match v {
            0 => Some(Self::Balanced),
            1 => Some(Self::Turbo),
            2 => Some(Self::Silent),
            _ => None,
        }
    }

    pub fn to_config_int(self) -> i64 {
        match self {
            Self::Balanced => 0,
            Self::Turbo => 1,
            Self::Silent => 2,
        }
    }

    pub fn hotkey_vk(self) -> u16 {
        match self {
            Self::Silent => 0x7F,   // VK_F16
            Self::Balanced => 0x80, // VK_F17
            Self::Turbo => 0x81,    // VK_F18
        }
    }
}

/// Parse the active G-Helper mode from the contents of `%APPDATA%\GHelper\config.json`.
/// Checks `performance_mode` first, then `performance_1` (AC profile) if missing.
pub fn parse_mode_from_config_json(text: &str) -> Option<GHelperMode> {
    let val: serde_json::Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
    let obj = val.as_object()?;
    for key in ["performance_mode", "performance_1"] {
        if let Some(n) = obj.get(key).and_then(|v| v.as_i64()) {
            if let Some(m) = GHelperMode::from_config_int(n) {
                return Some(m);
            }
        }
    }
    None
}

/// Load a previously persisted non-Turbo AC mode from `dir/ghelper_restore.json`.
pub fn load_saved_mode(dir: &Path) -> Option<GHelperMode> {
    let text = std::fs::read_to_string(dir.join(SAVED_MODE_FILE)).ok()?;
    let val: serde_json::Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
    let n = val.get("saved_mode")?.as_i64()?;
    match GHelperMode::from_config_int(n) {
        Some(GHelperMode::Turbo) | None => None,
        Some(mode) => Some(mode),
    }
}

/// Atomically persist a non-Turbo AC mode to `dir/ghelper_restore.json`.
/// Never writes `Turbo` so a pending restore can never be overwritten with Turbo.
pub fn save_saved_mode(dir: &Path, mode: GHelperMode) -> std::io::Result<()> {
    if mode == GHelperMode::Turbo {
        return Ok(());
    }
    let path = dir.join(SAVED_MODE_FILE);
    let tmp = dir.join(format!("{SAVED_MODE_FILE}.tmp"));
    let body = format!(r#"{{"saved_mode":{}}}"#, mode.to_config_int());
    crate::storage::write_atomic_public(&path, &tmp, body.as_bytes())
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e.to_string()))
}

/// Delete `dir/ghelper_restore.json` after the saved mode has been restored.
pub fn clear_saved_mode(dir: &Path) {
    let _ = std::fs::remove_file(dir.join(SAVED_MODE_FILE));
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GHelperAction {
    None,
    /// Save the current G-Helper AC mode and switch to Turbo (only emitted on AC).
    SaveAndSwitchTurbo,
    /// Re-apply Turbo after AC returned mid-game (saved mode already recorded).
    SwitchTurbo,
    /// Restore the saved AC mode after CPU stayed below 50 °C for 3 s (only emitted on AC).
    Restore(GHelperMode),
    /// Exhausted `MAX_RESTORE_RETRIES` without confirmation; stop retrying for now (keep persisted file).
    RestoreAbandoned,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Idle,
    Active {
        saved_mode: Option<GHelperMode>,
        turbo_applied: bool,
    },
    PendingRestore {
        mode: GHelperMode,
        below_50_since_ms: Option<u64>,
    },
    VerifyingRestore {
        mode: GHelperMode,
        sent_at_ms: u64,
        retries: u8,
    },
}

#[derive(Debug, Clone)]
pub struct GHelperController {
    state: State,
    prev_on_ac: Option<bool>,
    ac_returned_at_ms: Option<u64>,
}

impl Default for GHelperController {
    fn default() -> Self {
        Self::new()
    }
}

impl GHelperController {
    pub fn new() -> Self {
        Self {
            state: State::Idle,
            prev_on_ac: None,
            ac_returned_at_ms: None,
        }
    }

    /// True while tracking an active game session or waiting to restore a saved mode.
    pub fn is_busy(&self) -> bool {
        !matches!(self.state, State::Idle)
    }

    /// True when the controller currently needs a CPU temperature reading to check cooldown.
    pub fn needs_temp(&self, now_ms: u64, on_ac: bool) -> bool {
        on_ac && self.is_ac_settled(now_ms) && matches!(self.state, State::PendingRestore { .. })
    }

    /// If waiting to confirm that G-Helper's `config.json` reflects the restored mode, returns that mode.
    pub fn verifying_restore_mode(&self) -> Option<GHelperMode> {
        match self.state {
            State::VerifyingRestore { mode, .. } => Some(mode),
            _ => None,
        }
    }

    /// True when verifying a restore on AC and `AC_SETTLE_MS` has elapsed (safe to read `config.json`).
    pub fn should_check_restore(&self, now_ms: u64, on_ac: bool) -> Option<GHelperMode> {
        if !on_ac || !self.is_ac_settled(now_ms) {
            return None;
        }
        self.verifying_restore_mode()
    }

    /// Confirm that G-Helper's `config.json` has left `Turbo` (either showing the expected mode
    /// or another non-Turbo mode chosen manually) — only after AC has settled for `AC_SETTLE_MS`.
    /// Returns `true` when the controller transitions to `Idle` (safe to delete `ghelper_restore.json`).
    pub fn try_confirm_restore(
        &mut self,
        now_ms: u64,
        on_ac: bool,
        current_mode: Option<GHelperMode>,
    ) -> bool {
        self.update_ac(now_ms, on_ac);
        let Some(expected) = self.should_check_restore(now_ms, on_ac) else {
            return false;
        };
        if let Some(cur) = current_mode {
            if cur == expected || cur != GHelperMode::Turbo {
                self.state = State::Idle;
                return true;
            }
        }
        false
    }


    /// Seed a pending restore loaded from disk on startup (ignores `Turbo`).
    pub fn restore_pending(&mut self, mode: GHelperMode) {
        if mode != GHelperMode::Turbo {
            self.state = State::PendingRestore { mode, below_50_since_ms: None };
        }
    }

    /// Record the AC mode read from G-Helper just before switching to Turbo.
    pub fn record_saved_mode(&mut self, mode: GHelperMode) {
        if let State::Active { saved_mode, turbo_applied } = &mut self.state {
            if saved_mode.is_none() {
                *saved_mode = Some(mode);
            }
            *turbo_applied = true;
        }
    }

    fn is_ac_settled(&self, now_ms: u64) -> bool {
        match self.ac_returned_at_ms {
            Some(t) => now_ms.saturating_sub(t) >= AC_SETTLE_MS,
            None => true,
        }
    }

    fn update_ac(&mut self, now_ms: u64, on_ac: bool) {
        // Track AC loss/return edges so G-Helper gets time to restore its own AC profile first.
        match (self.prev_on_ac, on_ac) {
            (Some(true), false) => {
                // Lost AC: forget that Turbo was active on AC so returning AC re-applies it.
                self.ac_returned_at_ms = None;
                if let State::Active { turbo_applied, .. } = &mut self.state {
                    *turbo_applied = false;
                }
                if let State::PendingRestore { below_50_since_ms, .. } = &mut self.state {
                    *below_50_since_ms = None;
                }
                if let State::VerifyingRestore { sent_at_ms, .. } = &mut self.state {
                    *sent_at_ms = now_ms.saturating_sub(RESTORE_VERIFY_TIMEOUT_MS);
                }
            }
            (Some(false), true) => {
                self.ac_returned_at_ms = Some(now_ms);
            }
            _ => {}
        }
        self.prev_on_ac = Some(on_ac);
    }

    /// Advance the state machine.
    ///
    /// * `on_ac`: `true` only when Windows reports AC line online. On battery (`false`),
    ///   no mode-switch action is ever returned.
    /// * `cpu_temp_c`: latest CPU temperature in °C (only inspected during `PendingRestore` on AC).
    pub fn tick(
        &mut self,
        now_ms: u64,
        game_running: bool,
        on_ac: bool,
        cpu_temp_c: Option<f32>,
    ) -> GHelperAction {
        self.update_ac(now_ms, on_ac);

        if game_running {
            match self.state {
                State::Idle => {
                    self.state = State::Active { saved_mode: None, turbo_applied: false };
                }
                State::PendingRestore { mode, .. } | State::VerifyingRestore { mode, .. } => {
                    // A game started again before restore finished/verified: reuse the original saved mode.
                    self.state = State::Active { saved_mode: Some(mode), turbo_applied: false };
                }
                State::Active { .. } => {}
            }

            if !on_ac || !self.is_ac_settled(now_ms) {
                return GHelperAction::None;
            }

            if let State::Active { saved_mode, turbo_applied } = &mut self.state {
                if !*turbo_applied {
                    *turbo_applied = true;
                    return if saved_mode.is_none() {
                        GHelperAction::SaveAndSwitchTurbo
                    } else {
                        GHelperAction::SwitchTurbo
                    };
                }
            }
            return GHelperAction::None;
        }

        // Game is NOT running.
        match self.state {
            State::Idle => GHelperAction::None,
            State::Active { saved_mode: None, .. } => {
                // Started and closed on battery (never saved an AC mode): nothing to restore.
                self.state = State::Idle;
                GHelperAction::None
            }
            State::Active { saved_mode: Some(mode), .. } => {
                if mode == GHelperMode::Turbo {
                    // Original mode was already Turbo: nothing to restore.
                    self.state = State::Idle;
                    return GHelperAction::None;
                }
                self.state = State::PendingRestore { mode, below_50_since_ms: None };
                self.eval_restore(now_ms, on_ac, cpu_temp_c)
            }
            State::PendingRestore { .. } => self.eval_restore(now_ms, on_ac, cpu_temp_c),
            State::VerifyingRestore { mode, sent_at_ms, retries } => {
                if !on_ac || !self.is_ac_settled(now_ms) {
                    return GHelperAction::None;
                }
                if now_ms.saturating_sub(sent_at_ms) >= RESTORE_VERIFY_TIMEOUT_MS {
                    if retries >= MAX_RESTORE_RETRIES {
                        self.state = State::Idle;
                        return GHelperAction::RestoreAbandoned;
                    }
                    self.state = State::VerifyingRestore { mode, sent_at_ms: now_ms, retries: retries + 1 };
                    return GHelperAction::Restore(mode);
                }
                GHelperAction::None
            }
        }
    }

    fn eval_restore(
        &mut self,
        now_ms: u64,
        on_ac: bool,
        cpu_temp_c: Option<f32>,
    ) -> GHelperAction {
        let ac_ready = on_ac && self.is_ac_settled(now_ms);
        let State::PendingRestore { mode, below_50_since_ms } = &mut self.state else {
            return GHelperAction::None;
        };

        if !ac_ready {
            *below_50_since_ms = None;
            return GHelperAction::None;
        }

        let is_cool = cpu_temp_c
            .map(|t| t.is_finite() && t > 0.0 && t < COOLDOWN_TEMP_C)
            .unwrap_or(false);

        if is_cool {
            match *below_50_since_ms {
                None => {
                    *below_50_since_ms = Some(now_ms);
                    GHelperAction::None
                }
                Some(since) if now_ms.saturating_sub(since) >= COOLDOWN_HOLD_MS => {
                    let target = *mode;
                    self.state = State::VerifyingRestore { mode: target, sent_at_ms: now_ms, retries: 0 };
                    GHelperAction::Restore(target)
                }
                Some(_) => GHelperAction::None,
            }
        } else {
            *below_50_since_ms = None;
            GHelperAction::None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ghelper_config_modes() {
        assert_eq!(parse_mode_from_config_json(r#"{"performance_mode": 0}"#), Some(GHelperMode::Balanced));
        assert_eq!(parse_mode_from_config_json(r#"{"performance_mode": 1}"#), Some(GHelperMode::Turbo));
        assert_eq!(parse_mode_from_config_json(r#"{"performance_mode": 2}"#), Some(GHelperMode::Silent));
        assert_eq!(parse_mode_from_config_json(r#"{"performance_1": 2}"#), Some(GHelperMode::Silent));
        assert_eq!(parse_mode_from_config_json(r#"{"other": 1}"#), None);
    }

    #[test]
    fn game_on_ac_switches_to_turbo_and_restores_after_cool_3s() {
        let mut c = GHelperController::new();
        assert_eq!(c.tick(0, false, true, None), GHelperAction::None);
        assert_eq!(c.tick(1000, true, true, None), GHelperAction::SaveAndSwitchTurbo);
        c.record_saved_mode(GHelperMode::Balanced);
        assert_eq!(c.tick(2000, true, true, None), GHelperAction::None);

        // Close game while hot -> wait
        assert_eq!(c.tick(3000, false, true, Some(65.0)), GHelperAction::None);
        assert!(c.needs_temp(3000, true));

        // Drops below 50°C at t=4000
        assert_eq!(c.tick(4000, false, true, Some(49.5)), GHelperAction::None);
        // Spikes back to 50.0 -> timer resets
        assert_eq!(c.tick(6000, false, true, Some(50.0)), GHelperAction::None);
        // Cool again at t=7000
        assert_eq!(c.tick(7000, false, true, Some(48.0)), GHelperAction::None);
        assert_eq!(c.tick(9999, false, true, Some(48.0)), GHelperAction::None);
        assert_eq!(c.tick(10000, false, true, Some(48.0)), GHelperAction::Restore(GHelperMode::Balanced));
        assert!(c.is_busy());
        assert!(c.try_confirm_restore(10000, true, Some(GHelperMode::Balanced)));
        assert!(!c.is_busy());
    }

    #[test]
    fn power_outage_mid_game_reapplies_turbo_on_ac_return() {
        let mut c = GHelperController::new();
        assert_eq!(c.tick(0, true, true, None), GHelperAction::SaveAndSwitchTurbo);
        c.record_saved_mode(GHelperMode::Silent);

        // Power outage
        assert_eq!(c.tick(1000, true, false, None), GHelperAction::None);
        // Power returns at t=2000 -> wait AC_SETTLE_MS (1500 ms)
        assert_eq!(c.tick(2000, true, true, None), GHelperAction::None);
        assert_eq!(c.tick(3499, true, true, None), GHelperAction::None);
        assert_eq!(c.tick(3500, true, true, None), GHelperAction::SwitchTurbo);
    }

    #[test]
    fn game_starts_on_battery_does_nothing_until_ac_returns() {
        let mut c = GHelperController::new();
        assert_eq!(c.tick(0, true, false, None), GHelperAction::None);
        assert_eq!(c.tick(5000, true, false, None), GHelperAction::None);

        // AC returns at t=6000 -> wait for G-Helper settle, then save & switch to Turbo
        assert_eq!(c.tick(6000, true, true, None), GHelperAction::None);
        assert_eq!(c.tick(7499, true, true, None), GHelperAction::None);
        assert_eq!(c.tick(7500, true, true, None), GHelperAction::SaveAndSwitchTurbo);
    }

    #[test]
    fn game_closes_on_battery_restores_when_ac_returns_and_cool() {
        let mut c = GHelperController::new();
        assert_eq!(c.tick(0, true, true, None), GHelperAction::SaveAndSwitchTurbo);
        c.record_saved_mode(GHelperMode::Silent);

        // Lose power, then close game on battery
        assert_eq!(c.tick(1000, true, false, None), GHelperAction::None);
        assert_eq!(c.tick(2000, false, false, Some(40.0)), GHelperAction::None);
        assert_eq!(c.tick(8000, false, false, Some(40.0)), GHelperAction::None);

        // AC returns -> wait AC settle, then 3s below 50°C
        assert_eq!(c.tick(9000, false, true, Some(45.0)), GHelperAction::None);
        assert_eq!(c.tick(10500, false, true, Some(45.0)), GHelperAction::None);
        assert_eq!(c.tick(13500, false, true, Some(45.0)), GHelperAction::Restore(GHelperMode::Silent));
    }

    #[test]
    fn game_starts_and_closes_on_battery_sends_nothing() {
        let mut c = GHelperController::new();
        assert_eq!(c.tick(0, true, false, None), GHelperAction::None);
        assert_eq!(c.tick(2000, false, false, Some(40.0)), GHelperAction::None);
        assert_eq!(c.tick(5000, false, true, Some(40.0)), GHelperAction::None);
        assert!(!c.is_busy());
    }

    #[test]
    fn persists_reloads_and_clears_saved_mode_without_turbo_overwrite() {
        let td = crate::testutil::TempDir::new("ghelper_persist");
        let dir = td.path();
        assert_eq!(load_saved_mode(dir), None);

        // Save Balanced, verify load
        save_saved_mode(dir, GHelperMode::Balanced).unwrap();
        assert_eq!(load_saved_mode(dir), Some(GHelperMode::Balanced));

        // Attempt to save Turbo -> must not overwrite Balanced
        save_saved_mode(dir, GHelperMode::Turbo).unwrap();
        assert_eq!(load_saved_mode(dir), Some(GHelperMode::Balanced));

        // Reload into controller: stays pending, re-uses Balanced if a game starts
        let mut c = GHelperController::new();
        c.restore_pending(GHelperMode::Balanced);
        assert!(c.is_busy());
        assert_eq!(c.tick(0, true, true, None), GHelperAction::SwitchTurbo);
        assert_eq!(c.tick(1000, false, true, Some(45.0)), GHelperAction::None);
        assert_eq!(c.tick(4000, false, true, Some(45.0)), GHelperAction::Restore(GHelperMode::Balanced));

        clear_saved_mode(dir);
        assert_eq!(load_saved_mode(dir), None);
    }

    #[test]
    fn restore_retries_until_confirmed_and_stays_busy_on_battery() {
        let mut c = GHelperController::new();
        c.restore_pending(GHelperMode::Silent);

        // Cool for 3 s -> first restore hotkey emitted, controller stays in VerifyingRestore
        assert_eq!(c.tick(0, false, true, Some(45.0)), GHelperAction::None);
        assert_eq!(c.tick(3000, false, true, Some(45.0)), GHelperAction::Restore(GHelperMode::Silent));
        assert_eq!(c.verifying_restore_mode(), Some(GHelperMode::Silent));
        assert!(c.is_busy());

        // Before timeout -> no retry
        assert_eq!(c.tick(7999, false, true, Some(45.0)), GHelperAction::None);
        // After timeout on AC -> retry restore hotkey
        assert_eq!(c.tick(8000, false, true, Some(45.0)), GHelperAction::Restore(GHelperMode::Silent));

        // On battery -> do not send anything, remain verifying
        assert_eq!(c.tick(15000, false, false, Some(45.0)), GHelperAction::None);
        assert_eq!(c.verifying_restore_mode(), Some(GHelperMode::Silent));

        // AC returns -> wait AC settle, then retry immediately
        assert_eq!(c.tick(16000, false, true, Some(45.0)), GHelperAction::None);
        assert_eq!(c.tick(17499, false, true, Some(45.0)), GHelperAction::None);
        assert_eq!(c.tick(17500, false, true, Some(45.0)), GHelperAction::Restore(GHelperMode::Silent));

        // Confirm config.json updated -> goes Idle
        assert!(c.try_confirm_restore(17500, true, Some(GHelperMode::Silent)));
        assert_eq!(c.verifying_restore_mode(), None);
        assert!(!c.is_busy());
    }

    #[test]
    fn does_not_confirm_restore_until_ac_settled_after_unplug_replug() {
        let mut c = GHelperController::new();
        c.restore_pending(GHelperMode::Balanced);

        // Cool for 3 s on AC -> enters VerifyingRestore
        assert_eq!(c.tick(0, false, true, Some(45.0)), GHelperAction::None);
        assert_eq!(c.tick(3000, false, true, Some(45.0)), GHelperAction::Restore(GHelperMode::Balanced));
        assert_eq!(c.verifying_restore_mode(), Some(GHelperMode::Balanced));

        // Unplug during VerifyingRestore -> cannot confirm on battery
        assert!(!c.try_confirm_restore(4000, false, Some(GHelperMode::Balanced)));
        assert!(c.is_busy());

        // Replug at t=5000 -> must wait AC_SETTLE_MS (1500 ms) before confirming
        assert!(!c.try_confirm_restore(5000, true, Some(GHelperMode::Balanced)));
        assert!(!c.try_confirm_restore(6499, true, Some(GHelperMode::Balanced)));
        assert!(c.is_busy());

        // Still Turbo after settle -> stays busy
        assert!(!c.try_confirm_restore(6500, true, Some(GHelperMode::Turbo)));
        assert!(c.is_busy());

        // Non-Turbo mode after settle -> confirms and goes Idle
        assert!(c.try_confirm_restore(6500, true, Some(GHelperMode::Balanced)));
        assert!(!c.is_busy());
    }

    #[test]
    fn restore_gives_up_after_max_retries_but_keeps_saved_file() {
        let td = crate::testutil::TempDir::new("ghelper_abandon");
        let dir = td.path();
        save_saved_mode(dir, GHelperMode::Balanced).unwrap();

        let mut c = GHelperController::new();
        c.restore_pending(GHelperMode::Balanced);

        assert_eq!(c.tick(0, false, true, Some(45.0)), GHelperAction::None);
        assert_eq!(c.tick(3000, false, true, Some(45.0)), GHelperAction::Restore(GHelperMode::Balanced));

        let mut t = 3000;
        for _ in 0..MAX_RESTORE_RETRIES {
            t += RESTORE_VERIFY_TIMEOUT_MS;
            assert_eq!(c.tick(t, false, true, Some(45.0)), GHelperAction::Restore(GHelperMode::Balanced));
            assert!(c.is_busy());
        }

        t += RESTORE_VERIFY_TIMEOUT_MS;
        assert_eq!(c.tick(t, false, true, Some(45.0)), GHelperAction::RestoreAbandoned);
        assert!(!c.is_busy());
        // File must stay on disk until confirmation succeeds (so next launch tries again).
        assert_eq!(load_saved_mode(dir), Some(GHelperMode::Balanced));
    }
}
