//! Top-center transparent Dynamic Island Overlay Bar (`WS_POPUP | WS_EX_TOPMOST |
//! WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP`) with DirectComposition per-pixel alpha
//! and 144 Hz time-based morph animation.
//!
//! * Opening saves the foreground window, auto-detects any already-running library game,
//!   and suspends the active game via `NtSuspendProcess` + `suspend_journal.json`.
//! * Closing resumes the game, clears the journal, restores foreground focus, hides the
//!   window, and releases GPU icon bitmaps / swap chain target (RAM discipline).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicUsize, Ordering};
use std::time::Instant;

use windows::core::{w, Result, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTOPRIMARY};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SetFocus, VK_DOWN, VK_ESCAPE, VK_LBUTTON, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use tbar::gamepad::NavEvent;
use tbar::model::Game;
use tbar::overlay_state::{
    clean_game_display_name, compute_session_badge, is_ignorable_add_game_exe, ActionColumn, ActionPill, ConfirmCard,
    ConfirmKind, InFlight, MorphPhase, MorphState, OverlayFocus, OverlayZone, OVERFLOW_COLS, PAGE0_MAX_GAMES,
};
use tbar::{anim, overlay_tools, session_clock, ui_logic};

use super::gfx::Surface;
use super::overlay_view::{self, OverlayGame, OverlayHit, OverlayLayout, OverlayViewData};
use super::{native_ops, wic, window_main};

pub const CLASS_NAME: PCWSTR = w!("TBAR_OVERLAY_BAR");
const TIMER_TICK_ID: usize = 19;
const WM_OVERLAY_REFRESH: u32 = WM_APP + 10;
const REFRESH_TOOLS: usize = 0;
const REFRESH_WIFI_ONLY: usize = 1;
const REFRESH_OSD_ONLY: usize = 2;
static ESC_DOWN: AtomicBool = AtomicBool::new(false);
static OSD_FALLBACK_BUSY: AtomicBool = AtomicBool::new(false);
const WM_OVERLAY_CLOSE: u32 = WM_APP + 11;
const WM_OVERLAY_BACK: u32 = WM_APP + 12;
static TOGGLE_GUARD: InFlight = InFlight::new();
/// Wi-Fi radio state shared with background wlanapi thread: 0 = unknown, 1 = on, 2 = off.
static WIFI_STATE: AtomicU8 = AtomicU8::new(0);
static WIFI_BUSY: AtomicBool = AtomicBool::new(false);
static TOOLS_BUSY: AtomicBool = AtomicBool::new(false);

// Temporary low-level hooks installed ONLY while the overlay is open so clicking
// outside or pressing ESC closes Game Bar even if Windows blocked SetForegroundWindow.
static HOOK_HWND: AtomicUsize = AtomicUsize::new(0);
static HOOK_ACCEPTING: AtomicBool = AtomicBool::new(false);
static MOUSE_HOOK: AtomicUsize = AtomicUsize::new(0);
static KEY_HOOK: AtomicUsize = AtomicUsize::new(0);
static PILL_LEFT: AtomicI32 = AtomicI32::new(0);
static PILL_TOP: AtomicI32 = AtomicI32::new(0);
static PILL_RIGHT: AtomicI32 = AtomicI32::new(0);
static PILL_BOTTOM: AtomicI32 = AtomicI32::new(0);

unsafe extern "system" fn mouse_ll_proc(n_code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if n_code >= 0 && lparam.0 != 0 && HOOK_ACCEPTING.load(Ordering::Relaxed) {
            let msg = wparam.0 as u32;
            if msg == WM_LBUTTONDOWN || msg == WM_RBUTTONDOWN {
                let info = &*(lparam.0 as *const MSLLHOOKSTRUCT);
                let l = PILL_LEFT.load(Ordering::Relaxed);
                let t = PILL_TOP.load(Ordering::Relaxed);
                let r = PILL_RIGHT.load(Ordering::Relaxed);
                let b = PILL_BOTTOM.load(Ordering::Relaxed);
                if r > l && b > t {
                    let x = info.pt.x;
                    let y = info.pt.y;
                    if x < l || x > r || y < t || y > b {
                        let hwnd_usize = HOOK_HWND.load(Ordering::Relaxed);
                        if hwnd_usize != 0 {
                            let _ = PostMessageW(
                                Some(HWND(hwnd_usize as *mut std::ffi::c_void)),
                                WM_OVERLAY_CLOSE,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                    }
                }
            }
        }
        CallNextHookEx(None, n_code, wparam, lparam)
    }));
    res.unwrap_or_else(|_| CallNextHookEx(None, n_code, wparam, lparam))
}

unsafe extern "system" fn key_ll_proc(n_code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if n_code >= 0 && lparam.0 != 0 && HOOK_ACCEPTING.load(Ordering::Relaxed) {
            let msg = wparam.0 as u32;
            if msg == windows::Win32::UI::WindowsAndMessaging::WM_KEYUP
                || msg == windows::Win32::UI::WindowsAndMessaging::WM_SYSKEYUP
            {
                let info = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
                if info.vkCode == VK_ESCAPE.0 as u32 {
                    ESC_DOWN.store(false, Ordering::Relaxed);
                }
            } else if msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN {
                let info = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
                if info.vkCode == VK_ESCAPE.0 as u32 {
                    if ESC_DOWN.swap(true, Ordering::Relaxed) {
                        return LRESULT(1);
                    }
                    let hwnd_usize = HOOK_HWND.load(Ordering::Relaxed);
                    if hwnd_usize != 0 {
                        let _ = PostMessageW(
                            Some(HWND(hwnd_usize as *mut std::ffi::c_void)),
                            WM_OVERLAY_BACK,
                            WPARAM(0),
                            LPARAM(0),
                        );
                        return LRESULT(1);
                    }
                }
            }
        }
        CallNextHookEx(None, n_code, wparam, lparam)
    }));
    res.unwrap_or_else(|_| CallNextHookEx(None, n_code, wparam, lparam))
}

fn install_hooks(hwnd: HWND) {
    ESC_DOWN.store(false, Ordering::SeqCst);
    HOOK_HWND.store(hwnd.0 as usize, Ordering::SeqCst);
    HOOK_ACCEPTING.store(true, Ordering::SeqCst);
    unsafe {
        if MOUSE_HOOK.load(Ordering::SeqCst) == 0 {
            if let Ok(h) = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_ll_proc), None, 0) {
                MOUSE_HOOK.store(h.0 as usize, Ordering::SeqCst);
            }
        }
        if KEY_HOOK.load(Ordering::SeqCst) == 0 {
            if let Ok(h) = SetWindowsHookExW(WH_KEYBOARD_LL, Some(key_ll_proc), None, 0) {
                KEY_HOOK.store(h.0 as usize, Ordering::SeqCst);
            }
        }
    }
}

fn remove_hooks() {
    HOOK_ACCEPTING.store(false, Ordering::SeqCst);
    HOOK_HWND.store(0, Ordering::SeqCst);
    ESC_DOWN.store(false, Ordering::SeqCst);
    unsafe {
        let mh = MOUSE_HOOK.swap(0, Ordering::SeqCst);
        if mh != 0 {
            let _ = UnhookWindowsHookEx(HHOOK(mh as *mut std::ffi::c_void));
        }
        let kh = KEY_HOOK.swap(0, Ordering::SeqCst);
        if kh != 0 {
            let _ = UnhookWindowsHookEx(HHOOK(kh as *mut std::ffi::c_void));
        }
    }
}

fn post_refresh_kind(hwnd_usize: usize, kind: usize, extra: isize) {
    if hwnd_usize != 0 {
        unsafe {
            let hw = HWND(hwnd_usize as *mut std::ffi::c_void);
            if windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(hw)).as_bool() {
                let _ = PostMessageW(Some(hw), WM_OVERLAY_REFRESH, WPARAM(kind), LPARAM(extra));
            }
        }
    }
}

fn post_refresh(hwnd_usize: usize) {
    post_refresh_kind(hwnd_usize, REFRESH_TOOLS, 0);
}

struct OverlayState {
    hwnd: Cell<HWND>,
    dpi: Cell<u32>,
    surface: RefCell<Option<Surface>>,
    icons_gpu: RefCell<HashMap<String, (String, Option<ID2D1Bitmap>)>>,
    morph: RefCell<MorphState>,
    last_frame: RefCell<Option<Instant>>,
    pulse_epoch: Instant,

    focus: RefCell<OverlayFocus>,
    confirm: RefCell<Option<ConfirmCard>>,
    overflow_page: Cell<bool>,
    add_game_candidate: RefCell<Option<(u32, String, String)>>,
    layout: RefCell<Option<OverlayLayout>>,
    last_game_ids: RefCell<Vec<String>>,
    last_action_pills: RefCell<Vec<ActionPill>>,
    last_overflow_page: Cell<bool>,

    fg_before_open: Cell<usize>,
    suspended_pid: Cell<Option<u32>>,
    last_heartbeat_ms: Cell<u64>,
    heartbeat_pulsing: Cell<bool>,
    pending_resume: Cell<bool>,
    pending_resume_since_ms: Cell<u64>,
    osd_on: Cell<bool>,
    cached_ab: Cell<bool>,
    cached_rtss: Cell<bool>,
    last_proc_poll_ms: Cell<u64>,
    wifi_hovered: Cell<bool>,
    auto_detect_poll_last: Cell<u64>,
    live_active: Cell<bool>,
    last_render_key: Cell<Option<u64>>,
}

impl OverlayState {
    fn new() -> Self {
        Self {
            hwnd: Cell::new(HWND::default()),
            dpi: Cell::new(96),
            surface: RefCell::new(None),
            icons_gpu: RefCell::new(HashMap::new()),
            morph: RefCell::new(MorphState::new()),
            last_frame: RefCell::new(None),
            pulse_epoch: Instant::now(),
            focus: RefCell::new(OverlayFocus::default()),
            confirm: RefCell::new(None),
            overflow_page: Cell::new(false),
            add_game_candidate: RefCell::new(None),
            layout: RefCell::new(None),
            last_game_ids: RefCell::new(Vec::new()),
            last_action_pills: RefCell::new(Vec::new()),
            last_overflow_page: Cell::new(false),
            fg_before_open: Cell::new(0),
            suspended_pid: Cell::new(None),
            last_heartbeat_ms: Cell::new(0),
            heartbeat_pulsing: Cell::new(false),
            pending_resume: Cell::new(false),
            pending_resume_since_ms: Cell::new(0),
            osd_on: Cell::new(true),
            cached_ab: Cell::new(false),
            cached_rtss: Cell::new(false),
            last_proc_poll_ms: Cell::new(0),
            wifi_hovered: Cell::new(false),
            auto_detect_poll_last: Cell::new(0),
            live_active: Cell::new(false),
            last_render_key: Cell::new(None),
        }
    }
}

thread_local! {
    static OVERLAY: OverlayState = OverlayState::new();
}

pub fn create() -> Result<HWND> {
    unsafe {
        let hinst = GetModuleHandleW(None)?;
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP,
            CLASS_NAME,
            w!("T-BAR Overlay"),
            WS_POPUP,
            0,
            0,
            100,
            100,
            None,
            None,
            Some(hinst.into()),
            None,
        )?;
        OVERLAY.with(|o| {
            o.hwnd.set(hwnd);
            o.dpi.set(GetDpiForWindow(hwnd).max(96));
        });
        Ok(hwnd)
    }
}

pub fn is_visible() -> bool {
    OVERLAY.with(|o| o.morph.borrow().is_visible())
}

pub fn is_animating() -> bool {
    OVERLAY.with(|o| o.morph.borrow().is_animating())
}

pub fn has_pending_resume() -> bool {
    OVERLAY.with(|o| o.pending_resume.get())
}

pub fn flush_pending_resume() {
    OVERLAY.with(|o| o.try_flush_pending_resume());
}

pub fn toggle() {
    let Some(_guard) = TOGGLE_GUARD.try_acquire() else { return };
    if is_visible() {
        close();
    } else {
        open();
    }
}

pub fn open() {
    OVERLAY.with(|o| o.open());
}

pub fn close() {
    OVERLAY.with(|o| o.close());
}

/// Hide overlay immediately and retry resuming any suspended game up to 3 times.
/// Returns `true` when nothing remains suspended (safe to quit).
pub fn hide_immediate() -> bool {
    OVERLAY.with(|o| {
        for attempt in 0..3 {
            o.finish_hide();
            if o.suspended_pid.get().is_none() {
                return true;
            }
            if attempt < 2 {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
        o.suspended_pid.get().is_none()
    })
}

/// Called by the main message loop while `is_animating()` is true.
/// Waits on the swap chain's frame-latency handle for true 144 Hz vsync pacing.
pub fn tick_frame() {
    OVERLAY.with(|o| o.tick_frame());
}

pub fn on_gamepad(ev: NavEvent) {
    OVERLAY.with(|o| o.on_gamepad(ev));
}

pub fn wait_frame_handle_ms(timeout_ms: u32) {
    OVERLAY.with(|o| {
        if let Ok(sg) = o.surface.try_borrow() {
            if let Some(s) = sg.as_ref() {
                s.wait_frame(timeout_ms);
            }
        }
    });
}

fn date_time_strings(clock_24h: bool) -> (String, String) {
    let st = unsafe { GetLocalTime() };
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let m = MONTHS[(st.wMonth.saturating_sub(1) as usize).min(11)];
    let date = format!("{} {}", m, st.wDay);
    let time = ui_logic::format_clock(st.wHour as u32, st.wMinute as u32, clock_24h);
    (date, time)
}

use super::window_main::icon_source_key;

impl OverlayState {
    fn canvas_px(&self) -> (u32, u32, f32, f32) {
        let (cw, ch) = overlay_view::max_canvas_size();
        let scale = self.dpi.get().max(96) as f32 / 96.0;
        ((cw * scale).ceil() as u32, (ch * scale).ceil() as u32, cw, ch)
    }

    fn set_no_activate(&self, no_activate: bool) {
        let hwnd = self.hwnd.get();
        if hwnd.0.is_null() {
            return;
        }
        unsafe {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let flag = WS_EX_NOACTIVATE.0 as isize;
            let next = if no_activate { ex | flag } else { ex & !flag };
            if next != ex {
                let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next);
            }
        }
    }

    fn position_top_center(&self) {
        let hwnd = self.hwnd.get();
        unsafe {
            let fg_hwnd = HWND(self.fg_before_open.get() as *mut std::ffi::c_void);
            let mon = if !fg_hwnd.0.is_null() {
                windows::Win32::Graphics::Gdi::MonitorFromWindow(fg_hwnd, MONITOR_DEFAULTTOPRIMARY)
            } else {
                MonitorFromPoint(windows::Win32::Foundation::POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY)
            };
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            let rc = if GetMonitorInfoW(mon, &mut mi).as_bool() {
                mi.rcMonitor
            } else {
                RECT { left: 0, top: 0, right: 1920, bottom: 1080 }
            };
            let mon_dpi = GetDpiForWindow(hwnd).max(96);
            self.dpi.set(mon_dpi);
            let (wpx, hpx, _, _) = self.canvas_px();
            let x = rc.left + ((rc.right - rc.left) - wpx as i32) / 2;
            let y = rc.top + 6;
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, wpx as i32, hpx as i32, SWP_NOACTIVATE);
        }
    }

    fn ensure_surface(&self) -> bool {
        if self.surface.borrow().is_some() {
            return true;
        }
        let hwnd = self.hwnd.get();
        let (wpx, hpx, _, _) = self.canvas_px();
        let dpi = self.dpi.get();
        let created = window_main::with_gfx(|gfx| Surface::new_composition(gfx, hwnd, wpx, hpx, dpi));
        match created {
            Some(Ok(surf)) => {
                *self.surface.borrow_mut() = Some(surf);
                true
            }
            _ => false,
        }
    }

    fn open(&self) {
        // Reopening while waiting for button release cancels the pending resume cleanly.
        self.pending_resume.set(false);
        let was_hidden = !self.morph.borrow().is_visible();
        if was_hidden {
            // Save foreground game window BEFORE activating the overlay.
            let fg = native_ops::foreground_window();
            let my_hwnd = self.hwnd.get().0 as usize;
            let launcher_hwnd = window_main::hwnd().0 as usize;
            if fg != 0 && fg != my_hwnd && fg != launcher_hwnd {
                self.fg_before_open.set(fg);
            } else {
                self.fg_before_open.set(0);
            }

            // Remove uninstalled/deleted games (and their icon cache) only on open, then
            // auto-detect any already-running library game (launches Afterburner -m).
            window_main::prune_missing_games();
            window_main::auto_detect_running_game();

            // Always land on Page 0, slot 0 (running game if playing, else most recently played).
            self.overflow_page.set(false);
            {
                let mut f = self.focus.borrow_mut();
                f.zone = OverlayZone::Games;
                f.game_idx = 0;
                f.action_idx = 0;
            }

            // Detect an untracked foreground app so "Add Game" can appear in the action panel.
            let candidate = {
                let snap = window_main::overlay_snapshot();
                if snap.active_game_id.is_none() && self.fg_before_open.get() != 0 {
                    tbar::process_mgr::win32::window_pid_and_title(self.fg_before_open.get()).and_then(|(pid, title)| {
                        let (_, exe_path) = tbar::process_mgr::win32::process_identity(pid)?;
                        if is_ignorable_add_game_exe(&exe_path) || window_main::is_exe_in_library(&exe_path) {
                            None
                        } else {
                            let name = clean_game_display_name(&title, &exe_path);
                            Some((pid, exe_path, name))
                        }
                    })
                } else {
                    None
                }
            };
            *self.add_game_candidate.borrow_mut() = candidate;

            // Isolate XInput via Heartbeat Suspend (suspends game with crash-safe journal, then
            // briefly pulses NtResumeProcess every ~4.2 s so Windows never flags "Not Responding").
            if self.suspended_pid.get().is_none() {
                if let Some((pid, data_dir)) = window_main::active_suspend_target() {
                    if native_ops::suspend_with_journal(&data_dir, pid).is_ok() {
                        self.suspended_pid.set(Some(pid));
                        self.last_heartbeat_ms.set(session_clock::now_ms());
                        self.heartbeat_pulsing.set(false);
                        window_main::set_session_paused(true);
                    }
                }
            }

            // Refresh tool process cache and Wi-Fi state asynchronously on open.
            self.refresh_proc_cache(true);
            refresh_wifi_async(self.hwnd.get().0 as usize);
            self.wifi_hovered.set(false);
            *self.confirm.borrow_mut() = None;
            self.position_top_center();
            self.ensure_surface();
            // Always show with WS_EX_NOACTIVATE on frame 0 so fullscreen games (even
            // externally launched ones on the first Guide tap) never minimize.
            let game_active = window_main::has_active_session();
            self.set_no_activate(true);
            unsafe {
                let _ = ShowWindow(self.hwnd.get(), SW_SHOWNOACTIVATE);
            }
            // Only remove WS_EX_NOACTIVATE and take keyboard focus when no game is running.
            if !game_active && self.morph.borrow().phase() != MorphPhase::Closing {
                self.set_no_activate(false);
                unsafe {
                    let _ = SetForegroundWindow(self.hwnd.get());
                    let _ = SetFocus(Some(self.hwnd.get()));
                }
            }
            install_hooks(self.hwnd.get());
        } else {
            // Reopening mid-close must re-enable the low-level hooks.
            install_hooks(self.hwnd.get());
        }

        let reduced = native_ops::reduced_motion();
        self.morph.borrow_mut().start_open(reduced);
        *self.last_frame.borrow_mut() = Some(Instant::now());
        self.render();
        self.update_timer();
    }

    fn close(&self) {
        if !self.morph.borrow().is_visible() {
            return;
        }
        HOOK_ACCEPTING.store(false, Ordering::SeqCst);
        *self.confirm.borrow_mut() = None;
        let reduced = native_ops::reduced_motion();
        self.morph.borrow_mut().start_close(reduced);
        *self.last_frame.borrow_mut() = Some(Instant::now());

        // Defer resuming the game & restoring foreground until the confirming controller
        // button (A/B), mouse button, or key (Enter/Space/Esc) is released so the game
        // never receives the same input that closed the overlay.
        if self.suspended_pid.get().is_some() || self.fg_before_open.get() != 0 {
            self.pending_resume.set(true);
            self.pending_resume_since_ms.set(session_clock::now_ms());
        }

        if reduced {
            self.finish_hide_deferred();
        } else {
            self.render();
        }
    }

    fn inputs_released(&self) -> bool {
        if window_main::any_pad_button_held() {
            return false;
        }
        unsafe {
            let vks = [VK_LBUTTON.0 as i32, VK_RETURN.0 as i32, VK_SPACE.0 as i32, VK_ESCAPE.0 as i32];
            for vk in vks {
                if (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 {
                    return false;
                }
            }
        }
        true
    }

    fn try_flush_pending_resume(&self) {
        if !self.pending_resume.get() {
            return;
        }
        let elapsed = session_clock::now_ms().saturating_sub(self.pending_resume_since_ms.get());
        // Require at least 80 ms settle time + all confirm inputs released (600 ms safety cap).
        if (elapsed >= 80 && self.inputs_released()) || elapsed >= 600 {
            self.pending_resume.set(false);
            self.resume_and_restore_fg();
        }
    }

    fn resume_and_restore_fg(&self) {
        self.pending_resume.set(false);
        self.heartbeat_pulsing.set(false);
        if let Some(pid) = self.suspended_pid.take() {
            let resumed = match window_main::data_dir() {
                Some(data_dir) => match native_ops::resume_with_journal(&data_dir, pid) {
                    Ok(()) => true,
                    Err(_) => {
                        // Keep suspended_pid and re-arm pending_resume so the main loop retries.
                        self.suspended_pid.set(Some(pid));
                        self.pending_resume.set(true);
                        self.pending_resume_since_ms.set(session_clock::now_ms());
                        false
                    }
                },
                None => true,
            };
            if resumed {
                window_main::set_session_paused(false);
            }
        }
        let fg = self.fg_before_open.take();
        if fg != 0 {
            native_ops::restore_foreground(fg);
        }
    }

    fn finish_hide_deferred(&self) {
        remove_hooks();
        unsafe {
            let _ = KillTimer(Some(self.hwnd.get()), TIMER_TICK_ID);
            let _ = ShowWindow(self.hwnd.get(), SW_HIDE);
        }
        self.icons_gpu.borrow_mut().clear();
        *self.surface.borrow_mut() = None;
        *self.last_frame.borrow_mut() = None;
        *self.layout.borrow_mut() = None;
        self.last_render_key.set(None);
        window_main::trim_gpu();
        self.try_flush_pending_resume();
    }

    fn finish_hide(&self) {
        remove_hooks();
        self.resume_and_restore_fg();
        unsafe {
            let _ = KillTimer(Some(self.hwnd.get()), TIMER_TICK_ID);
            let _ = ShowWindow(self.hwnd.get(), SW_HIDE);
        }
        // Release GPU icon bitmaps and swap chain surface while hidden (RAM discipline).
        self.icons_gpu.borrow_mut().clear();
        *self.surface.borrow_mut() = None;
        *self.last_frame.borrow_mut() = None;
        *self.layout.borrow_mut() = None;
        self.last_render_key.set(None);
        window_main::trim_gpu();
    }

    fn tick_frame(&self) {
        self.try_flush_pending_resume();
        if !self.morph.borrow().is_animating() {
            return;
        }
        let now = Instant::now();
        let dt_ms = {
            let mut lf = self.last_frame.borrow_mut();
            let prev = lf.unwrap_or(now);
            *lf = Some(now);
            // Clamp delta so a system hitch or sleep never teleports the spring animation.
            (now - prev).as_secs_f32() * 1000.0
        }
        .clamp(0.0, 50.0);
        let should_hide = self.morph.borrow_mut().step(dt_ms);
        if should_hide {
            self.finish_hide_deferred();
        } else {
            self.render();
        }
    }

    fn update_timer(&self) {
        unsafe {
            if self.morph.borrow().is_visible() {
                // 20 ms tick during the brief heartbeat resume pulse, 50 ms when active/suspended, else 1s.
                let ms = if self.heartbeat_pulsing.get() {
                    20
                } else if self.live_active.get() || self.suspended_pid.get().is_some() {
                    50
                } else {
                    1000
                };
                SetTimer(Some(self.hwnd.get()), TIMER_TICK_ID, ms, None);
            } else {
                let _ = KillTimer(Some(self.hwnd.get()), TIMER_TICK_ID);
            }
        }
    }

    fn refresh_proc_cache(&self, force: bool) {
        let now_ms = session_clock::now_ms();
        if force || now_ms.saturating_sub(self.last_proc_poll_ms.get()) >= 2000 {
            self.last_proc_poll_ms.set(now_ms);
            let (ab, rtss) = overlay_tools::win32::tools_running_pair();
            self.cached_ab.set(ab);
            self.cached_rtss.set(rtss);
            if rtss {
                let (_ab_path, rtss_path) = window_main::settings_tool_paths();
                if let Some(vis) = overlay_tools::win32::query_osd_visible(&rtss_path) {
                    self.osd_on.set(vis);
                }
            } else {
                self.osd_on.set(true);
            }
        }
    }

    fn on_timer(&self) {
        if !self.morph.borrow().is_visible() {
            return;
        }
        let now_ms = session_clock::now_ms();
        // Heartbeat Suspend: briefly pulse NtResumeProcess (~20 ms every 4200 ms) so Windows
        // stays safely under its 5000 ms "Not Responding" ghost-window timeout while minimizing input leaks.
        // Skip pulsing while closing or waiting to flush resume so we never re-suspend a closing session.
        if self.morph.borrow().phase() != MorphPhase::Closing && !self.pending_resume.get() {
            if let Some(pid) = self.suspended_pid.get() {
                let elapsed = now_ms.saturating_sub(self.last_heartbeat_ms.get());
                if !self.heartbeat_pulsing.get() && elapsed >= 4200 {
                    if native_ops::resume_pid(pid).is_ok() {
                        self.heartbeat_pulsing.set(true);
                        self.last_heartbeat_ms.set(now_ms);
                        self.update_timer();
                    }
                } else if self.heartbeat_pulsing.get() && elapsed >= 20 {
                    if native_ops::suspend_pid(pid).is_ok() {
                        self.heartbeat_pulsing.set(false);
                        self.last_heartbeat_ms.set(now_ms);
                        self.update_timer();
                    } else {
                        let alive = tbar::process_mgr::win32::is_pid_alive(pid);
                        if !alive || elapsed >= 250 {
                            // Process exited, or re-suspend kept failing while process is already resumed & running:
                            // stop 50 Hz pulsing, clear journal, and unpause playtime.
                            self.heartbeat_pulsing.set(false);
                            self.suspended_pid.set(None);
                            self.last_heartbeat_ms.set(now_ms);
                            if let Some(d) = window_main::data_dir() {
                                let _ = tbar::suspend_journal::clear(&d);
                            }
                            window_main::set_session_paused(false);
                            self.update_timer();
                            if alive {
                                // Fail safely: don't leave the overlay open over a live running game.
                                self.close();
                            }
                        }
                    }
                }
            }
        }

        // Periodically check for a running game every 4 s if none is tracked yet.
        if !self.live_active.get() && now_ms.saturating_sub(self.auto_detect_poll_last.get()) >= 4000 {
            self.auto_detect_poll_last.set(now_ms);
            window_main::auto_detect_running_game();
            if window_main::has_active_session() {
                self.set_no_activate(true);
            }
        }
        self.refresh_proc_cache(false);
        if !self.morph.borrow().is_animating() {
            if self.live_active.get() {
                // Keep the LIVE badge dot pulse smooth while a game is active.
                self.render();
            } else {
                self.render_if_dirty();
            }
        }
    }

    fn compute_render_key(&self) -> u64 {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};
        let mut h = DefaultHasher::new();
        let snap = window_main::overlay_snapshot();
        snap.games.len().hash(&mut h);
        for g in &snap.games {
            g.id.hash(&mut h);
            g.name.hash(&mut h);
            g.exe_path.hash(&mut h);
            g.logo_path.hash(&mut h);
            g.playtime_seconds.hash(&mut h);
        }
        if let Some(ls) = session_clock::last_session() {
            let now = session_clock::now_ms();
            ls.visible_at(now).hash(&mut h);
            ls.game_id.hash(&mut h);
            ls.frozen_elapsed_secs.hash(&mut h);
            ls.ended_at_ms.hash(&mut h);
        } else {
            false.hash(&mut h);
        }
        snap.clock_24h.hash(&mut h);
        snap.active_game_id.hash(&mut h);
        snap.active_elapsed_secs.hash(&mut h);
        self.suspended_pid.get().hash(&mut h);
        // Clock changes once per minute.
        (session_clock::now_ms() / 60_000).hash(&mut h);
        self.dpi.get().hash(&mut h);
        self.cached_ab.get().hash(&mut h);
        self.cached_rtss.get().hash(&mut h);
        self.osd_on.get().hash(&mut h);
        TOOLS_BUSY.load(Ordering::Relaxed).hash(&mut h);
        WIFI_BUSY.load(Ordering::Relaxed).hash(&mut h);
        WIFI_STATE.load(Ordering::Relaxed).hash(&mut h);
        if let Ok(cand) = self.add_game_candidate.try_borrow() {
            cand.is_some().hash(&mut h);
            if let Some((pid, name, exe)) = cand.as_ref() {
                pid.hash(&mut h);
                name.hash(&mut h);
                exe.hash(&mut h);
            }
        }
        self.wifi_hovered.get().hash(&mut h);
        self.overflow_page.get().hash(&mut h);
        if let Ok(c) = self.confirm.try_borrow() {
            format!("{c:?}").hash(&mut h);
        }
        if let Ok(f) = self.focus.try_borrow() {
            format!("{f:?}").hash(&mut h);
        }
        h.finish()
    }

    fn render_if_dirty(&self) {
        let key = self.compute_render_key();
        if self.last_render_key.get() == Some(key) {
            return;
        }
        if self.render() {
            self.last_render_key.set(Some(key));
        }
    }

    fn build_view_data(&self) -> OverlayViewData {
        let snap = window_main::overlay_snapshot();
        let ab = self.cached_ab.get();
        let rtss = self.cached_rtss.get();
        let tools_running = ab || rtss;
        let game_running = snap.active_game_id.is_some();
        self.live_active.set(game_running);

        let can_add_game = !game_running && self.add_game_candidate.borrow().is_some();
        let actions = ActionColumn::compute(game_running, ab, rtss, can_add_game);
        let now_ms = session_clock::now_ms();
        let ls = session_clock::last_session();
        let badge = compute_session_badge(snap.active_elapsed_secs, ls.as_ref(), now_ms);
        let (date_text, time_text) = date_time_strings(snap.clock_24h);

        let games: Vec<OverlayGame> = snap
            .games
            .into_iter()
            .map(|g| {
                let running = snap.active_game_id.as_deref() == Some(g.id.as_str());
                OverlayGame { game: g, running }
            })
            .collect();

        let overflow = self.overflow_page.get() && games.len() > PAGE0_MAX_GAMES;
        if self.overflow_page.get() && !overflow {
            self.overflow_page.set(false);
        }

        let mut focus = self.focus.borrow().clone();
        if overflow {
            let overflow_count = overlay_view::overflow_count(games.len());
            focus.zone = OverlayZone::Games;
            if focus.game_idx >= overflow_count {
                focus.game_idx = overflow_count.saturating_sub(1);
            }
        } else {
            let page0_count = games.len().min(PAGE0_MAX_GAMES);
            let has_more = games.len() > PAGE0_MAX_GAMES;
            focus.clamp_page0(page0_count, has_more, actions.pills.len());
        }
        *self.focus.borrow_mut() = focus.clone();

        let pulse_t = anim::ping_pong(self.pulse_epoch.elapsed().as_secs_f32(), 1.4);
        let wifi_enabled = match WIFI_STATE.load(Ordering::Relaxed) {
            1 => Some(true),
            2 => Some(false),
            _ => None,
        };

        OverlayViewData {
            games,
            actions,
            osd_on: self.osd_on.get(),
            tools_running,
            tools_busy: TOOLS_BUSY.load(Ordering::Relaxed),
            wifi_enabled,
            wifi_busy: WIFI_BUSY.load(Ordering::Relaxed),
            wifi_hovered: self.wifi_hovered.get(),
            badge,
            date_text,
            time_text,
            focus,
            confirm: self.confirm.borrow().clone(),
            overflow_page: overflow,
            pulse_t,
        }
    }

    fn icon_bitmap_for(&self, surf: &Surface, game: &Game) -> Option<ID2D1Bitmap> {
        let key = icon_source_key(game);
        if let Some((ck, bmp)) = self.icons_gpu.borrow().get(&game.id) {
            if *ck == key {
                return bmp.clone();
            }
        }
        let bmp = window_main::icon_file_for(game).and_then(|img| {
            wic::decode_circle_pbgra(&img, 128)
                .ok()
                .and_then(|pbgra| surf.create_pm_bitmap(&pbgra, 128, 128).ok())
        });
        self.icons_gpu.borrow_mut().insert(game.id.clone(), (key, bmp.clone()));
        bmp
    }

    fn render(&self) -> bool {
        if !self.morph.borrow().is_visible() {
            return false;
        }
        if !self.ensure_surface() {
            return false;
        }
        let data = self.build_view_data();
        self.last_overflow_page.set(data.overflow_page);
        *self.last_game_ids.borrow_mut() = data.games.iter().map(|g| g.game.id.clone()).collect();
        *self.last_action_pills.borrow_mut() = data.actions.pills.clone();
        let (_, _, cw, _) = self.canvas_px();

        let mut icon_map: HashMap<String, ID2D1Bitmap> = HashMap::new();
        {
            let Ok(sg) = self.surface.try_borrow() else { return false };
            let Some(surf) = sg.as_ref() else { return false };
            for og in &data.games {
                if let Some(bmp) = self.icon_bitmap_for(surf, &og.game) {
                    icon_map.insert(og.game.id.clone(), bmp);
                }
            }
        }

        let morph = self.morph.borrow().clone();
        let mut reset_surface = false;
        let layout_out = {
            let Ok(mut sg) = self.surface.try_borrow_mut() else { return false };
            let Some(surf) = sg.as_mut() else { return false };
            window_main::with_gfx(|gfx| {
                if surf.begin().is_err() {
                    reset_surface = true;
                    return None;
                }
                let lay = overlay_view::draw(surf, &gfx.fonts, &data, &morph, cw, &|id| icon_map.get(id).cloned());
                if surf.end_and_present().is_err() {
                    reset_surface = true;
                    return None;
                }
                Some(lay)
            })
            .flatten()
        };
        if reset_surface {
            self.icons_gpu.borrow_mut().clear();
            *self.surface.borrow_mut() = None;
            self.last_render_key.set(None);
            window_main::reset_gpu_from_overlay();
            return false;
        }
        if let Some(l) = layout_out {
            let mut wr = RECT::default();
            if unsafe { GetWindowRect(self.hwnd.get(), &mut wr) }.is_ok() {
                let scale = self.dpi.get().max(96) as f32 / 96.0;
                PILL_LEFT.store(wr.left + (l.pill_rect[0] * scale).floor() as i32, Ordering::Relaxed);
                PILL_TOP.store(wr.top + (l.pill_rect[1] * scale).floor() as i32, Ordering::Relaxed);
                PILL_RIGHT.store(wr.left + (l.pill_rect[2] * scale).ceil() as i32, Ordering::Relaxed);
                PILL_BOTTOM.store(wr.top + (l.pill_rect[3] * scale).ceil() as i32, Ordering::Relaxed);
            }
            *self.layout.borrow_mut() = Some(l);
            return true;
        }
        false
    }

    // ---- Input / navigation -------------------------------------------------

    fn on_gamepad(&self, ev: NavEvent) {
        if ev == NavEvent::GuideTap {
            toggle();
            return;
        }
        if self.morph.borrow().phase() == MorphPhase::Closing || self.pending_resume.get() {
            return;
        }
        match ev {
            NavEvent::GuideTap => {}
            NavEvent::Back => self.handle_back(),
            NavEvent::Select => self.handle_select(),
            NavEvent::Left => self.handle_dir(NavEvent::Left),
            NavEvent::Right => self.handle_dir(NavEvent::Right),
            NavEvent::Up => self.handle_dir(NavEvent::Up),
            NavEvent::Down => self.handle_dir(NavEvent::Down),
        }
    }

    fn handle_back(&self) {
        if self.confirm.borrow_mut().take().is_some() {
            self.render();
        } else if self.overflow_page.get() {
            self.overflow_page.set(false);
            let mut f = self.focus.borrow_mut();
            f.zone = OverlayZone::MoreArrow;
            f.game_idx = 0;
            drop(f);
            self.render();
        } else {
            self.close();
        }
    }

    fn handle_dir(&self, dir: NavEvent) {
        // Confirmation cards: Up/Down ONLY (Left/Right ignored!).
        let has_confirm = self.confirm.borrow().is_some();
        if has_confirm {
            let moved = {
                let mut cb = self.confirm.borrow_mut();
                match cb.as_mut() {
                    Some(c) if dir == NavEvent::Up => c.move_up(),
                    Some(c) if dir == NavEvent::Down => c.move_down(),
                    _ => false,
                }
            };
            if moved {
                self.render();
            }
            return;
        }

        let data = self.build_view_data();
        let moved = if data.overflow_page {
            let overflow_count = overlay_view::overflow_count(data.games.len());
            let mut f = self.focus.borrow_mut();
            match dir {
                NavEvent::Left => f.move_overflow(-1, 0, overflow_count, OVERFLOW_COLS),
                NavEvent::Right => f.move_overflow(1, 0, overflow_count, OVERFLOW_COLS),
                NavEvent::Up => f.move_overflow(0, -1, overflow_count, OVERFLOW_COLS),
                NavEvent::Down => f.move_overflow(0, 1, overflow_count, OVERFLOW_COLS),
                _ => false,
            }
        } else {
            let gc = data.games.len().min(PAGE0_MAX_GAMES);
            let has_more = data.games.len() > PAGE0_MAX_GAMES;
            let ac = data.actions.pills.len();
            let mut f = self.focus.borrow_mut();
            match dir {
                NavEvent::Left => f.move_left_page0(gc, has_more, ac),
                NavEvent::Right => f.move_right_page0(gc, has_more, ac),
                NavEvent::Up => f.move_up_page0(gc, has_more, ac),
                NavEvent::Down => f.move_down_page0(gc, has_more, ac),
                _ => false,
            }
        };
        if moved {
            self.render();
        }
    }

    fn handle_select(&self) {
        let confirm_opt = self.confirm.borrow().clone();
        if let Some(confirm) = confirm_opt {
            if confirm.is_danger_focused() {
                self.execute_confirm(confirm.kind);
            } else {
                *self.confirm.borrow_mut() = None;
                self.render();
            }
            return;
        }

        let data = self.build_view_data();
        let focus = self.focus.borrow().clone();
        match focus.zone {
            OverlayZone::Wifi => {
                toggle_wifi_async(self.hwnd.get().0 as usize);
                self.render();
            }
            OverlayZone::Games => {
                let global_idx = if data.overflow_page {
                    PAGE0_MAX_GAMES + focus.game_idx
                } else {
                    focus.game_idx
                };
                if let Some(og) = data.games.get(global_idx) {
                    self.activate_game(&og.game.id, &og.game.name, og.running);
                }
            }
            OverlayZone::MoreArrow => {
                self.overflow_page.set(true);
                let mut f = self.focus.borrow_mut();
                f.zone = OverlayZone::Games;
                f.game_idx = 0;
                drop(f);
                self.render();
            }
            OverlayZone::Actions => {
                if let Some(ap) = data.actions.pills.get(focus.action_idx) {
                    self.activate_action(*ap);
                }
            }
        }
    }

    fn activate_game(&self, id: &str, _name: &str, is_running: bool) {
        if is_running {
            // Close overlay, resume game & focus it.
            self.close();
            return;
        }
        let snap = window_main::overlay_snapshot();
        if snap.active_game_id.is_some() {
            // Simply hide the overlay when another game is already running.
            self.close();
        } else {
            // Clear fg_before_open so close never steals focus back from the newly launched game!
            self.fg_before_open.set(0);
            window_main::launch_from_overlay(id);
            self.close();
        }
    }

    fn activate_action(&self, ap: ActionPill) {
        match ap {
            ActionPill::Osd => {
                let (_ab_path, rtss_path) = window_main::settings_tool_paths();
                let current = overlay_tools::win32::query_osd_visible(&rtss_path)
                    .unwrap_or_else(|| self.osd_on.get());
                match overlay_tools::win32::set_osd_visible(&rtss_path, !current) {
                    Ok(actual) => {
                        self.osd_on.set(actual);
                    }
                    Err(_) => {
                        // Fallback to Ctrl + Q hotkey off the UI thread (debounced, avoids ~85 ms sleep stall).
                        if OSD_FALLBACK_BUSY.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
                            let hwnd_usize = self.hwnd.get().0 as usize;
                            let target = !current;
                            std::thread::spawn(move || {
                                let _reset = ResetFlag(&OSD_FALLBACK_BUSY);
                                if native_ops::send_ctrl_q().is_ok() {
                                    post_refresh_kind(hwnd_usize, REFRESH_OSD_ONLY, if target { 1 } else { 0 });
                                }
                            });
                        }
                    }
                }
                self.render();
            }
            ActionPill::RtssToggle => {
                if TOOLS_BUSY.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
                    let currently_running = self.cached_ab.get() || self.cached_rtss.get();
                    let (ab_path, rtss_path) = window_main::settings_tool_paths();
                    let hwnd_usize = self.hwnd.get().0 as usize;
                    window_main::cancel_auto_close_from_overlay();
                    // Remember manual stop so auto-detect / Force Kill never silently relaunches tools.
                    window_main::set_tools_manually_stopped(currently_running);
                    self.osd_on.set(true);
                    self.render();
                    std::thread::spawn(move || {
                        let _reset = ResetFlag(&TOOLS_BUSY);
                        if currently_running {
                            overlay_tools::win32::exit_tools_now();
                            // Poll briefly until both processes have exited (up to ~2 s).
                            for _ in 0..14 {
                                if !overlay_tools::win32::tools_running() {
                                    break;
                                }
                                std::thread::sleep(std::time::Duration::from_millis(150));
                            }
                        } else {
                            let ab_expected = std::path::Path::new(ab_path.trim().trim_matches('"')).is_file();
                            let rtss_expected = std::path::Path::new(rtss_path.trim().trim_matches('"')).is_file();
                            overlay_tools::win32::launch_tools_both(&ab_path, &rtss_path);
                            // Poll every 200 ms (up to ~4 s) until expected tools are actually running.
                            for _ in 0..20 {
                                let (ab_r, rtss_r) = overlay_tools::win32::tools_running_pair();
                                let ab_ok = !ab_expected || ab_r;
                                let rtss_ok = !rtss_expected || rtss_r;
                                if ab_ok && rtss_ok {
                                    break;
                                }
                                std::thread::sleep(std::time::Duration::from_millis(200));
                            }
                        }
                        post_refresh(hwnd_usize);
                    });
                }
            }
            ActionPill::ForceKill => {
                let snap = window_main::overlay_snapshot();
                if let Some(gid) = snap.active_game_id {
                    let gname = snap
                        .games
                        .iter()
                        .find(|g| g.id == gid)
                        .map(|g| g.name.clone())
                        .unwrap_or_else(|| "Game".into());
                    *self.confirm.borrow_mut() = Some(ConfirmCard::quit(gid, gname));
                    self.render();
                }
            }
            ActionPill::AddGame => {
                let cand = self.add_game_candidate.borrow_mut().take();
                if let Some((pid, exe_path, name)) = cand {
                    if window_main::add_and_attach_running_game(pid, &exe_path, &name).is_some() {
                        // Immediately engage Heartbeat Suspend for the newly tracked game.
                        if self.suspended_pid.get().is_none() {
                            if let Some((spid, data_dir)) = window_main::active_suspend_target() {
                                if native_ops::suspend_with_journal(&data_dir, spid).is_ok() {
                                    self.suspended_pid.set(Some(spid));
                                    self.last_heartbeat_ms.set(session_clock::now_ms());
                                    self.heartbeat_pulsing.set(false);
                                    window_main::set_session_paused(true);
                                }
                            }
                        }
                        let mut f = self.focus.borrow_mut();
                        f.zone = OverlayZone::Games;
                        f.game_idx = 0;
                        drop(f);
                    }
                    self.render();
                }
            }
        }
    }

    fn execute_confirm(&self, kind: ConfirmKind) {
        *self.confirm.borrow_mut() = None;
        match kind {
            ConfirmKind::Quit { .. } => {
                // Force kill BEFORE clearing the suspend journal so a failed kill keeps recovery state.
                let killed = window_main::force_kill_from_overlay();
                if killed {
                    self.suspended_pid.set(None);
                    self.heartbeat_pulsing.set(false);
                    if let Some(d) = window_main::data_dir() {
                        let _ = tbar::suspend_journal::clear(&d);
                    }
                    window_main::set_session_paused(false);
                    self.fg_before_open.set(0);
                }
                self.render();
            }
        }
    }

    fn on_mouse_down(&self, x_px: i32, y_px: i32) {
        if self.morph.borrow().phase() == MorphPhase::Closing || self.pending_resume.get() {
            return;
        }
        let k = 96.0 / self.dpi.get().max(96) as f32;
        let (x, y) = (x_px as f32 * k, y_px as f32 * k);
        let (on_pill, hit) = {
            let lb = self.layout.borrow();
            let Some(l) = lb.as_ref() else { return };
            (l.hit_pill(x, y), l.hit_at(x, y))
        };
        if !on_pill {
            self.close();
            return;
        }
        let Some(hit) = hit else { return };
        match hit {
            OverlayHit::Wifi => {
                self.focus.borrow_mut().zone = OverlayZone::Wifi;
                toggle_wifi_async(self.hwnd.get().0 as usize);
                self.render();
            }
            OverlayHit::ConfirmDanger => {
                let c = self.confirm.borrow().clone();
                if let Some(c) = c {
                    self.execute_confirm(c.kind);
                }
            }
            OverlayHit::ConfirmCancel => {
                *self.confirm.borrow_mut() = None;
                self.render();
            }
            OverlayHit::Game(id) => {
                let data = self.build_view_data();
                if let Some((idx, og)) = data.games.iter().enumerate().find(|(_, g)| g.game.id == id) {
                    let local_idx = if data.overflow_page { idx.saturating_sub(PAGE0_MAX_GAMES) } else { idx };
                    self.focus.borrow_mut().zone = OverlayZone::Games;
                    self.focus.borrow_mut().game_idx = local_idx;
                    self.activate_game(&og.game.id, &og.game.name, og.running);
                }
            }
            OverlayHit::MoreArrow => {
                self.overflow_page.set(true);
                let mut f = self.focus.borrow_mut();
                f.zone = OverlayZone::Games;
                f.game_idx = 0;
                drop(f);
                self.render();
            }
            OverlayHit::Action(ap) => {
                self.activate_action(ap);
            }
        }
    }

    fn on_mouse_move(&self, x_px: i32, y_px: i32) {
        if self.confirm.borrow().is_some() || self.morph.borrow().phase() == MorphPhase::Closing || self.pending_resume.get() {
            return;
        }
        let k = 96.0 / self.dpi.get().max(96) as f32;
        let (x, y) = (x_px as f32 * k, y_px as f32 * k);
        let hit = self.layout.borrow().as_ref().and_then(|l| l.hit_at(x, y));
        let now_wifi_hover = matches!(hit, Some(OverlayHit::Wifi));
        if self.wifi_hovered.get() != now_wifi_hover {
            self.wifi_hovered.set(now_wifi_hover);
            self.render();
        }
        let Some(hit) = hit else { return };
        let changed = match hit {
            OverlayHit::Wifi => {
                let mut f = self.focus.borrow_mut();
                let diff = f.zone != OverlayZone::Wifi;
                f.zone = OverlayZone::Wifi;
                diff
            }
            OverlayHit::Game(id) => {
                if let Some(idx) = self.last_game_ids.borrow().iter().position(|gid| gid == &id) {
                    let local_idx = if self.last_overflow_page.get() { idx.saturating_sub(PAGE0_MAX_GAMES) } else { idx };
                    let mut f = self.focus.borrow_mut();
                    let diff = f.zone != OverlayZone::Games || f.game_idx != local_idx;
                    f.zone = OverlayZone::Games;
                    f.game_idx = local_idx;
                    diff
                } else {
                    false
                }
            }
            OverlayHit::MoreArrow => {
                let mut f = self.focus.borrow_mut();
                let diff = f.zone != OverlayZone::MoreArrow;
                f.zone = OverlayZone::MoreArrow;
                diff
            }
            OverlayHit::Action(ap) => {
                if let Some(idx) = self.last_action_pills.borrow().iter().position(|p| *p == ap) {
                    let mut f = self.focus.borrow_mut();
                    let diff = f.zone != OverlayZone::Actions || f.action_idx != idx;
                    f.zone = OverlayZone::Actions;
                    f.action_idx = idx;
                    diff
                } else {
                    false
                }
            }
            _ => false,
        };
        if changed {
            self.render();
        }
    }

    fn on_key_down(&self, vk: u32) {
        if self.morph.borrow().phase() == MorphPhase::Closing || self.pending_resume.get() {
            return;
        }
        match vk {
            x if x == VK_ESCAPE.0 as u32 => self.handle_back(),
            x if x == VK_LEFT.0 as u32 => self.handle_dir(NavEvent::Left),
            x if x == VK_RIGHT.0 as u32 => self.handle_dir(NavEvent::Right),
            x if x == VK_UP.0 as u32 => self.handle_dir(NavEvent::Up),
            x if x == VK_DOWN.0 as u32 => self.handle_dir(NavEvent::Down),
            x if x == VK_RETURN.0 as u32 || x == VK_SPACE.0 as u32 => self.handle_select(),
            x if x == VK_TAB.0 as u32 => {
                if self.confirm.borrow().is_some() {
                    let moved = {
                        let mut cb = self.confirm.borrow_mut();
                        if let Some(c) = cb.as_mut() {
                            if c.is_danger_focused() { c.move_down() } else { c.move_up() }
                        } else {
                            false
                        }
                    };
                    if moved {
                        self.render();
                    }
                } else {
                    let data = self.build_view_data();
                    if data.overflow_page {
                        return;
                    }
                    let has_more = data.games.len() > PAGE0_MAX_GAMES;
                    let mut f = self.focus.borrow_mut();
                    f.zone = match f.zone {
                        OverlayZone::Games => {
                            if has_more {
                                OverlayZone::MoreArrow
                            } else if !data.actions.is_empty() {
                                OverlayZone::Actions
                            } else {
                                OverlayZone::Wifi
                            }
                        }
                        OverlayZone::MoreArrow => {
                            if !data.actions.is_empty() { OverlayZone::Actions } else { OverlayZone::Wifi }
                        }
                        OverlayZone::Actions => OverlayZone::Wifi,
                        OverlayZone::Wifi => {
                            if !data.games.is_empty() {
                                OverlayZone::Games
                            } else if has_more {
                                OverlayZone::MoreArrow
                            } else if !data.actions.is_empty() {
                                OverlayZone::Actions
                            } else {
                                OverlayZone::Wifi
                            }
                        }
                    };
                    drop(f);
                    self.render();
                }
            }
            _ => {}
        }
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        match msg {
            WM_ERASEBKGND => return LRESULT(1),
            windows::Win32::UI::WindowsAndMessaging::WM_DPICHANGED => {
                let dpi = (wparam.0 & 0xffff) as u32;
                OVERLAY.with(|o| {
                    o.dpi.set(dpi.max(96));
                    if let Ok(mut g) = o.surface.try_borrow_mut() {
                        if let Some(sf) = g.as_mut() {
                            sf.set_dpi(dpi.max(96));
                        }
                    }
                    o.position_top_center();
                    o.render();
                });
                return LRESULT(0);
            }
            WM_PAINT => {
                let _ = windows::Win32::Graphics::Gdi::ValidateRect(Some(hwnd), None);
                OVERLAY.with(|o| {
                    if o.morph.borrow().is_animating() {
                        o.render();
                    } else {
                        o.render_if_dirty();
                    }
                });
                return LRESULT(0);
            }
            WM_KEYDOWN => {
                OVERLAY.with(|o| o.on_key_down(wparam.0 as u32));
                return LRESULT(0);
            }
            WM_LBUTTONDOWN => {
                let x = (lparam.0 & 0xffff) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
                OVERLAY.with(|o| o.on_mouse_down(x, y));
                return LRESULT(0);
            }
            WM_MOUSEMOVE => {
                let x = (lparam.0 & 0xffff) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
                OVERLAY.with(|o| o.on_mouse_move(x, y));
                return LRESULT(0);
            }
            WM_TIMER => {
                OVERLAY.with(|o| o.on_timer());
                return LRESULT(0);
            }
            WM_ACTIVATE => {
                if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE {
                    OVERLAY.with(|o| {
                        if o.morph.borrow().is_visible()
                            && o.morph.borrow().phase() != MorphPhase::Closing
                            && !o.pending_resume.get()
                        {
                            o.close();
                        }
                    });
                }
                return LRESULT(0);
            }
            WM_OVERLAY_CLOSE => {
                OVERLAY.with(|o| {
                    if o.morph.borrow().is_visible()
                        && o.morph.borrow().phase() != MorphPhase::Closing
                        && !o.pending_resume.get()
                    {
                        o.close();
                    }
                });
                return LRESULT(0);
            }
            WM_OVERLAY_BACK => {
                OVERLAY.with(|o| {
                    if o.morph.borrow().is_visible()
                        && o.morph.borrow().phase() != MorphPhase::Closing
                        && !o.pending_resume.get()
                    {
                        o.handle_back();
                    }
                });
                return LRESULT(0);
            }
            WM_OVERLAY_REFRESH => {
                OVERLAY.with(|o| {
                    if o.morph.borrow().is_visible() {
                        match wparam.0 {
                            REFRESH_WIFI_ONLY => {}
                            REFRESH_OSD_ONLY => {
                                o.osd_on.set(lparam.0 != 0);
                            }
                            _ => o.refresh_proc_cache(true),
                        }
                        o.render();
                    }
                });
                return LRESULT(0);
            }
            WM_DESTROY => {
                OVERLAY.with(|o| o.finish_hide());
                return LRESULT(0);
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }));
    res.unwrap_or_else(|_| unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) })
}

struct ResetFlag(&'static AtomicBool);
impl Drop for ResetFlag {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

static WIFI_REFRESHING: AtomicBool = AtomicBool::new(false);

fn refresh_wifi_async(hwnd_usize: usize) {
    if WIFI_BUSY.load(Ordering::Relaxed)
        || WIFI_REFRESHING.compare_exchange(false, true, Ordering::SeqCst, Ordering::Relaxed).is_err()
    {
        return;
    }
    std::thread::spawn(move || {
        let _reset = ResetFlag(&WIFI_REFRESHING);
        if let Some((_name, enabled)) = overlay_tools::win32::query_wifi_enabled() {
            WIFI_STATE.store(if enabled { 1 } else { 2 }, Ordering::Relaxed);
            post_refresh_kind(hwnd_usize, REFRESH_WIFI_ONLY, 0);
        }
    });
}

fn toggle_wifi_async(hwnd_usize: usize) {
    if WIFI_BUSY.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err() {
        return;
    }
    std::thread::spawn(move || {
        let _reset = ResetFlag(&WIFI_BUSY);
        if let Some((name, enabled)) = overlay_tools::win32::query_wifi_enabled() {
            let next = !enabled;
            match overlay_tools::win32::set_wifi_enabled(&name, next) {
                Ok(()) => WIFI_STATE.store(if next { 1 } else { 2 }, Ordering::Relaxed),
                Err(_) => {}
            }
        }
        post_refresh_kind(hwnd_usize, REFRESH_WIFI_ONLY, 0);
    });
}
