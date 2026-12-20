//! Native top-center session HUD replacing the WebView bar on Windows.

use std::sync::atomic::{AtomicIsize, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};
use windows_sys::Win32::Foundation::{HINSTANCE, HWND, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreatePen, CreateSolidBrush, DeleteObject, EndPaint, InvalidateRect,
    RoundRect, SelectObject, SetBkMode, SetTextColor, TextOutW, PAINTSTRUCT, PS_SOLID, TRANSPARENT,
};
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    SetFocus, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SetForegroundWindow, ShowWindow, SW_HIDE, SW_SHOW, SM_CXSCREEN,
};

use crate::process_mgr::ProcessManager;
use crate::state::AppState;

const WIDTH: i32 = 780;
const HEIGHT: i32 = 204;
const BUTTON_LEFT: i32 = 24;
const BUTTON_TOP: i32 = 142;
const BUTTON_WIDTH: i32 = 140;
const BUTTON_GAP: i32 = 8;
const SESSION_GRACE: Duration = Duration::from_secs(60);

#[derive(Clone)]
enum PendingAction {
    Kill,
    Switch { game_id: String, game_name: String },
}

#[derive(Default)]
struct BadgeState {
    was_running: bool,
    previous_game: Option<String>,
    last_game_name: Option<String>,
    last_elapsed_seconds: u64,
    ended_at: Option<Instant>,
    frozen_seconds: u64,
}

static WINDOW: AtomicIsize = AtomicIsize::new(0);
static FOCUSED_ACTION: AtomicUsize = AtomicUsize::new(0);
static APP: OnceLock<AppHandle> = OnceLock::new();
static BADGE: OnceLock<Mutex<BadgeState>> = OnceLock::new();
static PENDING_ACTION: OnceLock<Mutex<Option<PendingAction>>> = OnceLock::new();

fn badge_state() -> &'static Mutex<BadgeState> {
    BADGE.get_or_init(|| Mutex::new(BadgeState::default()))
}

pub fn create(app: AppHandle, class_name: *const u16, instance: HINSTANCE) -> Result<(), String> {
    let _ = APP.set(app);
    let x = (unsafe { GetSystemMetrics(SM_CXSCREEN) } - WIDTH) / 2;
    let hwnd = unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::CreateWindowExW(
            windows_sys::Win32::UI::WindowsAndMessaging::WS_EX_TOPMOST
                | windows_sys::Win32::UI::WindowsAndMessaging::WS_EX_TOOLWINDOW,
            class_name,
            wide("T-BAR Session HUD").as_ptr(),
            windows_sys::Win32::UI::WindowsAndMessaging::WS_POPUP,
            x.max(0),
            12,
            WIDTH,
            HEIGHT,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        )
    };
    if hwnd.is_null() {
        return Err("Could not create native session HUD".into());
    }
    WINDOW.store(hwnd as isize, Ordering::Release);
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::SetTimer(hwnd, 1, 1000, None) };
    Ok(())
}

pub fn show() -> Result<(), String> {
    let hwnd = window();
    if hwnd.is_null() {
        return Err("Native session HUD is unavailable".into());
    }
    unsafe {
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        SetFocus(hwnd);
        InvalidateRect(hwnd, std::ptr::null(), 1);
    }
    Ok(())
}

pub fn hide() {
    let hwnd = window();
    if !hwnd.is_null() {
        unsafe { ShowWindow(hwnd, SW_HIDE) };
    }
}

pub fn is_visible() -> bool {
    let hwnd = window();
    !hwnd.is_null() && unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible(hwnd) != 0 }
}

pub fn close_from_input(app: AppHandle) {
    let pending = PENDING_ACTION
        .get_or_init(|| Mutex::new(None))
        .lock()
        .map(|action| action.is_some())
        .unwrap_or(false);
    if pending {
        clear_confirmation();
        return;
    }
    if let Err(error) = crate::hide_bar_internal(&app, true) {
        crate::emit_error(&app, error);
    }
}

fn window() -> HWND {
    WINDOW.load(Ordering::Acquire) as HWND
}

pub fn is_hud(hwnd: HWND) -> bool {
    !hwnd.is_null() && window() == hwnd
}

pub fn handle_key(key: u32) {
    let pending = PENDING_ACTION
        .get_or_init(|| Mutex::new(None))
        .lock()
        .map(|action| action.is_some())
        .unwrap_or(false);
    if pending {
        match key {
            key if key == VK_ESCAPE as u32 => clear_confirmation(),
            key if key == VK_RETURN as u32 => confirm_action(),
            _ => {}
        }
        return;
    }
    match key {
        key if key == VK_ESCAPE as u32 => {
            if let Some(app) = APP.get().cloned() { close_from_input(app); }
        }
        key if key == VK_LEFT as u32 => request_switch(-1),
        key if key == VK_RIGHT as u32 => request_switch(1),
        key if key == b'O' as u32 => toggle_osd(),
        key if key == b'T' as u32 => exit_tools(),
        key if key == b'K' as u32 => request_kill(),
        key if key == VK_RETURN as u32 => dispatch_action(FOCUSED_ACTION.load(Ordering::Relaxed)),
        _ => {}
    }
}

pub fn handle_mouse(lparam: isize) {
    let x = (lparam as u32 & 0xffff) as u16 as i16 as i32;
    let y = ((lparam as u32 >> 16) & 0xffff) as u16 as i16 as i32;
    let pending = PENDING_ACTION
        .get_or_init(|| Mutex::new(None))
        .lock()
        .map(|action| action.is_some())
        .unwrap_or(false);
    if pending {
        if y >= BUTTON_TOP && x < WIDTH / 2 { confirm_action(); }
        else if y >= BUTTON_TOP { clear_confirmation(); }
        return;
    }
    if y < BUTTON_TOP || y >= BUTTON_TOP + 36 { return; }
    let Some(index) = button_index(x, y) else { return; };
    FOCUSED_ACTION.store(index, Ordering::Relaxed);
    dispatch_action(index);
}

pub fn gamepad_navigate(delta: i32) {
    let current = FOCUSED_ACTION.load(Ordering::Relaxed).min(4) as i32;
    let next = (current + delta.signum()).rem_euclid(5) as usize;
    FOCUSED_ACTION.store(next, Ordering::Relaxed);
    invalidate();
}

pub fn gamepad_select() {
    let pending = PENDING_ACTION
        .get_or_init(|| Mutex::new(None))
        .lock()
        .map(|action| action.is_some())
        .unwrap_or(false);
    if pending { confirm_action(); }
    else { dispatch_action(FOCUSED_ACTION.load(Ordering::Relaxed)); }
}

fn dispatch_action(index: usize) {
    match index {
        0 => request_switch(-1),
        1 => request_switch(1),
        2 => toggle_osd(),
        3 => exit_tools(),
        4 => request_kill(),
        _ => {}
    }
}

pub fn tick(hwnd: HWND) {
    update_session_state();
    if session_grace_expired() && is_visible() {
        if let Some(app) = APP.get().cloned() {
            close_from_input(app);
        }
    } else {
        unsafe { InvalidateRect(hwnd, std::ptr::null(), 1) };
    }
}

fn button_index(x: i32, y: i32) -> Option<usize> {
    if !(BUTTON_TOP..BUTTON_TOP + 36).contains(&y) || x < BUTTON_LEFT {
        return None;
    }
    let offset = x - BUTTON_LEFT;
    let step = BUTTON_WIDTH + BUTTON_GAP;
    let index = offset / step;
    if index >= 5 || offset % step >= BUTTON_WIDTH {
        None
    } else {
        Some(index as usize)
    }
}

fn request_kill() {
    let running = APP.get().and_then(|app| app.state::<ProcessManager>().info().ok())
        .is_some_and(|session| session.running);
    if running {
        set_confirmation(Some(PendingAction::Kill));
    }
}

fn request_switch(delta: isize) {
    let Some(app) = APP.get() else { return; };
    let Some(session) = app.state::<ProcessManager>().info().ok().filter(|s| s.running) else { return; };
    let games = crate::native_window::visible_games();
    if games.len() < 2 { return; }
    let Some(current) = games.iter().position(|game| Some(game.id.as_str()) == session.game_id.as_deref()) else { return; };
    let index = (current as isize + delta).rem_euclid(games.len() as isize) as usize;
    let target = &games[index];
    set_confirmation(Some(PendingAction::Switch {
        game_id: target.id.clone(),
        game_name: target.name.clone(),
    }));
}

fn set_confirmation(action: Option<PendingAction>) {
    if let Ok(mut current) = PENDING_ACTION.get_or_init(|| Mutex::new(None)).lock() {
        *current = action;
    }
    invalidate();
}

fn clear_confirmation() {
    set_confirmation(None);
}

fn confirm_action() {
    let action = PENDING_ACTION
        .get_or_init(|| Mutex::new(None))
        .lock()
        .ok()
        .and_then(|mut action| action.take());
    let (Some(app), Some(action)) = (APP.get().cloned(), action) else { return; };
    invalidate();
    thread::spawn(move || {
        let result = match action {
            PendingAction::Kill => crate::force_kill_game(app.clone()).map(|_| ()),
            PendingAction::Switch { game_id, .. } => crate::switch_game(app.clone(), game_id).map(|_| ()),
        };
        if let Err(error) = result { crate::emit_error(&app, error); }
    });
}

fn toggle_osd() {
    let Some(app) = APP.get().cloned() else { return; };
    thread::spawn(move || {
        if let Err(error) = crate::toggle_rtss_osd(app.clone()) {
            crate::emit_error(&app, error);
        }
    });
}

fn exit_tools() {
    let Some(app) = APP.get().cloned() else { return; };
    thread::spawn(move || {
        if let Err(error) = crate::exit_overlay_tools(app.clone()) {
            crate::emit_error(&app, error);
        }
    });
}

fn invalidate() {
    let hwnd = window();
    if !hwnd.is_null() {
        unsafe { InvalidateRect(hwnd, std::ptr::null(), 1) };
    }
}

fn update_session_state() {
    let Some(app) = APP.get() else { return; };
    let session = app.state::<ProcessManager>().info().ok();
    let Some(session) = session else { return; };
    let Ok(mut badge) = badge_state().lock() else { return; };
    record_session(
        &mut badge,
        session.running,
        session.game_id.as_deref(),
        session.game_name.as_deref(),
        session.elapsed_seconds,
        Instant::now(),
    );
}

fn record_session(
    badge: &mut BadgeState,
    running: bool,
    game_id: Option<&str>,
    game_name: Option<&str>,
    elapsed_seconds: u64,
    now: Instant,
) {
    if running {
        if !badge.was_running || badge.previous_game.as_deref() != game_id {
            badge.ended_at = None;
            badge.frozen_seconds = 0;
        }
        badge.was_running = true;
        badge.previous_game = game_id.map(str::to_owned);
        badge.last_game_name = game_name.map(str::to_owned);
        badge.last_elapsed_seconds = elapsed_seconds;
    } else if badge.was_running {
        badge.was_running = false;
        badge.previous_game = None;
        badge.ended_at = Some(now);
        badge.frozen_seconds = badge.last_elapsed_seconds;
    }
}

fn session_grace_expired() -> bool {
    badge_state()
        .lock()
        .ok()
        .and_then(|state| state.ended_at)
        .is_some_and(|ended| ended.elapsed() >= SESSION_GRACE)
}

pub unsafe fn paint(hwnd: HWND) {
    let mut paint: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut paint);
    if hdc.is_null() { return; }
    let mut rect: RECT = std::mem::zeroed();
    windows_sys::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut rect);
    draw_panel(hdc, &rect);
    SetBkMode(hdc, TRANSPARENT as i32);
    SetTextColor(hdc, 0x00F1F5F9);
    draw_text(hdc, 24, 16, "T-BAR  /  SESSION");
    SetTextColor(hdc, 0x0094A3B8);
    draw_text(hdc, WIDTH - 128, 16, "ESC / B  Close");

    let app = APP.get();
    let session = app.and_then(|app| app.state::<ProcessManager>().info().ok());
    let badge = badge_state().lock().ok();
    let paused = badge.as_ref().and_then(|state| state.ended_at);
    let visible = paused.map_or(true, |ended| ended.elapsed() < SESSION_GRACE);
    let seconds = if paused.is_some() {
        badge.as_ref().map(|state| state.frozen_seconds).unwrap_or(0)
    } else {
        session.as_ref().map(|value| value.elapsed_seconds).unwrap_or(0)
    };
    let running = session.as_ref().is_some_and(|value| value.running) && paused.is_none();
    if visible && (running || paused.is_some()) {
        let game = if paused.is_some() {
            badge.as_ref().and_then(|state| state.last_game_name.as_deref())
        } else {
            session.as_ref().and_then(|value| value.game_name.as_deref())
        }.unwrap_or("Game session");
        draw_text(hdc, 24, 43, game);
        let status = format!("{}  {}", if running { "PLAYING" } else { "SESSION ENDED" }, format_timer(seconds));
        SetTextColor(hdc, if running { 0x00FFE500 } else { 0x0094A3B8 });
        draw_text(hdc, 24, 70, &status);
    } else {
        SetTextColor(hdc, 0x0094A3B8);
        draw_text(hdc, 24, 54, "No active game session");
    }

    if let Some(app) = app {
        let use_24h = app.state::<AppState>().data.lock().map(|data| data.settings.use_24h_clock).unwrap_or(false);
        let mut now: windows_sys::Win32::Foundation::SYSTEMTIME = std::mem::zeroed();
        GetLocalTime(&mut now);
        let hour = if use_24h { now.wHour } else { match now.wHour % 12 { 0 => 12, value => value } };
        let clock = if use_24h { format!("{hour:02}:{:02}", now.wMinute) } else { format!("{hour}:{:02} {}", now.wMinute, if now.wHour < 12 { "AM" } else { "PM" }) };
        let date = format!("{:02}/{:02}/{:04}  {clock}", now.wMonth, now.wDay, now.wYear);
        SetTextColor(hdc, 0x0094A3B8);
        draw_text(hdc, 24, 103, &date);
    }

    let pending = PENDING_ACTION.get_or_init(|| Mutex::new(None)).lock().ok().and_then(|action| action.clone());
    if let Some(action) = pending {
        SetTextColor(hdc, 0x00F1F5F9);
        match action {
            PendingAction::Kill => draw_text(hdc, 320, 48, "Force quit the running game?"),
            PendingAction::Switch { game_name, .. } => draw_text(hdc, 320, 48, &format!("Switch to {game_name}?")),
        }
        draw_button(hdc, BUTTON_LEFT + 170, BUTTON_TOP, "Enter  Confirm", true, true);
        draw_button(hdc, BUTTON_LEFT + 410, BUTTON_TOP, "Esc  Cancel", true, false);
    } else {
        let running = session.as_ref().is_some_and(|value| value.running);
        let can_switch = running && crate::native_window::visible_games().len() > 1;
        let osd_on = app.and_then(|app| app.state::<AppState>().osd_on.lock().ok().map(|on| *on)).unwrap_or(false);
        let labels = ["< Previous", "Next >", if osd_on { "OSD: ON" } else { "OSD: OFF" }, "Exit Tools", "Force Kill"];
        for (index, label) in labels.iter().enumerate() {
            let enabled = if index < 2 { can_switch } else if index == 4 { running } else { true };
            let x = BUTTON_LEFT + index as i32 * (BUTTON_WIDTH + BUTTON_GAP);
            draw_button(hdc, x, BUTTON_TOP, label, enabled, index == FOCUSED_ACTION.load(Ordering::Relaxed));
        }
        SetTextColor(hdc, 0x0094A3B8);
        draw_text(hdc, 24, 184, "Arrows switch  ·  Enter select  ·  O OSD  ·  T tools  ·  K kill  ·  Esc close");
    }
    EndPaint(hwnd, &paint);
}

unsafe fn draw_panel(hdc: windows_sys::Win32::Graphics::Gdi::HDC, rect: &RECT) {
    let background = CreateSolidBrush(0x00120C08);
    let outline = CreatePen(PS_SOLID, 2, 0x00E500A8);
    if background.is_null() || outline.is_null() {
        if !background.is_null() { DeleteObject(background); }
        if !outline.is_null() { DeleteObject(outline); }
        return;
    }
    let old_brush = SelectObject(hdc, background as _);
    let old_pen = SelectObject(hdc, outline as _);
    RoundRect(hdc, rect.left, rect.top, rect.right, rect.bottom, 28, 28);
    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    DeleteObject(background);
    DeleteObject(outline);
}

unsafe fn draw_button(hdc: windows_sys::Win32::Graphics::Gdi::HDC, x: i32, y: i32, label: &str, enabled: bool, focused: bool) {
    let rect = RECT { left: x, top: y, right: x + BUTTON_WIDTH, bottom: y + 34 };
    let fill_color = if !enabled { 0x0017110E } else if focused { 0x00382018 } else { 0x00261812 };
    let border_color = if !enabled { 0x00505050 } else if focused { 0x00FFE500 } else { 0x00A855F7 };
    let brush = CreateSolidBrush(fill_color);
    let pen = CreatePen(PS_SOLID, if focused { 2 } else { 1 }, border_color);
    if brush.is_null() || pen.is_null() {
        if !brush.is_null() { DeleteObject(brush); }
        if !pen.is_null() { DeleteObject(pen); }
        return;
    }
    let old_brush = SelectObject(hdc, brush as _);
    let old_pen = SelectObject(hdc, pen as _);
    RoundRect(hdc, rect.left, rect.top, rect.right, rect.bottom, 12, 12);
    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    DeleteObject(brush);
    DeleteObject(pen);
    SetTextColor(hdc, if enabled { 0x00F1F5F9 } else { 0x00708090 });
    draw_text(hdc, x + 10, y + 10, label);
}

unsafe fn draw_text(hdc: windows_sys::Win32::Graphics::Gdi::HDC, x: i32, y: i32, text: &str) {
    let utf16: Vec<u16> = text.encode_utf16().collect();
    TextOutW(hdc, x, y, utf16.as_ptr(), utf16.len() as i32);
}

fn format_timer(seconds: u64) -> String {
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    let seconds = seconds % 60;
    format!("{hours:02}:{minutes:02}:{seconds:02}")
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}


#[cfg(test)]
mod tests {
    use super::{button_index, record_session, BadgeState, BUTTON_GAP, BUTTON_LEFT, BUTTON_TOP, BUTTON_WIDTH};
    use std::time::{Duration, Instant};

    #[test]
    fn ended_session_keeps_final_title_and_time_without_restarting_grace() {
        let now = Instant::now();
        let mut badge = BadgeState::default();
        record_session(&mut badge, true, Some("g1"), Some("Game One"), 123, now);
        record_session(&mut badge, false, None, None, 0, now + Duration::from_secs(1));
        assert_eq!(badge.frozen_seconds, 123);
        assert_eq!(badge.last_game_name.as_deref(), Some("Game One"));
        let ended_at = badge.ended_at;

        record_session(&mut badge, false, None, None, 0, now + Duration::from_secs(30));
        assert_eq!(badge.ended_at, ended_at);
        assert_eq!(badge.frozen_seconds, 123);
    }

    #[test]
    fn starting_another_game_clears_the_previous_session_badge() {
        let now = Instant::now();
        let mut badge = BadgeState::default();
        record_session(&mut badge, true, Some("g1"), Some("Game One"), 123, now);
        record_session(&mut badge, false, None, None, 0, now + Duration::from_secs(1));
        record_session(&mut badge, true, Some("g2"), Some("Game Two"), 7, now + Duration::from_secs(2));

        assert!(badge.ended_at.is_none());
        assert_eq!(badge.previous_game.as_deref(), Some("g2"));
        assert_eq!(badge.last_game_name.as_deref(), Some("Game Two"));
        assert_eq!(badge.last_elapsed_seconds, 7);
    }

    #[test]
    fn overlay_buttons_have_disjoint_click_targets_and_ignore_gaps() {
        assert_eq!(button_index(BUTTON_LEFT, BUTTON_TOP), Some(0));
        assert_eq!(button_index(BUTTON_LEFT + BUTTON_WIDTH - 1, BUTTON_TOP + 10), Some(0));
        assert_eq!(button_index(BUTTON_LEFT + BUTTON_WIDTH, BUTTON_TOP + 10), None);
        assert_eq!(button_index(BUTTON_LEFT + BUTTON_WIDTH + BUTTON_GAP, BUTTON_TOP + 10), Some(1));
        assert_eq!(button_index(BUTTON_LEFT, BUTTON_TOP - 1), None);
        assert_eq!(button_index(BUTTON_LEFT, BUTTON_TOP + 36), None);
    }
}
