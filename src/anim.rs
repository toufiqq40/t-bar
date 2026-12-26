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

}
