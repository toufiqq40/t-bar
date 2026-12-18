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

pub fn spawn_gamepad_listener(app: AppHandle) {
    thread::spawn(move || {
        let Some(get_state_ex) = load_xinput_get_state_ex() else {
            return;
        };

        let mut guide_down_since: Option<Instant> = None;
        let mut prev_a = false;
        let mut prev_b = false;
        let mut prev_left = false;
        let mut prev_right = false;
        let mut prev_up = false;
        let mut prev_down = false;
        let mut last_repeat = Instant::now();

        loop {
            let bar_open = {
                let state = app.state::<AppState>();
                state
                    .bar_visible
                    .lock()
                    .map(|visible| *visible)
                    .unwrap_or(false)
            };

            let main_focused = if !bar_open {
                app.get_webview_window("main")
                    .and_then(|w| w.is_focused().ok())
                    .unwrap_or(false)
            } else {
                false
            };

            let ui_active = bar_open || main_focused;

            let mut any_connected = false;
            let mut any_guide = false;
            let mut any_a = false;
            let mut any_b = false;
            let mut any_left = false;
            let mut any_right = false;
            let mut any_up = false;
            let mut any_down = false;

            for idx in 0..4u32 {
                let mut xs = XInputState::default();
                let res = unsafe { get_state_ex(idx, &mut xs) };
                if res != 0 {
                    continue;
                }
                any_connected = true;
                let btn = xs.gamepad.buttons;
                if (btn & XINPUT_GUIDE) != 0 {
                    any_guide = true;
                }

                if ui_active {
                    if (btn & XINPUT_A) != 0 {
                        any_a = true;
                    }
                    if (btn & XINPUT_B) != 0 {
                        any_b = true;
                    }
                    if (btn & XINPUT_DPAD_LEFT) != 0 || xs.gamepad.thumb_lx < -STICK_DEADZONE {
                        any_left = true;
                    }
                    if (btn & XINPUT_DPAD_RIGHT) != 0 || xs.gamepad.thumb_lx > STICK_DEADZONE {
                        any_right = true;
                    }
                    if (btn & XINPUT_DPAD_UP) != 0 || xs.gamepad.thumb_ly > STICK_DEADZONE {
                        any_up = true;
                    }
                    if (btn & XINPUT_DPAD_DOWN) != 0 || xs.gamepad.thumb_ly < -STICK_DEADZONE {
                        any_down = true;
                    }
                }
            }

            // Short tap (< 600ms) toggles T-BAR; long hold to turn off controller is ignored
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
                let allow_repeat = now.duration_since(last_repeat) >= Duration::from_millis(190);

                if any_left && (!prev_left || allow_repeat) {
                    let _ = app.emit_to(target, if bar_open { "bar-nav" } else { "main-nav" }, -1);
                    last_repeat = now;
                }
                if any_right && (!prev_right || allow_repeat) {
                    let _ = app.emit_to(target, if bar_open { "bar-nav" } else { "main-nav" }, 1);
                    last_repeat = now;
                }
                if bar_open {
                    if any_up && (!prev_up || allow_repeat) {
                        let _ = app.emit_to("bar", "bar-nav-y", -1);
                        last_repeat = now;
                    }
                    if any_down && (!prev_down || allow_repeat) {
                        let _ = app.emit_to("bar", "bar-nav-y", 1);
                        last_repeat = now;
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

                prev_left = any_left;
                prev_right = any_right;
                prev_up = any_up;
                prev_down = any_down;
                prev_a = any_a;
                prev_b = any_b;

                thread::sleep(Duration::from_millis(20));
            } else {
                prev_left = false;
                prev_right = false;
                prev_up = false;
                prev_down = false;
                prev_a = false;
                prev_b = false;

                thread::sleep(Duration::from_millis(80));
            }
        }
    });
}
