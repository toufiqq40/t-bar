//! Session timing and the 60-second frozen session badge (`last_session`).
//!
//! Stored exact seconds; `last_session` lives in backend memory so the badge stays
//! frozen for 60 s even if a bar/launcher window is closed and reopened within 60 s.

use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const FROZEN_BADGE_MS: u64 = 60_000;

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Monotonic elapsed clock anchored at first use.
pub fn mono_now() -> Duration {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastSession {
    pub game_id: String,
    pub frozen_elapsed_secs: u64,
    pub ended_at_ms: u64,
}

impl LastSession {
    /// True while less than 60 seconds have passed since the session ended.
    pub fn visible_at(&self, now: u64) -> bool {
        if now < self.ended_at_ms {
            // System clock jumped backwards slightly: treat as just ended.
            return true;
        }
        now - self.ended_at_ms < FROZEN_BADGE_MS
    }

    pub fn remaining_ms(&self, now: u64) -> u64 {
        if now <= self.ended_at_ms {
            FROZEN_BADGE_MS
        } else {
            FROZEN_BADGE_MS.saturating_sub(now - self.ended_at_ms)
        }
    }
}

static LAST_SESSION: Mutex<Option<LastSession>> = Mutex::new(None);

pub fn last_session() -> Option<LastSession> {
    LAST_SESSION.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn set_last_session(ls: LastSession) {
    *LAST_SESSION.lock().unwrap_or_else(|e| e.into_inner()) = Some(ls);
}

/// Called on a new session launch: clears the frozen badge immediately.
pub fn clear_last_session() {
    *LAST_SESSION.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frozen_for_60_seconds_then_hidden() {
        let ls = LastSession { game_id: "g1".into(), frozen_elapsed_secs: 125, ended_at_ms: 1_000_000 };
        assert!(ls.visible_at(1_000_000));
        assert!(ls.visible_at(1_059_999));
        assert!(!ls.visible_at(1_060_000), "hides at exactly 60 s");
        assert_eq!(ls.remaining_ms(1_030_000), 30_000);
        assert_eq!(ls.remaining_ms(1_080_000), 0);
    }

    #[test]
    fn survives_without_window() {
        clear_last_session();
        assert!(last_session().is_none());
        set_last_session(LastSession { game_id: "abc".into(), frozen_elapsed_secs: 61, ended_at_ms: 500 });
        assert_eq!(last_session().unwrap().frozen_elapsed_secs, 61);
        clear_last_session();
        assert!(last_session().is_none());
    }
}
