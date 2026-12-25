//! Time-based animation helpers and frame-pacing statistics.
//!
//! Every animation is sampled from *elapsed time* (never a frame counter) so the
//! motion speed is identical at 60 / 120 / 144 / 240 Hz.

use std::f32::consts::PI;

/// Sine ease-out: fast start, gentle landing. `t` is clamped to 0..=1.
pub fn ease_out_sine(t: f32) -> f32 {
    (t.clamp(0.0, 1.0) * PI / 2.0).sin()
}

/// Classic smoothstep `p*p*(3-2p)`, `p` clamped to 0..=1.
pub fn smoothstep(p: f32) -> f32 {
    let p = p.clamp(0.0, 1.0);
    p * p * (3.0 - 2.0 * p)
}

/// Linear interpolation.
pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Triangle wave 0 -> 1 -> 0 with the given period (seconds).
pub fn ping_pong(t_secs: f32, period_secs: f32) -> f32 {
    if !t_secs.is_finite() || !period_secs.is_finite() || period_secs <= 0.0 {
        return 0.0;
    }
    let x = (t_secs / period_secs).rem_euclid(1.0);
    if x < 0.5 {
        x * 2.0
    } else {
        2.0 - x * 2.0
    }
}

/// Number of initial frames ignored (first presents are always slow: shader/JIT warm-up).
pub const WARMUP_FRAMES: usize = 5;

/// Collects frame times (milliseconds) and summarises pacing quality.
#[derive(Debug, Default, Clone)]
pub struct FrameStats {
    seen: usize,
    frame_ms: Vec<f32>,
    total_ms: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Summary {
    pub frames: usize,
    pub avg_fps: f32,
    /// Average fps of the slowest 1 % of frames ("1 % low").
    pub low1_fps: f32,
    pub median_ms: f32,
    pub worst_ms: f32,
    /// Frames slower than 1.5x the median frame time (visible stutter).
    pub hitches: usize,
}

impl FrameStats {
    pub fn with_capacity(n: usize) -> Self {
        Self { seen: 0, frame_ms: Vec::with_capacity(n), total_ms: 0.0 }
    }

    /// Record the time between two consecutive frames.
    pub fn push(&mut self, dt_ms: f32) {
        self.seen += 1;
        if self.seen > WARMUP_FRAMES && dt_ms.is_finite() && dt_ms > 0.0 {
            self.frame_ms.push(dt_ms);
            self.total_ms += dt_ms as f64;
        }
    }

    pub fn len(&self) -> usize {
        self.frame_ms.len()
    }

    pub fn is_empty(&self) -> bool {
        self.frame_ms.is_empty()
    }

    /// Live average fps over everything recorded so far.
    pub fn live_fps(&self) -> f32 {
        if self.total_ms <= 0.0 {
            0.0
        } else {
            (self.frame_ms.len() as f64 * 1000.0 / self.total_ms) as f32
        }
    }

    pub fn summary(&self) -> Option<Summary> {
        if self.frame_ms.is_empty() {
            return None;
        }
        let n = self.frame_ms.len();
        let total: f64 = self.frame_ms.iter().map(|&x| x as f64).sum();
        let avg_fps = (n as f64 * 1000.0 / total) as f32;

        let mut sorted = self.frame_ms.clone();
        sorted.sort_by(f32::total_cmp);
        let median_ms = if n % 2 == 0 {
            (sorted[n / 2 - 1] + sorted[n / 2]) * 0.5
        } else {
            sorted[n / 2]
        };
        let worst_ms = *sorted.last().unwrap();

        let slow_count = (n / 100).max(1);
        let slow = &sorted[n - slow_count..];
        let slow_avg_ms = slow.iter().sum::<f32>() / slow_count as f32;
        let low1_fps = 1000.0 / slow_avg_ms;

        let hitches = sorted.iter().filter(|&&m| m > median_ms * 1.5).count();

        Some(Summary { frames: n, avg_fps, low1_fps, median_ms, worst_ms, hitches })
    }
}

/// Acceptance check from the spec: at least 120 fps on average.
pub fn meets_120fps(summary: &Summary) -> bool {
    summary.avg_fps >= 120.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn easing_endpoints() {
        assert!((ease_out_sine(0.0)).abs() < 1e-6);
        assert!((ease_out_sine(1.0) - 1.0).abs() < 1e-6);
        assert!(ease_out_sine(0.5) > 0.5, "ease-out is above linear at the midpoint");
        assert_eq!(ease_out_sine(5.0), ease_out_sine(1.0));
        assert_eq!(ease_out_sine(-1.0), 0.0);
    }

    #[test]
    fn smoothstep_values() {
        assert_eq!(smoothstep(0.0), 0.0);
        assert_eq!(smoothstep(1.0), 1.0);
        assert!((smoothstep(0.5) - 0.5).abs() < 1e-6);
        assert_eq!(smoothstep(2.0), 1.0);
    }

    #[test]
    fn ping_pong_shape() {
        assert!((ping_pong(0.0, 2.0)).abs() < 1e-6);
        assert!((ping_pong(1.0, 2.0) - 1.0).abs() < 1e-6);
        assert!((ping_pong(2.0, 2.0)).abs() < 1e-5);
        assert!((ping_pong(0.5, 2.0) - 0.5).abs() < 1e-6);
        assert_eq!(ping_pong(1.0, 0.0), 0.0);
    }

    #[test]
    fn perfect_144hz() {
        let mut s = FrameStats::with_capacity(1500);
        for _ in 0..1500 {
            s.push(1000.0 / 144.0);
        }
        let sum = s.summary().unwrap();
        assert_eq!(sum.frames, 1500 - WARMUP_FRAMES);
        assert!((sum.avg_fps - 144.0).abs() < 0.1);
        assert!((sum.low1_fps - 144.0).abs() < 0.1);
        assert_eq!(sum.hitches, 0);
        assert!(meets_120fps(&sum));
    }

    #[test]
    fn sixty_hz_fails_120_check() {
        let mut s = FrameStats::default();
        for _ in 0..600 {
            s.push(1000.0 / 60.0);
        }
        assert!(!meets_120fps(&s.summary().unwrap()));
    }

    #[test]
    fn hitches_are_counted() {
        let mut s = FrameStats::default();
        for i in 0..1000 {
            s.push(if i % 100 == 50 { 30.0 } else { 6.94 });
        }
        let sum = s.summary().unwrap();
        assert_eq!(sum.hitches, 10);
        assert!((sum.worst_ms - 30.0).abs() < 1e-3);
        assert!(sum.low1_fps < 100.0);
    }

    #[test]
    fn warmup_frames_are_ignored() {
        let mut s = FrameStats::default();
        for _ in 0..WARMUP_FRAMES {
            s.push(500.0);
        }
        assert!(s.is_empty());
        assert!(s.summary().is_none());
        s.push(7.0);
        assert_eq!(s.len(), 1);
    }

    #[test]
    fn rejects_garbage_samples() {
        let mut s = FrameStats::default();
        for _ in 0..(WARMUP_FRAMES + 3) {
            s.push(f32::NAN);
            s.push(-1.0);
        }
        assert!(s.is_empty());
    }
}
