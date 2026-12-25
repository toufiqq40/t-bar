//! Internal event bus: `game-state-changed`, `library-updated`, `overlay-status-changed`, `app-error`.
//!
//! Every interested part calls [`EventBus::subscribe`] and receives its own channel.
//! Identical `app-error` messages are suppressed for 3 seconds so a failing loop can never spam dialogs.

use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const ERROR_SUPPRESS: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// A game started, stopped, was suspended/resumed or attached. `None` = no game.
    GameStateChanged { game_id: Option<String> },
    LibraryUpdated,
    OverlayStatusChanged,
    AppError(String),
}

#[derive(Default)]
struct Inner {
    subscribers: Vec<Sender<Event>>,
    recent_errors: HashMap<String, Instant>,
}

#[derive(Default)]
pub struct EventBus {
    inner: Mutex<Inner>,
}

impl EventBus {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn subscribe(&self) -> Receiver<Event> {
        let (tx, rx) = channel();
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).subscribers.push(tx);
        rx
    }

    /// Publish now. Returns `false` if the event was a suppressed duplicate error.
    pub fn publish(&self, event: Event) -> bool {
        self.publish_at(event, Instant::now())
    }

    /// Same as [`publish`](Self::publish) with an explicit clock (used by tests).
    pub fn publish_at(&self, event: Event, now: Instant) -> bool {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !inner.recent_errors.is_empty() {
            inner.recent_errors.retain(|_, t| now.saturating_duration_since(*t) < ERROR_SUPPRESS);
        }
        if let Event::AppError(msg) = &event {
            if inner.recent_errors.contains_key(msg) {
                return false;
            }
            if inner.recent_errors.len() >= 128 {
                if let Some(oldest_key) = inner
                    .recent_errors
                    .iter()
                    .min_by_key(|(_, t)| **t)
                    .map(|(k, _)| k.clone())
                {
                    inner.recent_errors.remove(&oldest_key);
                }
            }
            inner.recent_errors.insert(msg.clone(), now);
        }
        // Drop subscribers whose receiver no longer exists.
        inner.subscribers.retain(|tx| tx.send(event.clone()).is_ok());
        true
    }

    pub fn error(&self, msg: impl Into<String>) -> bool {
        self.publish(Event::AppError(msg.into()))
    }

    pub fn subscriber_count(&self) -> usize {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).subscribers.len()
    }
}

/// The one process-wide bus.
pub fn global() -> &'static EventBus {
    static BUS: OnceLock<EventBus> = OnceLock::new();
    BUS.get_or_init(EventBus::new)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drain(rx: &Receiver<Event>) -> Vec<Event> {
        rx.try_iter().collect()
    }

    #[test]
    fn delivers_to_every_subscriber() {
        let bus = EventBus::new();
        let a = bus.subscribe();
        let b = bus.subscribe();
        assert!(bus.publish(Event::LibraryUpdated));
        assert!(bus.publish(Event::GameStateChanged { game_id: Some("g1".into()) }));
        assert_eq!(drain(&a), vec![Event::LibraryUpdated, Event::GameStateChanged { game_id: Some("g1".into()) }]);
        assert_eq!(drain(&b).len(), 2);
    }

    #[test]
    fn duplicate_errors_suppressed_for_3_seconds() {
        let bus = EventBus::new();
        let rx = bus.subscribe();
        let t0 = Instant::now();
        assert!(bus.publish_at(Event::AppError("boom".into()), t0));
        assert!(!bus.publish_at(Event::AppError("boom".into()), t0 + Duration::from_millis(1)));
        assert!(!bus.publish_at(Event::AppError("boom".into()), t0 + Duration::from_millis(2999)));
        assert!(bus.publish_at(Event::AppError("boom".into()), t0 + Duration::from_millis(3000)));
        assert_eq!(drain(&rx).len(), 2);
    }

    #[test]
    fn different_errors_are_not_suppressed() {
        let bus = EventBus::new();
        let rx = bus.subscribe();
        let t0 = Instant::now();
        assert!(bus.publish_at(Event::AppError("a".into()), t0));
        assert!(bus.publish_at(Event::AppError("b".into()), t0));
        assert_eq!(drain(&rx).len(), 2);
    }

    #[test]
    fn non_error_events_are_never_suppressed() {
        let bus = EventBus::new();
        let rx = bus.subscribe();
        let t0 = Instant::now();
        for _ in 0..5 {
            assert!(bus.publish_at(Event::OverlayStatusChanged, t0));
        }
        assert_eq!(drain(&rx).len(), 5);
    }

    #[test]
    fn dead_subscribers_are_pruned() {
        let bus = EventBus::new();
        let keep = bus.subscribe();
        drop(bus.subscribe());
        assert_eq!(bus.subscriber_count(), 2);
        bus.publish(Event::LibraryUpdated);
        assert_eq!(bus.subscriber_count(), 1);
        assert_eq!(drain(&keep).len(), 1);
    }

    #[test]
    fn works_across_threads() {
        let bus = std::sync::Arc::new(EventBus::new());
        let rx = bus.subscribe();
        let b2 = bus.clone();
        std::thread::spawn(move || {
            b2.publish(Event::LibraryUpdated);
        })
        .join()
        .unwrap();
        assert_eq!(rx.recv_timeout(Duration::from_secs(1)).unwrap(), Event::LibraryUpdated);
    }
}
