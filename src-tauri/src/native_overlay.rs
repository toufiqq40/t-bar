//! Native top-center session HUD replacing the WebView bar on Windows.

use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{mpsc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};
use windows_sys::Win32::Foundation::{GetLastError, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, FrameRect, InvalidateRect,
    SetBkMode, SetTextColor, TextOutW, PAINTSTRUCT, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{SetFocus, VK_ESCAPE};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetSystemMetrics, RegisterClassW, SetForegroundWindow,
    SetTimer, ShowWindow, WNDCLASSW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, SW_HIDE,
    SW_SHOW, WM_APP, WM_CLOSE, WM_KEYDOWN, WM_LBUTTONUP, WM_PAINT, WM_TIMER,
    SM_CXSCREEN,
};

use crate::process_mgr::ProcessManager;
use crate::state::{AppState, UiEvent};

const WIDTH: i32 = 520;
const HEIGHT: i32 = 128;
const CLASS: [u16; 19] = [78, 97, 116, 105, 118, 101, 83, 101, 115, 115, 105, 111, 110, 72, 117, 100, 0, 0, 0];
const UI_EVENT_MESSAGE: u32 = WM_APP + 0x32;
const SESSION_GRACE: Duration = Duration::from_secs(60);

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
static APP: OnceLock<AppHandle> = OnceLock::new();
static BADGE: OnceLock<Mutex<BadgeState>> = OnceLock::new();

fn badge_state() -> &'static Mutex<BadgeState> {
    BADGE.get_or_init(|| Mutex::new(BadgeState::default()))
}

pub fn create(app: AppHandle) -> Result<(), String> {
    let _ = APP.set(app.clone());
    let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
    if instance.is_null() {
        return Err("Could not obtain module handle for native session HUD".into());
    }
    let class = WNDCLASSW {
        style: 0,
        lpfnWndProc: Some(window_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: instance,
        hIcon: std::ptr::null_mut(),
        hCursor: std::ptr::null_mut(),
        hbrBackground: unsafe { CreateSolidBrush(0x00100A07) },
        lpszMenuName: std::ptr::null(),
        lpszClassName: CLASS.as_ptr(),
    };
    if unsafe { RegisterClassW(&class) } == 0 {
        return Err("Could not register native session HUD window class".into());
    }
    let x = (unsafe { GetSystemMetrics(SM_CXSCREEN) } - WIDTH) / 2;
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            CLASS.as_ptr(),
            wide("T-BAR Session HUD").as_ptr(),
            WS_POPUP,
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
        return Err(format!("Could not create native session HUD (Win32 error {})", unsafe { GetLastError() }));
    }
    WINDOW.store(hwnd as isize, Ordering::Release);
    unsafe { SetTimer(hwnd, 1, 1000, None) };

    let (event_tx, event_rx) = mpsc::channel();
    app.state::<AppState>()
        .ui_listeners
        .lock()
        .map_err(|error| error.to_string())?
        .push(event_tx);
    thread::spawn(move || {
        while event_rx.recv().is_ok() {
            let hwnd = window();
            if !hwnd.is_null() {
                unsafe { windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(hwnd, UI_EVENT_MESSAGE, 0, 0) };
            }
        }
    });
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
    if let Err(error) = crate::hide_bar_internal(&app, true) {
        crate::emit_error(&app, error);
    }
}

fn window() -> HWND {
    WINDOW.load(Ordering::Acquire) as HWND
}

unsafe extern "system" fn window_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match message {
        WM_CLOSE => {
            if let Some(app) = APP.get().cloned() {
                close_from_input(app);
            } else {
                ShowWindow(hwnd, SW_HIDE);
            }
            0
        }
        WM_KEYDOWN if wparam as u32 == VK_ESCAPE as u32 => {
            if let Some(app) = APP.get().cloned() {
                close_from_input(app);
            }
            0
        }
        WM_LBUTTONUP => {
            if let Some(app) = APP.get().cloned() {
                close_from_input(app);
            }
            0
        }
        WM_TIMER | UI_EVENT_MESSAGE => {
            update_session_state();
            if session_grace_expired() && is_visible() {
                if let Some(app) = APP.get().cloned() {
                    close_from_input(app);
                }
            } else {
                InvalidateRect(hwnd, std::ptr::null(), 1);
            }
            0
        }
        WM_PAINT => {
            paint(hwnd);
            0
        }
        WM_DESTROY => 0,
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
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

unsafe fn paint(hwnd: HWND) {
    let mut paint: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut paint);
    if hdc.is_null() { return; }
    let mut rect: RECT = std::mem::zeroed();
    windows_sys::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut rect);
    let background = CreateSolidBrush(0x00100A07);
    if !background.is_null() {
        FillRect(hdc, &rect, background);
        DeleteObject(background);
    }
    let border = CreateSolidBrush(0x00FFE500);
    if !border.is_null() {
        FrameRect(hdc, &rect, border);
        DeleteObject(border);
    }
    SetBkMode(hdc, TRANSPARENT as i32);
    SetTextColor(hdc, 0x00F1F5F9);
    draw_text(hdc, 24, 18, "T-BAR  /  SESSION");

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
        draw_text(hdc, 24, 48, game);
        let status = format!("{}  {}", if running { "PLAYING" } else { "SESSION ENDED" }, format_timer(seconds));
        SetTextColor(hdc, if running { 0x00FFE500 } else { 0x0094A3B8 });
        draw_text(hdc, 24, 78, &status);
    } else {
        SetTextColor(hdc, 0x0094A3B8);
        draw_text(hdc, 24, 58, "No active game session");
    }

    if let Some(app) = app {
        let use_24h = app.state::<AppState>().data.lock().map(|data| data.settings.use_24h_clock).unwrap_or(false);
        let mut now: windows_sys::Win32::Foundation::SYSTEMTIME = std::mem::zeroed();
        GetLocalTime(&mut now);
        let hour = if use_24h { now.wHour } else { match now.wHour % 12 { 0 => 12, value => value } };
        let clock = if use_24h { format!("{hour:02}:{:02}", now.wMinute) } else { format!("{hour}:{:02} {}", now.wMinute, if now.wHour < 12 { "AM" } else { "PM" }) };
        let date = format!("{:02}/{:02}/{:04}  {clock}", now.wMonth, now.wDay, now.wYear);
        SetTextColor(hdc, 0x0094A3B8);
        draw_text(hdc, 24, 104, &date);
    }
    EndPaint(hwnd, &paint);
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
    use super::{record_session, BadgeState};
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
}
