//! Synthesised PCM sound cues (no external audio files).
//!
//! Exact spec waveforms / frequencies / durations / peak volumes live in `synth` (pure, unit-tested).
//! Playback on Windows streams those samples through `cpal` (approved stack).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cue {
    Open,
    Close,
    Move,
    Select,
    Kill,
}

#[derive(Clone, Copy)]
struct CueSpec {
    start_hz: f32,
    end_hz: f32,
    ramp_ms: f32,
    total_ms: f32,
    peak_factor: f32,
    shape: Shape,
}

#[derive(Clone, Copy)]
enum Shape {
    Sine,
    Triangle,
    Saw,
}

fn spec(cue: Cue) -> CueSpec {
    match cue {
        Cue::Open => CueSpec { start_hz: 320.0, end_hz: 640.0, ramp_ms: 130.0, total_ms: 220.0, peak_factor: 0.15, shape: Shape::Sine },
        Cue::Close => CueSpec { start_hz: 520.0, end_hz: 240.0, ramp_ms: 110.0, total_ms: 140.0, peak_factor: 0.12, shape: Shape::Sine },
        Cue::Move => CueSpec { start_hz: 760.0, end_hz: 920.0, ramp_ms: 32.0, total_ms: 50.0, peak_factor: 0.075, shape: Shape::Triangle },
        Cue::Select => CueSpec { start_hz: 520.0, end_hz: 880.0, ramp_ms: 85.0, total_ms: 150.0, peak_factor: 0.14, shape: Shape::Sine },
        Cue::Kill => CueSpec { start_hz: 220.0, end_hz: 90.0, ramp_ms: 170.0, total_ms: 220.0, peak_factor: 0.12, shape: Shape::Saw },
    }
}

/// Synthesise mono float samples in `-1.0..=1.0` for the given cue and sample rate.
/// Respects `ui_muted` and `ui_volume` (`0.0..=1.0`).
pub fn synth(cue: Cue, sample_rate: u32, ui_volume: f32, ui_muted: bool) -> Vec<f32> {
    if ui_muted || sample_rate == 0 || !ui_volume.is_finite() || ui_volume <= 0.0 {
        return Vec::new();
    }
    let s = spec(cue);
    let n = ((s.total_ms / 1000.0) * sample_rate as f32).round() as usize;
    if n == 0 {
        return Vec::new();
    }
    let vol = ui_volume.clamp(0.0, 1.0);
    let peak = vol * s.peak_factor;

    let mut out = Vec::with_capacity(n);
    let mut phase = 0.0f32; // cycles
    let fade_in = (sample_rate as f32 * 0.004) as usize; // 4 ms
    let fade_out = (sample_rate as f32 * 0.02) as usize; // 20 ms
    for i in 0..n {
        let t_ms = (i as f32 / sample_rate as f32) * 1000.0;
        let p = (t_ms / s.ramp_ms).clamp(0.0, 1.0);
        let freq = s.start_hz + (s.end_hz - s.start_hz) * p;
        phase += freq / sample_rate as f32;
        let frac = phase - phase.floor();
        let w = match s.shape {
            Shape::Sine => (std::f32::consts::TAU * frac).sin(),
            Shape::Triangle => {
                if frac < 0.5 {
                    4.0 * frac - 1.0
                } else {
                    3.0 - 4.0 * frac
                }
            }
            Shape::Saw => 2.0 * frac - 1.0,
        };
        let env_in = if fade_in > 0 { (i as f32 / fade_in as f32).min(1.0) } else { 1.0 };
        let env_out = if fade_out > 0 { ((n - 1 - i) as f32 / fade_out as f32).min(1.0) } else { 1.0 };
        out.push(w * peak * env_in * env_out);
    }
    out
}

#[cfg(windows)]
pub mod win32 {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

    use super::{synth, Cue};

    type Queue = Arc<Mutex<VecDeque<f32>>>;

    pub struct AudioPlayer {
        stream: Option<cpal::Stream>,
        device_name: Option<String>,
        stream_broken: Arc<AtomicBool>,
        last_play: Option<Instant>,
        channels: u16,
        sample_rate: u32,
        queue: Queue,
    }

    impl AudioPlayer {
        pub fn new() -> Self {
            Self {
                stream: None,
                device_name: None,
                stream_broken: Arc::new(AtomicBool::new(false)),
                last_play: None,
                channels: 2,
                sample_rate: 48_000,
                queue: Arc::new(Mutex::new(VecDeque::new())),
            }
        }

        /// Drop the output stream immediately so it cannot hold the audio device open or block sleep.
        pub fn release_stream(&mut self) {
            self.stream = None;
            self.device_name = None;
            self.last_play = None;
            self.stream_broken.store(false, Ordering::Relaxed);
            if let Ok(mut q) = self.queue.lock() {
                q.clear();
            }
        }

        /// Drop the output stream once idle long enough for the last cue to finish playing.
        pub fn release_if_idle(&mut self, idle: Duration) {
            if self.stream.is_none() {
                return;
            }
            let elapsed_ok = self.last_play.map(|t| t.elapsed() >= idle).unwrap_or(true);
            let queue_empty = self.queue.try_lock().map(|q| q.is_empty()).unwrap_or(false);
            if elapsed_ok && queue_empty {
                self.release_stream();
            }
        }

        /// Ensure an active stream on the current default output device.
        /// Returns `Some(true)` if a fresh stream was opened, `Some(false)` if reused, or `None` on failure.
        fn ensure_stream(&mut self) -> Option<bool> {
            let broken = self.stream_broken.swap(false, Ordering::Relaxed);
            let host = cpal::default_host();
            let device = host.default_output_device()?;
            let cur_name = device.name().ok();

            if self.stream.is_some() && !broken && (cur_name.is_none() || self.device_name == cur_name) {
                return Some(false);
            }

            // Stream errored or default output device changed: drop the stale stream before rebuilding.
            self.stream = None;
            self.device_name = None;
            if let Ok(mut q) = self.queue.lock() {
                q.clear();
            }

            let supported = device.default_output_config().ok()?;
            let sample_rate = supported.sample_rate().0;
            let channels = supported.channels().max(1);
            let mut cfg = supported.config();
            cfg.buffer_size = cpal::BufferSize::Default;

            let queue = self.queue.clone();
            let err_flag = self.stream_broken.clone();
            let err_cb = move |_e| {
                err_flag.store(true, Ordering::Relaxed);
            };
            let result = match supported.sample_format() {
                cpal::SampleFormat::F32 => device.build_output_stream(
                    &cfg,
                    move |data: &mut [f32], _| fill_f32(data, &queue),
                    err_cb,
                    None,
                ),
                cpal::SampleFormat::I16 => {
                    let q = queue.clone();
                    device.build_output_stream(
                        &cfg,
                        move |data: &mut [i16], _| fill_i16(data, &q),
                        err_cb,
                        None,
                    )
                }
                cpal::SampleFormat::U16 => {
                    let q = queue.clone();
                    device.build_output_stream(
                        &cfg,
                        move |data: &mut [u16], _| fill_u16(data, &q),
                        err_cb,
                        None,
                    )
                }
                _ => return None,
            };
            match result {
                Ok(stream) => {
                    if stream.play().is_err() {
                        return None;
                    }
                    self.stream = Some(stream);
                    self.device_name = cur_name;
                    self.channels = channels;
                    self.sample_rate = sample_rate;
                    Some(true)
                }
                Err(_) => None,
            }
        }

        pub fn play(&mut self, cue: Cue, ui_volume: f32, ui_muted: bool) {
            if ui_muted || !ui_volume.is_finite() || ui_volume <= 0.0 {
                return;
            }
            // Open lazily and reopen automatically after device changes or stream errors.
            if self.ensure_stream().is_none() {
                return;
            }
            let mono = synth(cue, self.sample_rate, ui_volume, false);
            if mono.is_empty() {
                return;
            }
            let ch = self.channels.max(1) as usize;
            if let Ok(mut q) = self.queue.try_lock() {
                // Never queue more than ~250 ms of clicks, keeping frame alignment intact.
                let max_frames = self.sample_rate as usize / 4;
                let target_len = (max_frames / 2) * ch;
                while q.len() > target_len {
                    for _ in 0..ch {
                        q.pop_front();
                    }
                }
                for s in mono {
                    for _ in 0..ch {
                        q.push_back(s);
                    }
                }
            }
            self.last_play = Some(Instant::now());
        }
    }

    fn fill_f32(data: &mut [f32], q: &Queue) {
        if let Ok(mut g) = q.try_lock() {
            for s in data {
                *s = g.pop_front().unwrap_or(0.0);
            }
        } else {
            data.fill(0.0);
        }
    }

    fn fill_i16(data: &mut [i16], q: &Queue) {
        if let Ok(mut g) = q.try_lock() {
            for s in data {
                *s = (g.pop_front().unwrap_or(0.0).clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
            }
        } else {
            data.fill(0);
        }
    }

    fn fill_u16(data: &mut [u16], q: &Queue) {
        if let Ok(mut g) = q.try_lock() {
            for s in data {
                *s = (((g.pop_front().unwrap_or(0.0).clamp(-1.0, 1.0) + 1.0) * 0.5) * u16::MAX as f32) as u16;
            }
        } else {
            data.fill(u16::MAX / 2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f32, b: f32, tol: f32) -> bool {
        (a - b).abs() <= tol
    }

    #[test]
    fn muted_and_zero_volume_make_no_sound() {
        for cue in [Cue::Open, Cue::Close, Cue::Move, Cue::Select, Cue::Kill] {
            assert!(synth(cue, 48000, 0.6, true).is_empty());
            assert!(synth(cue, 48000, 0.0, false).is_empty());
        }
    }

    #[test]
    fn exact_total_durations() {
        assert_eq!(synth(Cue::Open, 44100, 0.6, false).len(), (0.220 * 44100.0) as usize);
        assert_eq!(synth(Cue::Move, 48000, 0.6, false).len(), (0.050 * 48000.0) as usize);
        assert_eq!(synth(Cue::Close, 48000, 0.6, false).len(), 6720);
        assert_eq!(synth(Cue::Select, 48000, 0.6, false).len(), 7200);
        assert_eq!(synth(Cue::Kill, 48000, 0.6, false).len(), 10560);
    }

    #[test]
    fn peaks_match_spec_factors() {
        for (cue, factor) in [(Cue::Open, 0.15), (Cue::Close, 0.12), (Cue::Move, 0.075), (Cue::Select, 0.14), (Cue::Kill, 0.12)] {
            let buf = synth(cue, 48000, 1.0, false);
            let max = buf.iter().fold(0.0f32, |m, &v| m.max(v.abs()));
            assert!(approx(max, factor, factor * 0.03), "{cue:?}: max {max} expected {factor}");
        }
    }

    #[test]
    fn frequency_ramps_up_or_down_as_specified() {
        // Estimate frequency in first ~35 ms vs a window after the ramp ends (by zero crossings).
        let freq_in_window = |buf: &[f32], from: usize, to: usize| {
            let slice = &buf[from..to];
            let crossings = slice.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
            crossings as f32 / ((to - from) as f32 / 48000.0)
        };
        let open = synth(Cue::Open, 48000, 0.6, false);
        let early = freq_in_window(&open, 0, 40 * 48); // 0..40 ms -> ~340 Hz
        let late = freq_in_window(&open, 170 * 48, 218 * 48); // after 130ms ramp -> 640 Hz
        assert!(early > 300.0 && early < 390.0, "open early freq {early}");
        assert!(approx(late, 640.0, 25.0), "open late freq {late}");

        let close = synth(Cue::Close, 48000, 0.6, false);
        let c_late = freq_in_window(&close, 5280, 6720);
        assert!(approx(c_late, 240.0, 25.0), "close late freq {c_late}");
    }

    #[test]
    fn samples_are_bounded() {
        for cue in [Cue::Open, Cue::Close, Cue::Move, Cue::Select, Cue::Kill] {
            assert!(synth(cue, 48000, 1.0, false).iter().all(|v| v.is_finite() && v.abs() <= 1.0));
        }
    }
}
