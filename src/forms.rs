//! Add/Edit Game modal form and Settings form (pure state + validation + merge rules).
//!
//! Playtime merge safety lives here: `GameForm::apply_to` merges the user's form fields
//! with the *latest* stored game so playtime recorded concurrently is preserved unless
//! the user explicitly edited the playtime number.

use crate::model::{Game, Settings};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Library,
    Settings,
}
use crate::text_input::{Filter, TextField};
use crate::ui_logic::{hours_field_text, parse_hours, resolve_playtime};

/// Indices into the modal's focus order (also used by keyboard/controller navigation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModalControl {
    Name = 0,
    Exe = 1,
    ExeBrowse = 2,
    Logo = 3,
    LogoBrowse = 4,
    Args = 5,
    WorkDir = 6,
    Tracked = 7,
    TrackedBrowse = 8,
    Playtime = 9,
    Cancel = 10,
    Save = 11,
}

pub const MODAL_CONTROLS_COUNT: usize = 12;

impl ModalControl {
    pub const ALL: [ModalControl; MODAL_CONTROLS_COUNT] = [
        ModalControl::Name,
        ModalControl::Exe,
        ModalControl::ExeBrowse,
        ModalControl::Logo,
        ModalControl::LogoBrowse,
        ModalControl::Args,
        ModalControl::WorkDir,
        ModalControl::Tracked,
        ModalControl::TrackedBrowse,
        ModalControl::Playtime,
        ModalControl::Cancel,
        ModalControl::Save,
    ];

    pub fn index(self) -> usize {
        self as usize
    }

    pub fn from_index(i: usize) -> Self {
        Self::ALL[i.min(MODAL_CONTROLS_COUNT - 1)]
    }

    pub fn step(self, forward: bool) -> Self {
        let n = MODAL_CONTROLS_COUNT;
        let next = if forward { (self.index() + 1) % n } else { (self.index() + n - 1) % n };
        Self::from_index(next)
    }

    pub fn from_index_wrap(i: isize) -> Self {
        let n = MODAL_CONTROLS_COUNT as isize;
        Self::from_index(((i % n + n) % n) as usize)
    }

    pub fn is_text(self) -> bool {
        matches!(self, Self::Name | Self::Exe | Self::Logo | Self::Args | Self::WorkDir | Self::Tracked | Self::Playtime)
    }
}

#[derive(Debug, Clone)]
pub struct GameForm {
    pub id: Option<String>,
    pub name: TextField,
    pub exe_path: TextField,
    pub logo_path: TextField,
    pub args: TextField,
    pub working_dir: TextField,
    pub tracked_exe_path: TextField,
    pub playtime: TextField,
    pub playtime_start_text: String,
    pub focus: ModalControl,
    pub error: Option<String>,
}

fn opt_text(t: &TextField) -> Option<String> {
    let s = t.text.trim();
    if s.is_empty() {
        None
    } else {
        Some(s.to_string())
    }
}

impl GameForm {
    pub fn for_add() -> Self {
        Self {
            id: None,
            name: TextField::new("", Filter::Text),
            exe_path: TextField::new("", Filter::Text),
            logo_path: TextField::new("", Filter::Text),
            args: TextField::new("", Filter::Text),
            working_dir: TextField::new("", Filter::Text),
            tracked_exe_path: TextField::new("", Filter::Text),
            playtime: TextField::new("0", Filter::Number),
            playtime_start_text: "0".into(),
            focus: ModalControl::Name,
            error: None,
        }
    }

    pub fn for_edit(g: &Game) -> Self {
        let pt = hours_field_text(g.playtime_seconds);
        Self {
            id: Some(g.id.clone()),
            name: TextField::new(g.name.clone(), Filter::Text),
            exe_path: TextField::new(g.exe_path.clone(), Filter::Text),
            logo_path: TextField::new(g.logo_path.clone().unwrap_or_default(), Filter::Text),
            args: TextField::new(g.args.clone().unwrap_or_default(), Filter::Text),
            working_dir: TextField::new(g.working_dir.clone().unwrap_or_default(), Filter::Text),
            tracked_exe_path: TextField::new(g.tracked_exe_path.clone().unwrap_or_default(), Filter::Text),
            playtime: TextField::new(&pt, Filter::Number),
            playtime_start_text: pt,
            focus: ModalControl::Name,
            error: None,
        }
    }

    /// Borrowed text access by control id (None for buttons).
    pub fn field_mut(&mut self, c: ModalControl) -> Option<&mut TextField> {
        match c {
            ModalControl::Name => Some(&mut self.name),
            ModalControl::Exe => Some(&mut self.exe_path),
            ModalControl::Logo => Some(&mut self.logo_path),
            ModalControl::Args => Some(&mut self.args),
            ModalControl::WorkDir => Some(&mut self.working_dir),
            ModalControl::Tracked => Some(&mut self.tracked_exe_path),
            ModalControl::Playtime => Some(&mut self.playtime),
            _ => None,
        }
    }

    pub fn focus_control(&mut self, c: ModalControl) {
        if let Some(old) = self.field_mut(self.focus) {
            old.blur();
        }
        self.focus = c;
        if let Some(f) = self.field_mut(c) {
            f.focus();
        }
    }

    pub fn playtime_edited(&self) -> bool {
        resolve_playtime(0, &self.playtime_start_text, &self.playtime.text).edited
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.name.text.trim().is_empty() {
            return Err("Please enter a Game Name.".into());
        }
        if self.exe_path.text.trim().is_empty() {
            return Err("Please enter or Browse for the Game Executable (.exe).".into());
        }
        if !self.playtime.text.trim().is_empty() && parse_hours(&self.playtime.text).is_none() {
            return Err("Playtime (hours) must be a number like 2.5.".into());
        }
        Ok(())
    }

    /// Merge this form into `base` (the snapshot it was opened from), using `latest_stored`
    /// (fresh copy of the game from storage) for playtime that may have been recorded meanwhile.
    pub fn apply_to(&self, base: &Game, latest_stored: Option<&Game>) -> Result<Game, String> {
        self.validate()?;
        let current_secs = latest_stored.map(|g| g.playtime_seconds).unwrap_or(base.playtime_seconds);
        let choice = resolve_playtime(current_secs, &self.playtime_start_text, &self.playtime.text);
        let last_played = latest_stored.and_then(|g| g.last_played).or(base.last_played);
        Ok(Game {
            id: base.id.clone(),
            name: self.name.text.trim().to_string(),
            exe_path: self.exe_path.text.trim().to_string(),
            logo_path: opt_text(&self.logo_path),
            args: opt_text(&self.args),
            working_dir: opt_text(&self.working_dir),
            tracked_exe_path: opt_text(&self.tracked_exe_path),
            playtime_seconds: choice.secs,
            last_played,
        })
    }
}

/// Focus order for Settings controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsControl {
    AutoStart = 0,
    Clock24h = 1,
    MuteSounds = 2,
    Volume = 3,
    Afterburner = 4,
    AfterburnerBrowse = 5,
    Rtss = 6,
    RtssBrowse = 7,
    Save = 8,
}

pub const SETTINGS_CONTROLS_COUNT: usize = 9;

impl SettingsControl {
    pub const ALL: [SettingsControl; SETTINGS_CONTROLS_COUNT] = [
        SettingsControl::AutoStart,
        SettingsControl::Clock24h,
        SettingsControl::MuteSounds,
        SettingsControl::Volume,
        SettingsControl::Afterburner,
        SettingsControl::AfterburnerBrowse,
        SettingsControl::Rtss,
        SettingsControl::RtssBrowse,
        SettingsControl::Save,
    ];

    pub fn index(self) -> usize {
        self as usize
    }

    pub fn from_index(i: usize) -> Self {
        Self::ALL[i.min(SETTINGS_CONTROLS_COUNT - 1)]
    }

    pub fn step(self, forward: bool) -> Self {
        let n = SETTINGS_CONTROLS_COUNT;
        let next = if forward { (self.index() + 1) % n } else { (self.index() + n - 1) % n };
        Self::from_index(next)
    }
}

#[derive(Debug, Clone)]
pub struct SettingsForm {
    pub auto_start: bool,
    pub clock_24h: bool,
    pub ui_muted: bool,
    pub ui_volume_pct: u32,
    pub afterburner: TextField,
    pub rtss: TextField,
    pub focus: SettingsControl,
    /// True when the user changed anything in the form and has not clicked Save Settings yet.
    pub dirty: bool,
}

impl SettingsForm {
    pub fn from_settings(s: &Settings) -> Self {
        Self {
            auto_start: s.auto_start,
            clock_24h: s.clock_24h,
            ui_muted: s.ui_muted,
            ui_volume_pct: (s.ui_volume.clamp(0.0, 1.0) * 100.0).round() as u32,
            afterburner: TextField::new(s.afterburner_path.clone(), Filter::Text),
            rtss: TextField::new(s.rtss_path.clone(), Filter::Text),
            focus: SettingsControl::AutoStart,
            dirty: false,
        }
    }

    /// Background refresh from storage: MUST NOT overwrite unsaved edits (especially Browse picks).
    pub fn sync_from_saved(&mut self, s: &Settings) {
        if self.dirty {
            return;
        }
        self.auto_start = s.auto_start;
        self.clock_24h = s.clock_24h;
        self.ui_muted = s.ui_muted;
        self.ui_volume_pct = (s.ui_volume.clamp(0.0, 1.0) * 100.0).round() as u32;
        self.afterburner = TextField::new(s.afterburner_path.clone(), Filter::Text);
        self.rtss = TextField::new(s.rtss_path.clone(), Filter::Text);
    }

    pub fn set_afterburner(&mut self, path: String) {
        self.afterburner = TextField::new(path, Filter::Text);
        self.dirty = true;
    }

    pub fn set_rtss(&mut self, path: String) {
        self.rtss = TextField::new(path, Filter::Text);
        self.dirty = true;
    }

    pub fn set_volume_pct(&mut self, pct: i32) {
        self.ui_volume_pct = pct.clamp(0, 100) as u32;
        self.dirty = true;
    }

    pub fn nudge_volume(&mut self, delta: i32) {
        self.set_volume_pct(self.ui_volume_pct as i32 + delta);
    }

    pub fn toggle(&mut self, c: SettingsControl) -> bool {
        match c {
            SettingsControl::AutoStart => {
                self.auto_start = !self.auto_start;
                self.dirty = true;
                true
            }
            SettingsControl::Clock24h => {
                self.clock_24h = !self.clock_24h;
                self.dirty = true;
                true
            }
            SettingsControl::MuteSounds => {
                self.ui_muted = !self.ui_muted;
                self.dirty = true;
                true
            }
            _ => false,
        }
    }

    pub fn field_mut(&mut self, c: SettingsControl) -> Option<&mut TextField> {
        match c {
            SettingsControl::Afterburner => Some(&mut self.afterburner),
            SettingsControl::Rtss => Some(&mut self.rtss),
            _ => None,
        }
    }

    pub fn to_settings(&self) -> Settings {
        let mut s = Settings {
            auto_start: self.auto_start,
            clock_24h: self.clock_24h,
            ui_muted: self.ui_muted,
            ui_volume: self.ui_volume_pct as f32 / 100.0,
            afterburner_path: self.afterburner.text.trim().to_string(),
            rtss_path: self.rtss.text.trim().to_string(),
        };
        s.normalize();
        s
    }
}

/// Open modal in the Main Launcher.
#[derive(Debug, Clone)]
pub enum ModalKind {
    Game(GameForm),
    ConfirmRemove { id: String, name: String, focus: usize },
    ConfirmSwitch { new_game: Game, running_name: String, focus: usize },
}

impl ModalKind {
    /// Confirmations default focus to **Cancel** (`focus == 0`), per spec style.
    pub fn confirm_remove(id: String, name: String) -> Self {
        Self::ConfirmRemove { id, name, focus: 0 }
    }

    pub fn confirm_switch(new_game: Game, running_name: String) -> Self {
        Self::ConfirmSwitch { new_game, running_name, focus: 0 }
    }

    pub fn focus_index(&self) -> usize {
        match self {
            ModalKind::Game(f) => f.focus.index(),
            ModalKind::ConfirmRemove { focus, .. } | ModalKind::ConfirmSwitch { focus, .. } => (*focus).min(1),
        }
    }

    /// Step focus forward/backward (for Tab / Up / Down).
    pub fn step(&mut self, forward: bool) {
        match self {
            ModalKind::Game(f) => {
                let next = f.focus.step(forward);
                f.focus_control(next);
            }
            ModalKind::ConfirmRemove { focus, .. } | ModalKind::ConfirmSwitch { focus, .. } => {
                *focus = if *focus == 0 { 1 } else { 0 };
            }
        }
    }

    pub fn set_focus_index(&mut self, idx: usize) {
        match self {
            ModalKind::Game(f) => {
                let c = ModalControl::from_index(idx);
                f.focus_control(c);
            }
            ModalKind::ConfirmRemove { focus, .. } | ModalKind::ConfirmSwitch { focus, .. } => *focus = idx.min(1),
        }
    }

    pub fn is_game_form(&self) -> bool {
        matches!(self, ModalKind::Game(_))
    }

    pub fn game_form_mut(&mut self) -> Option<&mut GameForm> {
        match self {
            ModalKind::Game(f) => Some(f),
            _ => None,
        }
    }

    pub fn game_form(&self) -> Option<&GameForm> {
        match self {
            ModalKind::Game(f) => Some(f),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirms_default_to_cancel_and_toggle() {
        let mut m = ModalKind::confirm_remove("1".into(), "Doom".into());
        assert_eq!(m.focus_index(), 0);
        m.step(true);
        assert_eq!(m.focus_index(), 1);
        m.step(true);
        assert_eq!(m.focus_index(), 0);
        m.step(false);
        assert_eq!(m.focus_index(), 1);
        assert!(!m.is_game_form());
    }

    #[test]
    fn modal_controls_wrap_both_directions() {
        assert_eq!(ModalControl::Name.step(false), ModalControl::Save);
        assert_eq!(ModalControl::Save.step(true), ModalControl::Name);
        assert_eq!(ModalControl::from_index_wrap(-1), ModalControl::Save);
        assert!(ModalControl::Playtime.is_text());
        assert!(!ModalControl::Save.is_text());
    }

    #[test]
    fn settings_controls_cycle() {
        let mut c = SettingsControl::Save;
        c = c.step(true);
        assert_eq!(c, SettingsControl::AutoStart);
        assert_eq!(c.step(false), SettingsControl::Save);
    }

    #[test]
    fn form_requires_name_and_exe() {
        let mut f = GameForm::for_add();
        assert!(f.validate().is_err());
        f.name.insert_str("Portal 2");
        assert!(f.validate().is_err(), "exe required");
        f.exe_path.insert_str(r"C:\Games\portal2.exe");
        assert!(f.validate().is_ok());
    }

    #[test]
    fn bad_playtime_is_rejected() {
        let mut f = GameForm::for_add();
        f.name.insert_str("X");
        f.exe_path.insert_str("x.exe");
        f.playtime = TextField::new("", Filter::Text);
        assert!(f.validate().is_ok(), "empty playtime is allowed (= unchanged)");
        f.playtime = TextField::new("abc", Filter::Text);
        assert!(f.validate().is_err(), "non-numeric playtime must be rejected");
    }

    #[test]
    fn save_preserves_concurrent_playtime_when_untouched() {
        let mut base = Game::new("Doom", r"C:\D\d.exe");
        base.playtime_seconds = 3600; // 1.0h when modal opened
        let f = GameForm::for_edit(&base);

        // Meanwhile a game session ended and recorded 30 more minutes (1.5h total).
        let mut latest = base.clone();
        latest.playtime_seconds = 5400;

        let saved = f.apply_to(&base, Some(&latest)).unwrap();
        assert_eq!(saved.playtime_seconds, 5400, "concurrent playtime must be preserved!");
        assert!(!f.playtime_edited());
    }

    #[test]
    fn explicit_playtime_change_wins_and_normalizes_options() {
        let mut base = Game::new("Doom", r"C:\D\d.exe");
        base.playtime_seconds = 3600;
        base.args = Some("-old".into());
        let mut f = GameForm::for_edit(&base);
        f.playtime = TextField::new("2.5", Filter::Number);
        f.args = TextField::new("   ", Filter::Text);
        assert!(f.playtime_edited());
        let saved = f.apply_to(&base, Some(&base)).unwrap();
        assert_eq!(saved.playtime_seconds, 9000);
        assert_eq!(saved.args, None, "whitespace-only args become None");
        assert_eq!(saved.id, base.id);
    }

    #[test]
    fn formatting_only_edit_keeps_growing_playtime() {
        let mut base = Game::new("A", "a.exe");
        base.playtime_seconds = 3600; // text = "1.0"
        let mut f = GameForm::for_edit(&base);
        f.playtime = TextField::new("1", Filter::Number); // user removed ".0"
        let mut latest = base.clone();
        latest.playtime_seconds = 4000;
        let saved = f.apply_to(&base, Some(&latest)).unwrap();
        assert_eq!(saved.playtime_seconds, 4000);
    }

    #[test]
    fn new_game_gets_id_and_playtime() {
        let mut f = GameForm::for_add();
        f.name.insert_str("Half-Life");
        f.exe_path.insert_str(r"C:\hl\hl.exe");
        f.playtime = TextField::new("12.5", Filter::Number);
        let base = Game::new("tmp", "tmp");
        let g = f.apply_to(&base, None).unwrap();
        assert_eq!(g.playtime_seconds, (12.5 * 3600.0) as u64);
        assert_eq!(g.name, "Half-Life");
        assert_eq!(g.logo_path, None);
    }

    #[test]
    fn settings_browse_picks_survive_background_refresh() {
        let mut s = Settings::default();
        let mut f = SettingsForm::from_settings(&s);
        // User browses a new Afterburner path -> dirty = true
        f.set_afterburner(r"D:\Tools\MSIAfterburner.exe".into());
        assert!(f.dirty);

        // Background refresh happens (e.g. library updated because a game ended)
        s.ui_volume = 0.2;
        f.sync_from_saved(&s);

        assert_eq!(f.afterburner.text, r"D:\Tools\MSIAfterburner.exe", "unsaved Browse pick must survive!");
        assert!((f.to_settings().ui_volume - 0.6).abs() < 1e-6, "unsaved form volume also kept");

        // Once saved (dirty=false), sync works again
        let saved = f.to_settings();
        f.dirty = false;
        f.sync_from_saved(&saved);
        assert_eq!(f.afterburner.text, r"D:\Tools\MSIAfterburner.exe");
    }

    #[test]
    fn volume_clamps_and_formats() {
        let mut f = SettingsForm::from_settings(&Settings::default());
        assert_eq!(f.ui_volume_pct, 60);
        f.set_volume_pct(250);
        assert_eq!(f.ui_volume_pct, 100);
        f.nudge_volume(-5);
        assert_eq!(f.ui_volume_pct, 95);
        f.set_volume_pct(-10);
        assert_eq!(f.ui_volume_pct, 0);
        assert_eq!(f.to_settings().ui_volume, 0.0);
    }
}
