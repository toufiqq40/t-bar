//! Tiny shared runtime flags. (Full app state arrives in Milestone 3.)

use std::sync::atomic::{AtomicBool, Ordering};

static GAME_RUNNING: AtomicBool = AtomicBool::new(false);

/// True while a game launched/attached by T-BAR is running.
/// Milestone 3 will set this; Quit uses it to refuse closing mid-game.
pub fn game_running() -> bool {
    GAME_RUNNING.load(Ordering::Relaxed)
}

pub fn set_game_running(v: bool) {
    GAME_RUNNING.store(v, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flag_roundtrip() {
        set_game_running(true);
        assert!(game_running());
        set_game_running(false);
        assert!(!game_running());
    }
}
