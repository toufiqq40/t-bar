//! XInput gamepad logic. Pure state machine is platform-independent and unit-tested.
//! Windows XInput loading (`xinput1_4.dll` -> `xinput1_3.dll`, ordinal 100 `XInputGetStateEx`
//! for the Guide/Home `0x0400` button) is at the bottom under `cfg(windows)`.

use std::time::Duration;

pub const BTN_DPAD_UP: u16 = 0x0001;
pub const BTN_DPAD_DOWN: u16 = 0x0002;
pub const BTN_DPAD_LEFT: u16 = 0x0004;
pub const BTN_DPAD_RIGHT: u16 = 0x0008;
pub const BTN_GUIDE: u16 = 0x0400;
pub const BTN_A: u16 = 0x1000;
pub const BTN_B: u16 = 0x2000;

pub const DEADZONE: i16 = 16000;
pub const REPEAT_INTERVAL: Duration = Duration::from_millis(190);
pub const GUIDE_TAP_MAX: Duration = Duration::from_millis(600);
pub const IDLE_POLL_MS: u32 = 80;
pub const ACTIVE_POLL_MS: u32 = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavEvent {
    Up,
    Down,
    Left,
    Right,
    /// Controller `A` button.
    Select,
    /// Controller `B` button.
    Back,
    /// Short tap of the Guide/Home button (`< 600 ms`, released, not a disconnect).
    GuideTap,
}

fn stick_direction(lx: i16, ly: i16) -> Option<NavEvent> {
    let x = (lx as i32).abs();
    let y = (ly as i32).abs();
    if x <= DEADZONE as i32 && y <= DEADZONE as i32 {
        return None;
    }
    if x >= y {
        Some(if lx > 0 { NavEvent::Right } else { NavEvent::Left })
    } else {
        Some(if ly > 0 { NavEvent::Up } else { NavEvent::Down })
    }
}

fn direction_of(buttons: u16, lx: i16, ly: i16) -> Option<NavEvent> {
    if buttons & BTN_DPAD_UP != 0 {
        return Some(NavEvent::Up);
    }
    if buttons & BTN_DPAD_DOWN != 0 {
        return Some(NavEvent::Down);
    }
    if buttons & BTN_DPAD_LEFT != 0 {
        return Some(NavEvent::Left);
    }
    if buttons & BTN_DPAD_RIGHT != 0 {
        return Some(NavEvent::Right);
    }
    stick_direction(lx, ly)
}

/// Per-controller tracker (`t` is monotonic time from an epoch of the caller's choosing).
#[derive(Debug)]
pub struct PadTracker {
    prev_buttons: u16,
    held_dir: Option<NavEvent>,
    next_repeat: Duration,
    guide_down_at: Option<Duration>,
}

impl Default for PadTracker {
    fn default() -> Self {
        Self { prev_buttons: 0, held_dir: None, next_repeat: Duration::ZERO, guide_down_at: None }
    }
}

impl PadTracker {
    pub fn prev_buttons(&self) -> u16 {
        self.prev_buttons
    }

    pub fn poll(&mut self, buttons: u16, lx: i16, ly: i16, connected: bool, t: Duration) -> Vec<NavEvent> {
        let mut out = Vec::new();
        if !connected {
            // A disconnect never counts as a Guide tap release (spec: ignore disconnects).
            self.prev_buttons = 0;
            self.held_dir = None;
            self.guide_down_at = None;
            return out;
        }

        // Directional input (D-pad or Left Stick) with 190 ms repeat.
        let dir = direction_of(buttons, lx, ly);
        if dir != self.held_dir {
            self.held_dir = dir;
            if let Some(d) = dir {
                out.push(d);
                self.next_repeat = t + REPEAT_INTERVAL;
            }
        } else if let Some(d) = dir {
            if t >= self.next_repeat {
                out.push(d);
                self.next_repeat = t + REPEAT_INTERVAL;
            }
        }

        // A (select) and B (back) fire once on press.
        if buttons & BTN_A != 0 && self.prev_buttons & BTN_A == 0 {
            out.push(NavEvent::Select);
        }
        if buttons & BTN_B != 0 && self.prev_buttons & BTN_B == 0 {
            out.push(NavEvent::Back);
        }

        // Guide/Home: short tap < 600 ms, toggles on RELEASE only.
        let g_now = buttons & BTN_GUIDE != 0;
        let g_prev = self.prev_buttons & BTN_GUIDE != 0;
        if g_now && !g_prev {
            self.guide_down_at = Some(t);
        } else if !g_now && g_prev {
            if let Some(start) = self.guide_down_at.take() {
                if t.saturating_sub(start) < GUIDE_TAP_MAX {
                    out.push(NavEvent::GuideTap);
                }
            }
        }

        self.prev_buttons = buttons;
        out
    }
}

// ---------------------------------------------------------------------------
// Windows XInput implementation
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[allow(non_snake_case)]
pub mod win32 {
    use super::*;
    use windows::core::{s, w};
    use windows::Win32::Foundation::{FreeLibrary, HMODULE, HWND};
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct XInputGamepad {
        pub wButtons: u16,
        pub bLeftTrigger: u8,
        pub bRightTrigger: u8,
        pub sThumbLX: i16,
        pub sThumbLY: i16,
        pub sThumbRX: i16,
        pub sThumbRY: i16,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct XInputState {
        pub dwPacketNumber: u32,
        pub Gamepad: XInputGamepad,
    }

    type GetStateFn = unsafe extern "system" fn(u32, *mut XInputState) -> u32;

    pub struct Gamepads {
        _lib: HMODULE,
        get_state: GetStateFn,
        get_state_ex: Option<GetStateFn>,
        trackers: [PadTracker; 4],
        epoch: std::time::Instant,
    }

    impl Drop for Gamepads {
        fn drop(&mut self) {
            if !self._lib.is_invalid() {
                unsafe {
                    let _ = FreeLibrary(self._lib);
                }
            }
        }
    }

    const _: () = assert!(std::mem::size_of::<XInputGamepad>() == 12);
    const _: () = assert!(std::mem::size_of::<XInputState>() == 16);

    impl Gamepads {
        pub fn load() -> Option<Self> {
            unsafe {
                let lib = LoadLibraryW(w!("xinput1_4.dll"))
                    .or_else(|_| LoadLibraryW(w!("xinput1_3.dll")))
                    .ok()?;
                let Some(get_state_ptr) = GetProcAddress(lib, s!("XInputGetState")) else {
                    let _ = FreeLibrary(lib);
                    return None;
                };
                let get_state: GetStateFn = std::mem::transmute(get_state_ptr);
                // Ordinal 100 exports XInputGetStateEx which includes the Guide/Home button (0x0400).
                // Ordinal pointers are small integers, hence the cast.
                let ex_ptr = GetProcAddress(lib, windows::core::PCSTR(100usize as *const u8));
                let get_state_ex: Option<GetStateFn> = ex_ptr.map(|f| std::mem::transmute(f));
                Some(Self {
                    _lib: lib,
                    get_state,
                    get_state_ex,
                    trackers: Default::default(),
                    epoch: std::time::Instant::now(),
                })
            }
        }

        /// True if any connected controller currently holds `A` or `B` (used to avoid leaking
        /// the button press that closed the overlay into the resumed game).
        pub fn confirm_or_back_held(&self) -> bool {
            self.trackers.iter().any(|t| (t.prev_buttons() & (BTN_A | BTN_B)) != 0)
        }

        /// Poll all four controller slots. Returns navigation events from any connected pad.
        pub fn poll(&mut self) -> Vec<NavEvent> {
            let t = self.epoch.elapsed();
            let mut events = Vec::new();
            for i in 0u32..4 {
                let mut st = XInputState::default();
                let ok = unsafe {
                    match self.get_state_ex {
                        Some(f) => f(i, &mut st) == 0,
                        None => (self.get_state)(i, &mut st) == 0,
                    }
                };
                if !ok {
                    events.extend(self.trackers[i as usize].poll(0, 0, 0, false, t));
                    continue;
                }
                let gp = st.Gamepad;
                events.extend(self.trackers[i as usize].poll(gp.wButtons, gp.sThumbLX, gp.sThumbLY, true, t));
            }
            events
        }
    }

    /// Ensure a window belongs to a thread before focusing — helper for focusing game windows.
    pub fn is_foreground_owned(hwnd: HWND) -> bool {
        unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() == hwnd }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ms(t: u64) -> Duration {
        Duration::from_millis(t)
    }

    #[test]
    fn guide_short_tap_fires_only_on_release_under_600ms() {
        let mut p = PadTracker::default();
        assert!(p.poll(BTN_GUIDE, 0, 0, true, ms(0)).is_empty(), "not on press!");
        assert!(p.poll(BTN_GUIDE, 0, 0, true, ms(100)).is_empty());
        assert_eq!(p.poll(0, 0, 0, true, ms(300)), vec![NavEvent::GuideTap]);
    }

    #[test]
    fn guide_hold_over_600ms_is_ignored() {
        let mut p = PadTracker::default();
        p.poll(BTN_GUIDE, 0, 0, true, ms(0));
        assert!(p.poll(BTN_GUIDE, 0, 0, true, ms(1000)).is_empty());
        assert!(p.poll(0, 0, 0, true, ms(1200)).is_empty(), "holds must not toggle");
    }

    #[test]
    fn guide_boundary_599_vs_600() {
        let mut a = PadTracker::default();
        a.poll(BTN_GUIDE, 0, 0, true, ms(0));
        assert_eq!(a.poll(0, 0, 0, true, ms(599)), vec![NavEvent::GuideTap]);
        let mut b = PadTracker::default();
        b.poll(BTN_GUIDE, 0, 0, true, ms(0));
        assert!(b.poll(0, 0, 0, true, ms(600)).is_empty(), "600 ms is not < 600 ms");
    }

    #[test]
    fn guide_disconnect_never_counts_as_tap() {
        let mut p = PadTracker::default();
        p.poll(BTN_GUIDE, 0, 0, true, ms(0));
        assert!(p.poll(0, 0, 0, false, ms(200)).is_empty(), "disconnect must be ignored");
        assert!(p.poll(0, 0, 0, true, ms(300)).is_empty(), "release after reconnect must not fire");
    }

    #[test]
    fn deadzone_and_dpad_directions() {
        let mut p = PadTracker::default();
        assert!(p.poll(0, 15000, -15000, true, ms(0)).is_empty(), "inside 16000 deadzone");
        assert_eq!(p.poll(0, -17000, 0, true, ms(10)), vec![NavEvent::Left]);
        assert_eq!(p.poll(BTN_DPAD_DOWN, 0, 0, true, ms(30)), vec![NavEvent::Down]);
        assert_eq!(p.poll(BTN_DPAD_RIGHT, 0, 0, true, ms(50)), vec![NavEvent::Right]);
        assert_eq!(p.poll(BTN_DPAD_UP, 0, 0, true, ms(70)), vec![NavEvent::Up]);
    }

    #[test]
    fn stick_vertical_and_repeat_timing() {
        let mut p = PadTracker::default();
        assert_eq!(p.poll(0, 200, 20000, true, ms(0)), vec![NavEvent::Up], "stick up is +ly");
        assert!(p.poll(0, 0, 21000, true, ms(189)).is_empty());
        assert_eq!(p.poll(0, 0, 21000, true, ms(190)), vec![NavEvent::Up]);
        assert_eq!(p.poll(0, 0, 22000, true, ms(380)), vec![NavEvent::Up]);
        // Released then pressed again -> immediate
        p.poll(0, 0, 0, true, ms(400));
        assert_eq!(p.poll(0, 18000, 0, true, ms(410)), vec![NavEvent::Right]);
    }

    #[test]
    fn a_and_b_fire_on_edge_only() {
        let mut p = PadTracker::default();
        assert_eq!(p.poll(BTN_A, 0, 0, true, ms(0)), vec![NavEvent::Select]);
        assert!(p.poll(BTN_A, 0, 0, true, ms(20)).is_empty());
        assert_eq!(p.poll(BTN_A | BTN_B, 0, 0, true, ms(40)), vec![NavEvent::Back]);
    }
}
