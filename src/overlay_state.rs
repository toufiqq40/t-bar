//! Pure state machine and rules for the Milestone 5 Dynamic Island Overlay Bar.
//!
//! No Windows API calls here — everything is unit-tested with `cargo test --lib`.

use std::sync::atomic::{AtomicBool, Ordering};

use crate::anim::{ease_out_sine, lerp, smoothstep};
use crate::session_clock::LastSession;

pub const OPEN_DURATION_MS: f32 = 420.0;
pub const CLOSE_DURATION_MS: f32 = 280.0;
/// Content fades in over morph progress 0.48 -> 1.0 (smoothstep) like iOS Dynamic Island.
pub const FADE_START: f32 = 0.48;
/// Collapsed Dynamic Island dot diameter (DIPs).
pub const DOT_SIZE: f32 = 4.0;

/// Underdamped spring curve (`t` in `0..=1`) matching Apple iOS Dynamic Island bounce.
/// Starts at `0`, gently overshoots ~3-4%, and settles cleanly at `1.0`.
fn ios_spring(t: f32, omega: f32, zeta: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    let decay = (-zeta * omega * t).exp();
    let wd = omega * (1.0 - zeta * zeta).sqrt();
    let raw = 1.0 - decay * ((wd * t).cos() + (zeta * omega / wd) * (wd * t).sin());
    // Normalize exact endpoint at t=1 so there is zero pop when transitioning to Open.
    let end_decay = (-zeta * omega).exp();
    let end_raw = 1.0 - end_decay * (wd.cos() + (zeta * omega / wd) * wd.sin());
    raw / end_raw
}

/// Snappy iOS collapse curve (ease-in-out cubic weighted toward fast start, soft landing).
fn ios_collapse(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

// ---------------------------------------------------------------------------
// In-flight guard (prevents double-toggles / double-launches)
// ---------------------------------------------------------------------------

pub struct InFlight(AtomicBool);

impl InFlight {
    pub const fn new() -> Self {
        Self(AtomicBool::new(false))
    }

    pub fn try_acquire(&self) -> Option<InFlightGuard<'_>> {
        if self.0.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
            Some(InFlightGuard(&self.0))
        } else {
            None
        }
    }

    pub fn is_busy(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

pub struct InFlightGuard<'a>(&'a AtomicBool);

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

// ---------------------------------------------------------------------------
// Dynamic Island morph state (time-based, 144 Hz ready)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MorphPhase {
    Hidden,
    Opening,
    Open,
    Closing,
}

#[derive(Debug, Clone, Copy)]
pub struct MorphSample {
    /// Raw linear progress `0.0` (4px dot) .. `1.0` (expanded pill).
    pub raw: f32,
    /// Horizontal expansion progress (leads slightly on open, trails on close like iOS).
    pub eased_x: f32,
    /// Vertical expansion progress (blooms slightly after X on open, tucks in first on close).
    pub eased_y: f32,
    /// Legacy alias for callers checking general geometry progress.
    pub eased: f32,
    /// Smoothstep content alpha (`0.0` until `FADE_START`, then `0.0 -> 1.0`).
    pub content_alpha: f32,
    /// Content scale factor (`0.88 -> 1.0`) for fluid iOS zoom-in feel.
    pub content_scale: f32,
}

#[derive(Debug, Clone)]
pub struct MorphState {
    phase: MorphPhase,
    /// Linear progress `0.0..=1.0`.
    progress: f32,
}

impl Default for MorphState {
    fn default() -> Self {
        Self { phase: MorphPhase::Hidden, progress: 0.0 }
    }
}

impl MorphState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn phase(&self) -> MorphPhase {
        self.phase
    }

    pub fn is_visible(&self) -> bool {
        self.phase != MorphPhase::Hidden
    }

    pub fn is_animating(&self) -> bool {
        matches!(self.phase, MorphPhase::Opening | MorphPhase::Closing)
    }

    pub fn start_open(&mut self, reduced_motion: bool) {
        if reduced_motion {
            self.progress = 1.0;
            self.phase = MorphPhase::Open;
        } else {
            self.phase = MorphPhase::Opening;
        }
    }

    pub fn start_close(&mut self, reduced_motion: bool) {
        if reduced_motion {
            self.progress = 0.0;
            self.phase = MorphPhase::Hidden;
        } else {
            self.phase = MorphPhase::Closing;
        }
    }

    /// Advance animation by `dt_ms` (wall/monotonic milliseconds).
    /// Returns `true` if the window should now be hidden (just finished closing).
    pub fn step(&mut self, dt_ms: f32) -> bool {
        let dt = dt_ms.max(0.0);
        match self.phase {
            MorphPhase::Opening => {
                self.progress = (self.progress + dt / OPEN_DURATION_MS).min(1.0);
                if self.progress >= 1.0 {
                    self.phase = MorphPhase::Open;
                }
                false
            }
            MorphPhase::Closing => {
                self.progress = (self.progress - dt / CLOSE_DURATION_MS).max(0.0);
                if self.progress <= 0.0 {
                    self.phase = MorphPhase::Hidden;
                    return true;
                }
                false
            }
            MorphPhase::Hidden | MorphPhase::Open => false,
        }
    }

    pub fn sample(&self) -> MorphSample {
        let raw = self.progress.clamp(0.0, 1.0);
        if raw <= 0.0 {
            return MorphSample { raw: 0.0, eased_x: 0.0, eased_y: 0.0, eased: 0.0, content_alpha: 0.0, content_scale: 0.88 };
        }
        if raw >= 1.0 {
            return MorphSample { raw: 1.0, eased_x: 1.0, eased_y: 1.0, eased: 1.0, content_alpha: 1.0, content_scale: 1.0 };
        }

        let (eased_x, eased_y, content_alpha, content_scale) = match self.phase {
            MorphPhase::Closing => {
                // Close: height tucks in swiftly first, width squeezes right behind; content fades fast.
                let k = 1.0 - raw; // 0 (open) -> 1 (closed)
                let y = 1.0 - ios_collapse((k * 1.18).min(1.0));
                let x = 1.0 - ios_collapse(((k - 0.12) / 0.88).clamp(0.0, 1.0));
                let alpha = smoothstep(((raw - 0.56) / 0.44).clamp(0.0, 1.0));
                let scale = lerp(0.90, 1.0, smoothstep(((raw - 0.45) / 0.55).clamp(0.0, 1.0)));
                (x, y, alpha, scale)
            }
            _ => {
                // Open: Apple iOS Dynamic Island fluid spring (width leads with subtle ~3% overshoot,
                // height blooms just behind with a slightly softer overshoot).
                let tx = (raw * 1.12).min(1.0);
                let ty = ((raw - 0.06) / 0.94).clamp(0.0, 1.0);
                let x = ios_spring(tx, 9.8, 0.72);
                let y = ios_spring(ty, 8.6, 0.76);
                let fade_t = if raw <= FADE_START {
                    0.0
                } else {
                    ((raw - FADE_START) / (1.0 - FADE_START)).clamp(0.0, 1.0)
                };
                let alpha = smoothstep(fade_t);
                let scale = lerp(0.88, 1.0, ease_out_sine(fade_t));
                (x, y, alpha, scale)
            }
        };
        let eased = eased_x.max(eased_y).clamp(0.0, 1.0);
        MorphSample { raw, eased_x, eased_y, eased, content_alpha, content_scale }
    }

    /// Interpolated pill rect `(w, h, corner_radius)` from `4x4` dot to `(target_w, target_h, target_r)`.
    /// Uses asymmetric X/Y spring curves to replicate the iconic iOS Dynamic Island expansion.
    pub fn pill_dims(&self, target_w: f32, target_h: f32, target_r: f32) -> (f32, f32, f32) {
        let s = self.sample();
        let w = lerp(DOT_SIZE, target_w.max(DOT_SIZE), s.eased_x).max(DOT_SIZE);
        let h = lerp(DOT_SIZE, target_h.max(DOT_SIZE), s.eased_y).max(DOT_SIZE);
        // Keep capsule rounding while compact, relaxing into `target_r` as the pill expands.
        let r = lerp(DOT_SIZE * 0.5, target_r, s.eased_y.clamp(0.0, 1.0)).min(h * 0.5).min(w * 0.5);
        (w, h, r)
    }
}

// ---------------------------------------------------------------------------
// Status strip session badge
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionBadge {
    Idle,
    Live { secs: u64 },
    Frozen { secs: u64 },
}

pub fn compute_session_badge(active_elapsed: Option<u64>, last_session: Option<&LastSession>, now_ms: u64) -> SessionBadge {
    if let Some(secs) = active_elapsed {
        return SessionBadge::Live { secs };
    }
    if let Some(ls) = last_session {
        if ls.visible_at(now_ms) {
            return SessionBadge::Frozen { secs: ls.frozen_elapsed_secs };
        }
    }
    SessionBadge::Idle
}

// ---------------------------------------------------------------------------
// Right vertical action column
// ---------------------------------------------------------------------------

/// Number of game icons shown on Page 0 (main Game Bar view).
pub const PAGE0_MAX_GAMES: usize = 3;
/// Number of game icons per row on the Overflow page (fits inside Page 0's width).
pub const OVERFLOW_COLS: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionPill {
    Osd,
    RtssToggle,
    ForceKill,
    AddGame,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ActionColumn {
    pub pills: Vec<ActionPill>,
}

impl ActionColumn {
    /// Rules:
    /// * `OSD: ON / OFF` — ONLY when a game is running AND `RTSS.exe` is running.
    /// * `RTSS: ON / OFF` — when a game is running OR tools are still open
    ///   (including the 60 s post-game countdown).
    /// * `Force Kill` — ONLY when a library game is running.
    /// * `Add Game` — ONLY when no library game is running and an untracked foreground app is eligible.
    pub fn compute(game_running: bool, ab_running: bool, rtss_running: bool, can_add_game: bool) -> Self {
        let mut pills = Vec::with_capacity(4);
        if game_running && rtss_running {
            pills.push(ActionPill::Osd);
        }
        if game_running || ab_running || rtss_running {
            pills.push(ActionPill::RtssToggle);
        }
        if game_running {
            pills.push(ActionPill::ForceKill);
        } else if can_add_game {
            pills.push(ActionPill::AddGame);
        }
        Self { pills }
    }

    pub fn is_empty(&self) -> bool {
        self.pills.is_empty()
    }
}

/// Returns true if an executable path belongs to Windows shell, system utilities,
/// T-BAR/overlay tools, or common web browsers and should not be offered as `Add Game`.
pub fn is_ignorable_add_game_exe(exe_path: &str) -> bool {
    let fname = exe_path
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if fname.is_empty() {
        return true;
    }
    matches!(
        fname.as_str(),
        "explorer.exe"
            | "dwm.exe"
            | "shellexperiencehost.exe"
            | "startmenuexperiencehost.exe"
            | "searchhost.exe"
            | "searchapp.exe"
            | "applicationframehost.exe"
            | "systemsettings.exe"
            | "lockapp.exe"
            | "textinputhost.exe"
            | "taskmgr.exe"
            | "cmd.exe"
            | "powershell.exe"
            | "pwsh.exe"
            | "windowsterminal.exe"
            | "conhost.exe"
            | "mmc.exe"
            | "regedit.exe"
            | "notepad.exe"
            | "snippingtool.exe"
            | "rundll32.exe"
            | "msiexec.exe"
            | "t-bar.exe"
            | "rtss.exe"
            | "rtsshookloader64.exe"
            | "msiafterburner.exe"
            | "encodeserver.exe"
            | "gamebar.exe"
            | "gamebarpresencewriter.exe"
            | "chrome.exe"
            | "msedge.exe"
            | "firefox.exe"
            | "brave.exe"
            | "opera.exe"
            | "opera_gx.exe"
            | "vivaldi.exe"
            | "arc.exe"
    )
}

/// Produce a clean display name for an instantly added running game.
pub fn clean_game_display_name(window_title: &str, exe_path: &str) -> String {
    let trimmed = window_title.trim();
    if !trimmed.is_empty() && trimmed.chars().count() <= 48 {
        return trimmed.to_string();
    }
    let fname = exe_path.rsplit(['\\', '/']).next().unwrap_or("Game");
    let stem = if fname.len() >= 4 && fname[fname.len() - 4..].eq_ignore_ascii_case(".exe") {
        &fname[..fname.len() - 4]
    } else {
        fname
    };
    let cleaned = stem.replace(['_', '-'], " ").trim().to_string();
    if cleaned.is_empty() { "Game".to_string() } else { cleaned }
}

// ---------------------------------------------------------------------------
// Confirmation cards (stacked 38px: danger top [0], Cancel bottom [1] default)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfirmKind {
    Quit { game_id: String, game_name: String },
    Switch { game_id: String, game_name: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmCard {
    pub kind: ConfirmKind,
    /// `0` = danger top button, `1` = Cancel bottom button (default).
    pub focus: usize,
}

impl ConfirmCard {
    pub fn quit(game_id: String, game_name: String) -> Self {
        Self { kind: ConfirmKind::Quit { game_id, game_name }, focus: 1 }
    }

    pub fn switch_to(game_id: String, game_name: String) -> Self {
        Self { kind: ConfirmKind::Switch { game_id, game_name }, focus: 1 }
    }

    pub fn title(&self) -> String {
        match &self.kind {
            ConfirmKind::Quit { game_name, .. } => format!("Quit {}?", game_name),
            ConfirmKind::Switch { game_name, .. } => format!("Switch to {}?", game_name),
        }
    }

    pub fn danger_label(&self) -> &'static str {
        match &self.kind {
            ConfirmKind::Quit { .. } => "Force Kill",
            ConfirmKind::Switch { .. } => "Exit & Switch",
        }
    }

    /// Up moves toward danger (0), Down moves toward Cancel (1). Left/Right ignored.
    pub fn move_up(&mut self) -> bool {
        if self.focus != 0 {
            self.focus = 0;
            true
        } else {
            false
        }
    }

    pub fn move_down(&mut self) -> bool {
        if self.focus != 1 {
            self.focus = 1;
            true
        } else {
            false
        }
    }

    pub fn is_danger_focused(&self) -> bool {
        self.focus == 0
    }
}

// ---------------------------------------------------------------------------
// Two-zone navigation (Games strip <-> Right action column)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayZone {
    Wifi,
    Games,
    MoreArrow,
    Actions,
}

#[derive(Debug, Clone)]
pub struct OverlayFocus {
    pub zone: OverlayZone,
    pub game_idx: usize,
    pub action_idx: usize,
}

impl Default for OverlayFocus {
    fn default() -> Self {
        Self { zone: OverlayZone::Games, game_idx: 0, action_idx: 0 }
    }
}

impl OverlayFocus {
    /// Keep indices valid on Page 0 when library size, overflow arrow, or action pills change.
    pub fn clamp(&mut self, game_count: usize, action_count: usize) {
        self.clamp_page0(game_count, false, action_count);
    }

    pub fn clamp_page0(&mut self, game_count: usize, has_more: bool, action_count: usize) {
        if game_count == 0 {
            self.game_idx = 0;
        } else if self.game_idx >= game_count {
            self.game_idx = game_count - 1;
        }
        if !has_more && self.zone == OverlayZone::MoreArrow {
            self.zone = if game_count > 0 {
                OverlayZone::Games
            } else if action_count > 0 {
                OverlayZone::Actions
            } else {
                OverlayZone::Wifi
            };
        }
        if action_count == 0 {
            self.action_idx = 0;
            if self.zone == OverlayZone::Actions {
                self.zone = if has_more {
                    OverlayZone::MoreArrow
                } else if game_count > 0 {
                    OverlayZone::Games
                } else {
                    OverlayZone::Wifi
                };
            }
        } else if self.action_idx >= action_count {
            self.action_idx = action_count - 1;
        }
        if game_count == 0 && action_count > 0 && self.zone == OverlayZone::Games {
            self.zone = OverlayZone::Actions;
        }
    }

    pub fn move_left(&mut self, game_count: usize, action_count: usize) -> bool {
        self.move_left_page0(game_count, false, action_count)
    }

    pub fn move_left_page0(&mut self, game_count: usize, has_more: bool, action_count: usize) -> bool {
        self.clamp_page0(game_count, has_more, action_count);
        match self.zone {
            OverlayZone::Wifi => {
                if game_count > 0 {
                    self.zone = OverlayZone::Games;
                    true
                } else {
                    false
                }
            }
            OverlayZone::Actions => {
                if has_more {
                    self.zone = OverlayZone::MoreArrow;
                    true
                } else if game_count > 0 {
                    self.zone = OverlayZone::Games;
                    true
                } else {
                    false
                }
            }
            OverlayZone::MoreArrow => {
                if game_count > 0 {
                    self.zone = OverlayZone::Games;
                    self.game_idx = game_count - 1;
                    true
                } else {
                    false
                }
            }
            OverlayZone::Games => {
                if self.game_idx > 0 {
                    self.game_idx -= 1;
                    true
                } else {
                    false
                }
            }
        }
    }

    pub fn move_right(&mut self, game_count: usize, action_count: usize) -> bool {
        self.move_right_page0(game_count, false, action_count)
    }

    pub fn move_right_page0(&mut self, game_count: usize, has_more: bool, action_count: usize) -> bool {
        self.clamp_page0(game_count, has_more, action_count);
        match self.zone {
            OverlayZone::Wifi => {
                if action_count > 0 {
                    self.zone = OverlayZone::Actions;
                    true
                } else if has_more {
                    self.zone = OverlayZone::MoreArrow;
                    true
                } else {
                    false
                }
            }
            OverlayZone::Games => {
                if game_count > 0 && self.game_idx + 1 < game_count {
                    self.game_idx += 1;
                    true
                } else if has_more {
                    self.zone = OverlayZone::MoreArrow;
                    true
                } else if action_count > 0 {
                    self.zone = OverlayZone::Actions;
                    true
                } else {
                    false
                }
            }
            OverlayZone::MoreArrow => {
                if action_count > 0 {
                    self.zone = OverlayZone::Actions;
                    true
                } else {
                    false
                }
            }
            OverlayZone::Actions => false,
        }
    }

    pub fn move_up(&mut self, game_count: usize, action_count: usize) -> bool {
        self.move_up_page0(game_count, false, action_count)
    }

    pub fn move_up_page0(&mut self, game_count: usize, has_more: bool, action_count: usize) -> bool {
        self.clamp_page0(game_count, has_more, action_count);
        match self.zone {
            OverlayZone::Wifi => false,
            OverlayZone::Actions => {
                if self.action_idx > 0 {
                    self.action_idx -= 1;
                    true
                } else {
                    self.zone = OverlayZone::Wifi;
                    true
                }
            }
            OverlayZone::Games | OverlayZone::MoreArrow => {
                self.zone = OverlayZone::Wifi;
                true
            }
        }
    }

    pub fn move_down(&mut self, game_count: usize, action_count: usize) -> bool {
        self.move_down_page0(game_count, false, action_count)
    }

    pub fn move_down_page0(&mut self, game_count: usize, has_more: bool, action_count: usize) -> bool {
        self.clamp_page0(game_count, has_more, action_count);
        match self.zone {
            OverlayZone::Wifi => {
                if game_count > 0 {
                    self.zone = OverlayZone::Games;
                    true
                } else if has_more {
                    self.zone = OverlayZone::MoreArrow;
                    true
                } else if action_count > 0 {
                    self.zone = OverlayZone::Actions;
                    true
                } else {
                    false
                }
            }
            OverlayZone::Actions => {
                if action_count > 0 && self.action_idx + 1 < action_count {
                    self.action_idx += 1;
                    true
                } else {
                    false
                }
            }
            OverlayZone::Games | OverlayZone::MoreArrow => false,
        }
    }

    /// 2D grid navigation on the Overflow page (`game_idx` is local to the overflow slice).
    pub fn move_overflow(&mut self, dx: i32, dy: i32, overflow_count: usize, cols: usize) -> bool {
        self.zone = OverlayZone::Games;
        if overflow_count == 0 {
            self.game_idx = 0;
            return false;
        }
        let cols = cols.max(1);
        let cur = self.game_idx.min(overflow_count - 1);
        let next = if dx < 0 {
            cur.saturating_sub(1)
        } else if dx > 0 {
            (cur + 1).min(overflow_count - 1)
        } else if dy < 0 {
            if cur >= cols { cur - cols } else { cur }
        } else if dy > 0 {
            if cur + cols < overflow_count {
                cur + cols
            } else if cur / cols < (overflow_count - 1) / cols {
                overflow_count - 1
            } else {
                cur
            }
        } else {
            cur
        };
        if next != self.game_idx {
            self.game_idx = next;
            true
        } else {
            false
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn morph_open_close_timing_and_fade() {
        let mut m = MorphState::new();
        assert_eq!(m.phase(), MorphPhase::Hidden);
        assert_eq!(m.sample().content_alpha, 0.0);

        m.start_open(false);
        assert!(m.is_animating());
        m.step(OPEN_DURATION_MS * 0.35);
        let s35 = m.sample();
        assert!(s35.eased_x > s35.eased_y, "width leads height like iOS Dynamic Island");
        assert_eq!(s35.content_alpha, 0.0, "fade stays 0 until FADE_START");

        m.step(OPEN_DURATION_MS * 0.40); // 75% open -> fading in & scaling up
        let s75 = m.sample();
        assert!(s75.content_alpha > 0.0 && s75.content_alpha < 1.0);
        assert!(s75.content_scale > 0.88 && s75.content_scale < 1.0);

        assert!(!m.step(OPEN_DURATION_MS * 0.5));
        assert_eq!(m.phase(), MorphPhase::Open);
        assert_eq!(m.sample().content_alpha, 1.0);
        assert_eq!(m.sample().content_scale, 1.0);

        m.start_close(false);
        assert!(m.is_animating());
        assert!(!m.step(CLOSE_DURATION_MS * 0.5)); // halfway closing
        assert!((m.sample().raw - 0.5).abs() < 0.01);
        assert!(m.step(CLOSE_DURATION_MS * 0.6), "signals window should hide at 0");
        assert_eq!(m.phase(), MorphPhase::Hidden);
    }

    #[test]
    fn reduced_motion_jumps_immediately() {
        let mut m = MorphState::new();
        m.start_open(true);
        assert_eq!(m.phase(), MorphPhase::Open);
        assert_eq!(m.sample().content_alpha, 1.0);
        m.start_close(true);
        assert_eq!(m.phase(), MorphPhase::Hidden);
        assert_eq!(m.sample().raw, 0.0);
    }

    #[test]
    fn pill_dims_start_at_4px_dot() {
        let m = MorphState::new();
        assert_eq!(m.pill_dims(640.0, 120.0, 28.0), (4.0, 4.0, 2.0));
    }

    #[test]
    fn action_column_visibility_rules() {
        assert_eq!(ActionColumn::compute(false, false, false, false).pills, vec![]);
        assert_eq!(ActionColumn::compute(false, false, false, true).pills, vec![ActionPill::AddGame]);
        assert_eq!(ActionColumn::compute(true, false, false, true).pills, vec![ActionPill::RtssToggle, ActionPill::ForceKill]);
        assert_eq!(ActionColumn::compute(false, true, false, false).pills, vec![ActionPill::RtssToggle]);
        assert_eq!(ActionColumn::compute(false, false, true, false).pills, vec![ActionPill::RtssToggle]);
        assert_eq!(
            ActionColumn::compute(true, true, true, false).pills,
            vec![ActionPill::Osd, ActionPill::RtssToggle, ActionPill::ForceKill]
        );
    }

    #[test]
    fn page0_more_arrow_and_overflow_grid_navigation() {
        let mut f = OverlayFocus::default();
        assert!(f.move_right_page0(3, true, 2)); // 0 -> 1
        assert!(f.move_right_page0(3, true, 2)); // 1 -> 2
        assert!(f.move_right_page0(3, true, 2)); // 2 -> MoreArrow
        assert_eq!(f.zone, OverlayZone::MoreArrow);
        assert!(f.move_right_page0(3, true, 2)); // MoreArrow -> Actions
        assert_eq!(f.zone, OverlayZone::Actions);
        assert!(f.move_left_page0(3, true, 2)); // Actions -> MoreArrow
        assert_eq!(f.zone, OverlayZone::MoreArrow);
        assert!(f.move_left_page0(3, true, 2)); // MoreArrow -> Game 2
        assert_eq!(f.zone, OverlayZone::Games);
        assert_eq!(f.game_idx, 2);

        // Overflow grid: 7 games (5 on row 0, 2 on row 1)
        f.game_idx = 0;
        assert!(f.move_overflow(0, 1, 7, 5)); // 0 -> 5
        assert_eq!(f.game_idx, 5);
        assert!(f.move_overflow(0, -1, 7, 5)); // 5 -> 0
        assert_eq!(f.game_idx, 0);
        f.game_idx = 3;
        assert!(f.move_overflow(0, 1, 7, 5)); // 3 -> clamped to 6 (last item on row 1)
        assert_eq!(f.game_idx, 6);
    }

    #[test]
    fn ignorable_exe_and_display_name() {
        assert!(is_ignorable_add_game_exe(r"C:\Windows\explorer.exe"));
        assert!(is_ignorable_add_game_exe(r"C:\Program Files\Google\Chrome\Application\chrome.exe"));
        assert!(is_ignorable_add_game_exe(r"C:\T-BAR\T-BAR.exe"));
        assert!(!is_ignorable_add_game_exe(r"D:\Games\Hades\Hades.exe"));
        assert_eq!(clean_game_display_name("Hades", r"D:\Games\Hades.exe"), "Hades");
        assert_eq!(clean_game_display_name("", r"D:\Games\elden_ring.exe"), "elden ring");
    }

    #[test]
    fn confirm_defaults_to_cancel_bottom_and_up_down_only() {
        let mut c = ConfirmCard::quit("g1".into(), "Doom".into());
        assert_eq!(c.focus, 1, "Cancel is bottom default");
        assert!(!c.is_danger_focused());
        assert!(c.move_up());
        assert!(c.is_danger_focused());
        assert!(!c.move_up());
        assert!(c.move_down());
        assert!(!c.is_danger_focused());

        let sw = ConfirmCard::switch_to("g2".into(), "Halo".into());
        assert_eq!(sw.title(), "Switch to Halo?");
        assert_eq!(sw.danger_label(), "Exit & Switch");
        assert_eq!(sw.focus, 1);
    }

    #[test]
    fn two_zone_navigation_and_memory() {
        let mut f = OverlayFocus::default();
        assert_eq!(f.zone, OverlayZone::Games);
        assert!(f.move_right(2, 2)); // game 0 -> 1
        assert_eq!(f.game_idx, 1);
        assert!(f.move_right(2, 2)); // game 1 -> actions zone
        assert_eq!(f.zone, OverlayZone::Actions);
        assert_eq!(f.action_idx, 0);
        assert!(f.move_down(2, 2)); // action 0 -> 1
        assert_eq!(f.action_idx, 1);
        assert!(f.move_left(2, 2)); // returns to remembered game 1
        assert_eq!(f.zone, OverlayZone::Games);
        assert_eq!(f.game_idx, 1);
        assert!(f.move_left(2, 2)); // game 1 -> 0
        assert_eq!(f.game_idx, 0);
        assert!(!f.move_left(2, 2));
    }

    #[test]
    fn session_badge_states() {
        let ls = LastSession { game_id: "g".into(), frozen_elapsed_secs: 95, ended_at_ms: 1000 };
        assert_eq!(compute_session_badge(None, None, 2000), SessionBadge::Idle);
        assert_eq!(compute_session_badge(Some(42), Some(&ls), 2000), SessionBadge::Live { secs: 42 });
        assert_eq!(compute_session_badge(None, Some(&ls), 59_000), SessionBadge::Frozen { secs: 95 });
        assert_eq!(compute_session_badge(None, Some(&ls), 61_000), SessionBadge::Idle);
    }

    #[test]
    fn in_flight_guard_blocks_reentry() {
        let g = InFlight::new();
        let h = g.try_acquire();
        assert!(h.is_some());
        assert!(g.is_busy());
        assert!(g.try_acquire().is_none());
        drop(h);
        assert!(!g.is_busy());
        assert!(g.try_acquire().is_some());
    }
}
