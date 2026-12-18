use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub(crate) struct SessionClock {
    started_at: Instant,
    suspended_at: Option<Instant>,
    finished_at: Option<Instant>,
    suspended_total: Duration,
}

impl SessionClock {
    pub(crate) fn new(started_at: Instant) -> Self {
        Self {
            started_at,
            suspended_at: None,
            finished_at: None,
            suspended_total: Duration::ZERO,
        }
    }

    pub(crate) fn elapsed_at(&self, now: Instant) -> Duration {
        let end = self.suspended_at.or(self.finished_at).unwrap_or(now);
        end.saturating_duration_since(self.started_at)
            .saturating_sub(self.suspended_total)
    }

    pub(crate) fn elapsed(&self) -> Duration {
        self.elapsed_at(Instant::now())
    }

    pub(crate) fn is_suspended(&self) -> bool {
        self.suspended_at.is_some()
    }

    pub(crate) fn suspend_at(&mut self, now: Instant) {
        if self.finished_at.is_none() && self.suspended_at.is_none() {
            self.suspended_at = Some(now);
        }
    }

    pub(crate) fn resume_at(&mut self, now: Instant) {
        if self.finished_at.is_some() {
            return;
        }
        if let Some(started) = self.suspended_at.take() {
            self.suspended_total = self
                .suspended_total
                .saturating_add(now.saturating_duration_since(started));
        }
    }

    pub(crate) fn finish_at(&mut self, now: Instant) {
        if self.finished_at.is_none() {
            self.finished_at = Some(now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::SessionClock;
    use std::time::{Duration, Instant};

    #[test]
    fn suspended_time_is_excluded_across_multiple_overlay_opens() {
        let start = Instant::now();
        let mut clock = SessionClock::new(start);
        clock.suspend_at(start + Duration::from_secs(10));
        assert_eq!(
            clock.elapsed_at(start + Duration::from_secs(60)),
            Duration::from_secs(10)
        );

        clock.resume_at(start + Duration::from_secs(70));
        assert_eq!(
            clock.elapsed_at(start + Duration::from_secs(80)),
            Duration::from_secs(20)
        );

        clock.suspend_at(start + Duration::from_secs(90));
        assert_eq!(
            clock.elapsed_at(start + Duration::from_secs(100)),
            Duration::from_secs(30)
        );

        clock.resume_at(start + Duration::from_secs(120));
        assert_eq!(
            clock.elapsed_at(start + Duration::from_secs(130)),
            Duration::from_secs(40)
        );
    }

    #[test]
    fn repeated_suspend_and_resume_calls_are_idempotent() {
        let start = Instant::now();
        let mut clock = SessionClock::new(start);
        clock.suspend_at(start + Duration::from_secs(10));
        clock.suspend_at(start + Duration::from_secs(20));
        assert_eq!(
            clock.elapsed_at(start + Duration::from_secs(30)),
            Duration::from_secs(10)
        );
        clock.resume_at(start + Duration::from_secs(40));
        clock.resume_at(start + Duration::from_secs(50));
        assert_eq!(
            clock.elapsed_at(start + Duration::from_secs(50)),
            Duration::from_secs(20)
        );
    }

    #[test]
    fn finish_freezes_elapsed_time_for_save_retries() {
        let start = Instant::now();
        let mut clock = SessionClock::new(start);
        clock.finish_at(start + Duration::from_secs(10));
        clock.finish_at(start + Duration::from_secs(20));
        clock.suspend_at(start + Duration::from_secs(30));
        clock.resume_at(start + Duration::from_secs(40));
        assert_eq!(
            clock.elapsed_at(start + Duration::from_secs(50)),
            Duration::from_secs(10)
        );
    }
}
