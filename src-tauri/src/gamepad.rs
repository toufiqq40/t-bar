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

fn load_xinput_get_state_ex() -> Option<XInputGetStateExFn> {
    let dlls = ["xinput1_4.dll", "xinput1_3.dll"];
    for dll in dlls {
        let wide: Vec<u16> = dll.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let hmod = LoadLibraryW(wide.as_ptr());
            if hmod.is_null() {
                continue;
            }
            if let Some(proc) = GetProcAddress(hmod, 100usize as *const u8) {
                let func: XInputGetStateExFn = std::mem::transmute(proc as *const c_void);
                return Some(func);
            }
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
            return;
        };

        // Hoisted out of the loop: state lookups are cheap but pointless 50x/s.
        let state = app.state::<AppState>();

        let mut guide_down_since: Option<Instant> = None;
        let mut prev_a = false;
        let mut prev_b = false;
        let mut prev_dirs = [false; 4];
        let mut suppressed_dirs = [false; 4];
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
                main_focused = app
                    .get_webview_window("main")
                    .and_then(|w| w.is_focused().ok())
                    .unwrap_or(false);
                last_focus_check = Instant::now();
            }

            let ui_active = bar_open || main_focused;

            // The bar just opened: require a fresh press so a button or stick
            // that was already held does not immediately select or close it.
            if bar_open && !was_bar_open {
                prev_a = true;
                prev_b = true;
                prev_dirs = dirs;
                // A direction held from before the bar opened stays ignored
                // until it is released; otherwise a stale repeat deadline makes
                // the selection jump on the very next tick.
                suppressed_dirs = dirs;
                next_repeat = [Instant::now(); 4];
                main_focused = false;
            }
            if !bar_open {
                suppressed_dirs = [false; 4];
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
                let target = if bar_open { "bar" } else { "main" };
                let now = Instant::now();

                // Each direction repeats independently instead of one shared timer.
                for dir in [DIR_LEFT, DIR_RIGHT, DIR_UP, DIR_DOWN] {
                    if suppressed_dirs[dir] {
                        if !dirs[dir] {
                            suppressed_dirs[dir] = false;
                            next_repeat[dir] = now;
                        }
                        continue;
                    }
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
                        let event = if bar_open { "bar-nav" } else { "main-nav" };
                        let _ = app.emit_to(target, event, delta);
                    } else {
                        let delta = if dir == DIR_UP { -1 } else { 1 };
                        let _ = app.emit_to("bar", "bar-nav-y", delta);
                    }
                }

                if any_a && !prev_a {
                    let _ = app.emit_to(
                        target,
                        if bar_open {
                            "bar-select"
                        } else {
                            "main-select"
                        },
                        (),
                    );
                }
                if any_b && !prev_b {
                    let _ = app.emit_to(
                        target,
                        if bar_open { "bar-close" } else { "main-close" },
                        (),
                    );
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
