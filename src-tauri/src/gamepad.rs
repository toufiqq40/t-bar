use crate::state::AppState;
use std::ffi::c_void;
use std::thread;
use std::time::{Duration, Instant};
use tauri::AppHandle;
use tauri::{Emitter, Manager};

use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

#[repr(C)]
#[derive(Copy, Clone, Default)]
struct XInputGamepad {
    buttons: u16,
    left_trigger: u8,
    right_trigger: u8,
    thumb_lx: i16,
    thumb_ly: i16,
    thumb_rx: i16,
    thumb_ry: i16,
}

#[repr(C)]
#[derive(Copy, Clone, Default)]
struct XInputState {
    packet_number: u32,
    gamepad: XInputGamepad,
}

type XInputGetStateExFn = unsafe extern "system" fn(u32, *mut XInputState) -> u32;

const XINPUT_DPAD_UP: u16 = 0x0001;
const XINPUT_DPAD_DOWN: u16 = 0x0002;
const XINPUT_DPAD_LEFT: u16 = 0x0004;
const XINPUT_DPAD_RIGHT: u16 = 0x0008;
const XINPUT_A: u16 = 0x1000;
const XINPUT_B: u16 = 0x2000;
const XINPUT_GUIDE: u16 = 0x0400;
const STICK_DEADZONE: i16 = 16000;
const SHORT_TAP_MAX_MS: u64 = 600;
/// Fast polling only while the overlay is on screen and a pad is actually
/// connected. Every other state is a slow "presence" poll so the thread sleeps
/// instead of burning a core's worth of wakeups.
const ACTIVE_POLL_MS: u64 = 20;
const IDLE_POLL_MS: u64 = 120;
const DISCONNECTED_POLL_MS: u64 = 500;
const REPEAT_DELAY_MS: u64 = 190;
/// How often the (relatively costly) foreground-window check may run while no
/// input is happening. A fresh press always forces an immediate check.
const FOCUS_RECHECK_MS: u64 = 250;

/// How a loaded XInput module is probed. Ordinal 100 is the undocumented
/// export that also reports the Guide button; the documented
/// `XInputGetState` export never does, but it preserves ordinary
/// controller navigation inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum XInputProbe {
    Ordinal(usize),
    Name(&'static [u8]),
}

const XINPUT_PROBES: [XInputProbe; 2] = [
    XInputProbe::Ordinal(100),
    XInputProbe::Name(b"XInputGetState\0"),
];

/// Resolves an XInput entry point from a loaded module, preferring the
/// hidden ordinal and falling back to the documented export so controller
/// navigation keeps working when only the documented API is available.
fn resolve_xinput(
    mut lookup: impl FnMut(XInputProbe) -> Option<*const c_void>,
) -> Option<XInputGetStateExFn> {
    for probe in XINPUT_PROBES {
        if let Some(proc) = lookup(probe) {
            // Both exports share the (u32, *mut XInputState) -> u32 signature.
            return Some(unsafe { std::mem::transmute(proc) });
        }
    }
    None
}

fn load_xinput_get_state_ex() -> Option<XInputGetStateExFn> {
    let dlls = ["xinput1_4.dll", "xinput1_3.dll"];
    for dll in dlls {
        let wide: Vec<u16> = dll.encode_utf16().chain(std::iter::once(0)).collect();
        let hmod = unsafe { LoadLibraryW(wide.as_ptr()) };
        if hmod.is_null() {
            continue;
        }
        let resolved = resolve_xinput(|probe| unsafe {
            match probe {
                XInputProbe::Ordinal(ordinal) => {
                    GetProcAddress(hmod, ordinal as *const u8).map(|proc| proc as *const c_void)
                }
                XInputProbe::Name(name) => {
                    GetProcAddress(hmod, name.as_ptr()).map(|proc| proc as *const c_void)
                }
            }
        });
        if resolved.is_some() {
            return resolved;
        }
    }
    None
}

const DIR_LEFT: usize = 0;
const DIR_RIGHT: usize = 1;
const DIR_UP: usize = 2;
const DIR_DOWN: usize = 3;

fn read_pad(get_state_ex: XInputGetStateExFn) -> ([bool; 4], bool, bool, bool, bool) {
    let mut dirs = [false; 4];
    let mut any_connected = false;
    let mut any_guide = false;
    let mut any_a = false;
    let mut any_b = false;

    for idx in 0..4u32 {
        let mut xs = XInputState::default();
        let res = unsafe { get_state_ex(idx, &mut xs) };
        if res != 0 {
            // ERROR_DEVICE_NOT_CONNECTED (1167) is the common case; skip fast.
            continue;
        }
        any_connected = true;
        let btn = xs.gamepad.buttons;
        if (btn & XINPUT_GUIDE) != 0 {
            any_guide = true;
        }
        if (btn & XINPUT_A) != 0 {
            any_a = true;
        }
        if (btn & XINPUT_B) != 0 {
            any_b = true;
        }
        if (btn & XINPUT_DPAD_LEFT) != 0 || xs.gamepad.thumb_lx < -STICK_DEADZONE {
            dirs[DIR_LEFT] = true;
        }
        if (btn & XINPUT_DPAD_RIGHT) != 0 || xs.gamepad.thumb_lx > STICK_DEADZONE {
            dirs[DIR_RIGHT] = true;
        }
        if (btn & XINPUT_DPAD_UP) != 0 || xs.gamepad.thumb_ly > STICK_DEADZONE {
            dirs[DIR_UP] = true;
        }
        if (btn & XINPUT_DPAD_DOWN) != 0 || xs.gamepad.thumb_ly < -STICK_DEADZONE {
            dirs[DIR_DOWN] = true;
        }
    }

    (dirs, any_connected, any_guide, any_a, any_b)
}

pub fn spawn_gamepad_listener(app: AppHandle) {
    thread::spawn(move || {
        let Some(get_state_ex) = load_xinput_get_state_ex() else {
            // Not silent: without an entry point the whole controller
            // listener would otherwise just never appear to start.
            eprintln!("Gamepad navigation is unavailable: no usable XInput entry point was found.");
            return;
        };

        // Hoisted out of the loop: state lookups are cheap but pointless 50x/s.
        let state = app.state::<AppState>();

        let mut guide_down_since: Option<Instant> = None;
        let mut prev_a = false;
        let mut prev_b = false;
        let mut prev_dirs = [false; 4];
        let mut next_repeat = [Instant::now(); 4];
        let mut was_bar_open = false;
        let mut main_focused = false;
        let mut last_focus_check = Instant::now();

        loop {
            let bar_open = state
                .bar_visible
                .lock()
                .map(|visible| *visible)
                .unwrap_or(false);

            let (dirs, any_connected, any_guide, any_a, any_b) = read_pad(get_state_ex);

            // The foreground check is the most expensive part of a tick, so run
            // it only when it can change an outcome: right after the bar closes,
            // on any actual input, or on a slow heartbeat.
            let any_input = any_a || any_b || dirs.iter().any(|pressed| *pressed);
            if !bar_open
                && (was_bar_open
                    || any_input
                    || last_focus_check.elapsed() >= Duration::from_millis(FOCUS_RECHECK_MS))
            {
                main_focused = crate::native_window::is_focused();
                last_focus_check = Instant::now();
            }

            let ui_active = bar_open || main_focused;

            // The bar just opened: require a fresh press so a button or stick
            // that was already held does not immediately select or close it.
            if bar_open && !was_bar_open {
                prev_a = true;
                prev_b = true;
                prev_dirs = [true; 4];
                main_focused = false;
            }
            was_bar_open = bar_open;

            // Short tap (< 600ms) toggles T-BAR; a long hold is ignored.
            if !any_connected {
                guide_down_since = None;
            } else if any_guide && guide_down_since.is_none() {
                guide_down_since = Some(Instant::now());
            } else if !any_guide {
                if let Some(started) = guide_down_since.take() {
                    if started.elapsed() < Duration::from_millis(SHORT_TAP_MAX_MS) {
                        let _ = app.emit("home-button-toggle", ());
                    }
                }
            }

            if ui_active {
                let now = Instant::now();

                // Each direction repeats independently instead of one shared timer.
                for dir in [DIR_LEFT, DIR_RIGHT, DIR_UP, DIR_DOWN] {
                    if !dirs[dir] {
                        continue;
                    }
                    if (dir == DIR_UP || dir == DIR_DOWN) && !bar_open {
                        continue;
                    }
                    let fresh = !prev_dirs[dir];
                    if !fresh && now < next_repeat[dir] {
                        continue;
                    }
                    next_repeat[dir] = now + Duration::from_millis(REPEAT_DELAY_MS);
                    if dir == DIR_LEFT || dir == DIR_RIGHT {
                        let delta = if dir == DIR_LEFT { -1 } else { 1 };
                        if bar_open {
                            let _ = app.emit_to("bar", "bar-nav", delta);
                        } else {
                            crate::native_window::gamepad_navigate(delta);
                        }
                    } else {
                        let delta = if dir == DIR_UP { -1 } else { 1 };
                        let _ = app.emit_to("bar", "bar-nav-y", delta);
                    }
                }

                if any_a && !prev_a {
                    if bar_open {
                        let _ = app.emit_to("bar", "bar-select", ());
                    } else {
                        crate::native_window::gamepad_select();
                    }
                }
                if any_b && !prev_b {
                    if bar_open {
                        #[cfg(target_os = "windows")]
                        crate::native_overlay::close_from_input(app.clone());
                        #[cfg(not(target_os = "windows"))]
                        let _ = app.emit_to("bar", "bar-close", ());
                    } else {
                        crate::native_window::hide();
                    }
                }

                prev_dirs = dirs;
                prev_a = any_a;
                prev_b = any_b;
            } else {
                prev_dirs = [false; 4];
                prev_a = false;
                prev_b = false;
            }

            let sleep_ms = if ui_active {
                ACTIVE_POLL_MS
            } else if any_connected {
                IDLE_POLL_MS
            } else {
                DISCONNECTED_POLL_MS
            };
            thread::sleep(Duration::from_millis(sleep_ms));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "system" fn stub_get_state(_user_index: u32, _state: *mut XInputState) -> u32 {
        42
    }

    fn stub_ptr() -> *const c_void {
        stub_get_state as XInputGetStateExFn as *const c_void
    }

    #[test]
    fn prefers_the_hidden_ordinal_so_the_guide_button_stays_available() {
        let mut probes = Vec::new();
        let resolved = resolve_xinput(|probe| {
            probes.push(probe);
            Some(stub_ptr())
        });
        assert!(resolved.is_some());
        assert_eq!(
            probes,
            vec![XInputProbe::Ordinal(100)],
            "the Guide-button ordinal must be probed first"
        );
    }

    #[test]
    fn falls_back_to_the_documented_export_when_the_ordinal_is_missing() {
        let mut probes = Vec::new();
        let resolved = resolve_xinput(|probe| {
            probes.push(probe);
            match probe {
                XInputProbe::Ordinal(_) => None,
                XInputProbe::Name(_) => Some(stub_ptr()),
            }
        });
        let resolved = resolved.expect("navigation must survive without the hidden ordinal");
        assert_eq!(probes.len(), 2, "both probes must be attempted");
        let mut state = XInputState::default();
        assert_eq!(
            unsafe { resolved(0, &mut state) },
            42,
            "the fallback entry point must be callable"
        );
    }

    #[test]
    fn gives_up_only_when_no_export_resolves() {
        assert!(
            resolve_xinput(|_| None).is_none(),
            "without any export the listener reports unavailability instead of panicking"
        );
    }
}
