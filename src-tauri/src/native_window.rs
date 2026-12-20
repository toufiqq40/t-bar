//! Native Win32 launcher surface with GDI drawing and cached native image tiles.
//! Direct2D/DirectWrite parity and remaining overlay behavior are later work.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicUsize, Ordering};
use std::sync::{mpsc, Mutex, OnceLock};
use std::thread;
use std::time::Instant;
use tauri::{AppHandle, Manager};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, SYSTEMTIME, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreatePen, CreateSolidBrush, DeleteObject, EndPaint, FillRect,
    FrameRect, InvalidateRect, RoundRect, SelectObject, SetBkMode, SetTextColor, TextOutW,
    UpdateWindow,
    PAINTSTRUCT, PS_SOLID, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetClientRect, GetForegroundWindow,
    GetSystemMetrics, IsWindowVisible, PostMessageW, RegisterClassW, SetForegroundWindow,
    SetTimer, ShowWindow,
    WNDCLASSW, WS_CLIPCHILDREN,
    WS_OVERLAPPEDWINDOW, SM_CXSCREEN, SM_CYSCREEN, SW_HIDE, SW_SHOW, WM_APP, WM_CLOSE,
    WM_DESTROY, WM_KEYDOWN, WM_LBUTTONUP, WM_PAINT, WM_TIMER,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SPACE, VK_UP,
};

use crate::process_mgr::ProcessManager;
use crate::state::{AppState, GameEntry, UiEvent};

const CLASS_NAME: [u16; 18] = [
    84, 66, 97, 114, 78, 97, 116, 105, 118, 101, 87, 105, 110, 100, 111, 119, 0, 0,
];
const CLASS_NAME_TITLE: [u16; 7] = [84, 45, 66, 65, 82, 0, 0];
const TILE_LEFT: i32 = 32;
const TILE_TOP: i32 = 112;
const TILE_WIDTH: i32 = 216;
const TILE_HEIGHT: i32 = 144;
const TILE_GAP: i32 = 16;
const GRID_COLUMNS: i32 = 4;

static LAUNCHER: AtomicIsize = AtomicIsize::new(0);
static APP: OnceLock<AppHandle> = OnceLock::new();
static FOCUSED_GAME: AtomicUsize = AtomicUsize::new(0);
static KILL_ARMED: AtomicBool = AtomicBool::new(false);
static IN_FLIGHT_LAUNCHES: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
static LAST_ERROR: OnceLock<Mutex<Option<(String, Instant)>>> = OnceLock::new();
static UI_FONT: OnceLock<isize> = OnceLock::new();
const UI_EVENT_MESSAGE: u32 = WM_APP + 0x31;

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_CLOSE => {
            if crate::native_overlay::is_hud(hwnd) {
                if let Some(app) = APP.get().cloned() {
                    crate::native_overlay::close_from_input(app);
                }
            } else {
                ShowWindow(hwnd, SW_HIDE);
            }
            0
        }
        WM_PAINT => {
            if crate::native_overlay::is_hud(hwnd) {
                crate::native_overlay::paint(hwnd);
            } else {
                paint(hwnd);
            }
            0
        }
        WM_TIMER | UI_EVENT_MESSAGE => {
            if crate::native_overlay::is_hud(hwnd) {
                crate::native_overlay::tick(hwnd);
            } else {
                InvalidateRect(hwnd, std::ptr::null(), 1);
            }
            0
        }
        WM_KEYDOWN => {
            if crate::native_overlay::is_hud(hwnd) {
                crate::native_overlay::handle_key(wparam as u32);
            } else {
                navigate(hwnd, wparam as u32);
            }
            0
        }
        WM_LBUTTONUP => {
            if crate::native_overlay::is_hud(hwnd) {
                crate::native_overlay::handle_mouse(lparam);
            } else if !handle_header_click(hwnd, lparam)
                && !handle_kill_click(hwnd, lparam)
                && !handle_edit_click(hwnd, lparam)
            {
                launch_tile(hwnd, lparam);
            }
            0
        }
        WM_DESTROY => 0,
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

/// Create the launcher HWND on the Tauri setup thread. No WebView fallback is
/// allowed if native window registration or creation fails.
pub fn create(app: AppHandle) -> Result<(), String> {
    crate::native_forms::register()?;
    let _ = crate::native_images::initialize();
    let (event_tx, event_rx) = mpsc::channel();
    app.state::<AppState>()
        .ui_listeners
        .lock()
        .map_err(|e| e.to_string())?
        .push(event_tx);
    let _ = APP.set(app.clone());
    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        if instance.is_null() {
            return Err("Could not obtain the application module handle".into());
        }
        let class = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(window_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: instance,
            hIcon: std::ptr::null_mut(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: CreateSolidBrush(0x00100A07),
            lpszMenuName: std::ptr::null(),
            lpszClassName: CLASS_NAME.as_ptr(),
        };
        if RegisterClassW(&class) == 0 {
            return Err("Could not register the native launcher window class".into());
        }
        let width = 980;
        let height = 680;
        let x = (GetSystemMetrics(SM_CXSCREEN) - width) / 2;
        let y = (GetSystemMetrics(SM_CYSCREEN) - height) / 2;
        let hwnd = CreateWindowExW(
            0,
            CLASS_NAME.as_ptr(),
            CLASS_NAME_TITLE.as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            x.max(0),
            y.max(0),
            width,
            height,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return Err("Could not create the native launcher window".into());
        }
        LAUNCHER.store(hwnd as isize, Ordering::Release);
        crate::native_overlay::create(app.clone(), CLASS_NAME.as_ptr(), instance)?;
        SetTimer(hwnd, 1, 1000, None);
        thread::spawn(move || {
            while let Ok(event) = event_rx.recv() {
                if let UiEvent::AppError(message) = event {
                    if let Ok(mut last) = LAST_ERROR.get_or_init(|| Mutex::new(None)).lock() {
                        let repeated = last.as_ref().is_some_and(|(previous, at)| {
                            previous == &message && at.elapsed().as_secs() < 3
                        });
                        if !repeated {
                            *last = Some((message, Instant::now()));
                        }
                    }
                }
                let hwnd = LAUNCHER.load(Ordering::Acquire) as HWND;
                if !hwnd.is_null() {
                    PostMessageW(hwnd, UI_EVENT_MESSAGE, 0, 0);
                }
            }
        });
        Ok(())
    }
}

pub fn show() {
    let hwnd = LAUNCHER.load(Ordering::Acquire) as HWND;
    if !hwnd.is_null() {
        unsafe {
            ShowWindow(hwnd, SW_SHOW);
            SetForegroundWindow(hwnd);
            SetFocus(hwnd);
            InvalidateRect(hwnd, std::ptr::null(), 1);
            UpdateWindow(hwnd);
        }
    }
}

pub fn hide() {
    let hwnd = LAUNCHER.load(Ordering::Acquire) as HWND;
    if !hwnd.is_null() {
        unsafe { ShowWindow(hwnd, SW_HIDE) };
    }
}

pub fn hwnd() -> HWND {
    LAUNCHER.load(Ordering::Acquire) as HWND
}

pub fn app_handle() -> Option<AppHandle> {
    APP.get().cloned()
}

pub fn is_focused() -> bool {
    let hwnd = LAUNCHER.load(Ordering::Acquire) as HWND;
    !hwnd.is_null() && unsafe { GetForegroundWindow() == hwnd }
}

pub fn is_visible() -> bool {
    let hwnd = LAUNCHER.load(Ordering::Acquire) as HWND;
    !hwnd.is_null() && unsafe { IsWindowVisible(hwnd) != 0 }
}

pub fn gamepad_navigate(delta: i32) {
    let games = visible_games();
    if games.is_empty() {
        return;
    }
    let current = FOCUSED_GAME.load(Ordering::Relaxed).min(games.len() - 1);
    let next = (current as isize + delta as isize).rem_euclid(games.len() as isize) as usize;
    FOCUSED_GAME.store(next, Ordering::Relaxed);
    invalidate();
}

pub fn gamepad_select() {
    let games = visible_games();
    if let Some(game) = games.get(FOCUSED_GAME.load(Ordering::Relaxed)) {
        launch_game_by_id(game.id.clone());
    }
}

fn invalidate() {
    let hwnd = LAUNCHER.load(Ordering::Acquire) as HWND;
    if !hwnd.is_null() {
        unsafe { InvalidateRect(hwnd, std::ptr::null(), 1) };
    }
}

pub(crate) fn visible_games() -> Vec<GameEntry> {
    let Some(app) = APP.get() else {
        return Vec::new();
    };
    let state = app.state::<AppState>();
    let Ok(data) = state.data.lock() else {
        return Vec::new();
    };
    let games = data.games.clone();
    drop(data);
    let running_id = app
        .state::<ProcessManager>()
        .info()
        .ok()
        .and_then(|session| session.game_id);
    sort_game_entries(games, running_id.as_deref())
}

fn columns_for_width(client_width: i32) -> usize {
    ((client_width - TILE_LEFT * 2 + TILE_GAP) / (TILE_WIDTH + TILE_GAP))
        .clamp(1, GRID_COLUMNS) as usize
}

fn sort_game_entries(mut games: Vec<GameEntry>, running_id: Option<&str>) -> Vec<GameEntry> {
    games.sort_by(|a, b| {
        let a_running = running_id == Some(a.id.as_str());
        let b_running = running_id == Some(b.id.as_str());
        b_running
            .cmp(&a_running)
            .then_with(|| b.last_played.cmp(&a.last_played))
            .then_with(|| b.playtime_seconds.cmp(&a.playtime_seconds))
    });
    games
}

unsafe fn draw_launcher_background(hdc: windows_sys::Win32::Graphics::Gdi::HDC, client: &RECT) {
    // Approximate the reference CSS's dark blue radial wash using a restrained
    // top-to-bottom gradient that remains cheap to repaint on the native HWND.
    let height = (client.bottom - client.top).max(1);
    let bands = height.min(96);
    for band in 0..bands {
        let t = 1.0 - band as f32 / (bands - 1).max(1) as f32;
        let r = (7.0 + 13.0 * t) as u32;
        let g = (10.0 + 10.0 * t) as u32;
        let b = (16.0 + 20.0 * t) as u32;
        let color = (b << 16) | (g << 8) | r;
        let brush = CreateSolidBrush(color);
        if brush.is_null() { continue; }
        let top = client.top + band * height / bands;
        let bottom = client.top + (band + 1) * height / bands;
        let stripe = RECT { left: client.left, top, right: client.right, bottom };
        FillRect(hdc, &stripe, brush);
        DeleteObject(brush);
    }
}

unsafe fn draw_tile_surface(hdc: windows_sys::Win32::Graphics::Gdi::HDC, rect: &RECT, focused: bool) {
    let fill = CreateSolidBrush(if focused { 0x00261812 } else { 0x00231B17 });
    let pen = CreatePen(PS_SOLID, if focused { 2 } else { 1 }, if focused { 0x00FFF000 } else { 0x003B3029 });
    if fill.is_null() || pen.is_null() {
        if !fill.is_null() { DeleteObject(fill); }
        if !pen.is_null() { DeleteObject(pen); }
        return;
    }
    let old_brush = SelectObject(hdc, fill as _);
    let old_pen = SelectObject(hdc, pen as _);
    RoundRect(hdc, rect.left, rect.top, rect.right, rect.bottom, 16, 16);
    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    DeleteObject(fill);
    DeleteObject(pen);
}

unsafe fn draw_pill(hdc: windows_sys::Win32::Graphics::Gdi::HDC, x: i32, y: i32, width: i32, height: i32, label: &str, active: bool) {
    let rect = RECT { left: x, top: y, right: x + width, bottom: y + height };
    let fill = CreateSolidBrush(if active { 0x00FFF1E2 } else { 0x0032241B });
    let pen = CreatePen(PS_SOLID, 1, if active { 0x00FFF1E2 } else { 0x004B3B31 });
    if fill.is_null() || pen.is_null() {
        if !fill.is_null() { DeleteObject(fill); }
        if !pen.is_null() { DeleteObject(pen); }
        return;
    }
    let old_brush = SelectObject(hdc, fill as _);
    let old_pen = SelectObject(hdc, pen as _);
    RoundRect(hdc, rect.left, rect.top, rect.right, rect.bottom, 12, 12);
    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    DeleteObject(fill);
    DeleteObject(pen);
    SetTextColor(hdc, if active { 0x001F1208 } else { 0x00F0E8E2 });
    draw_text(hdc, x + 10, y + 9, label);
}

unsafe fn paint(hwnd: HWND) {
    let mut paint: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut paint);
    if hdc.is_null() {
        return;
    }
    let mut client: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut client);
    draw_launcher_background(hdc, &client);
    SetBkMode(hdc, TRANSPARENT as i32);
    SetTextColor(hdc, 0x00F9F5F1);
    draw_text(hdc, 32, 28, "T-BAR");
    SetTextColor(hdc, 0x00C8B4A8);
    draw_text(hdc, 32, 48, "YOUR LIBRARY");
    draw_pill(hdc, (client.right - 182).max(32), 22, 84, 32, "+ Add Game", false);
    draw_pill(hdc, (client.right - 92).max(32), 22, 72, 32, "Settings", false);
    SetTextColor(hdc, 0x00F9F5F1);
    draw_text(hdc, 32, 62, "Your games");
    draw_status(hdc, &client);

    let games = visible_games();
    let running_id = APP.get().and_then(|app| {
        app.state::<ProcessManager>()
            .info()
            .ok()
            .and_then(|session| session.game_id)
    });
    if games.is_empty() {
        draw_text(hdc, 32, 124, "No games yet. Use + Add Game above to add your first title.");
    } else {
        let columns = columns_for_width(client.right - client.left);
        for (index, game) in games.iter().enumerate() {
            let col = (index % columns) as i32;
            let row = (index / columns) as i32;
            let left = TILE_LEFT + col * (TILE_WIDTH + TILE_GAP);
            let top = TILE_TOP + row * (TILE_HEIGHT + TILE_GAP);
            let rect = RECT {
                left,
                top,
                right: left + TILE_WIDTH,
                bottom: top + TILE_HEIGHT,
            };
            draw_tile_surface(hdc, &rect, index == FOCUSED_GAME.load(Ordering::Relaxed));
            let logo_rect = RECT {
                left: left + 14,
                top: top + 22,
                right: left + 62,
                bottom: top + 70,
            };
            if !crate::native_images::draw(hdc, &game.logo_path, &logo_rect) {
                SetTextColor(hdc, 0x00FFE500);
                let fallback = game
                    .name
                    .chars()
                    .next()
                    .unwrap_or('?')
                    .to_uppercase()
                    .to_string();
                draw_text(hdc, left + 31, top + 39, &fallback);
            }
            SetTextColor(hdc, 0x00F9F5F1);
            draw_text_ellipsized(
                hdc,
                RECT {
                    left: left + 72,
                    top: top + 18,
                    right: left + TILE_WIDTH - 12,
                    bottom: top + 42,
                },
                &game.name,
            );
            SetTextColor(hdc, 0x00FCD37D);
            draw_text(hdc, left + 72, top + 49, &format_playtime(game.playtime_seconds));
            if running_id.as_deref() == Some(game.id.as_str()) {
                SetTextColor(hdc, 0x008FF522);
                draw_text(hdc, left + 72, top + 75, "RUNNING");
            } else if game.exe_path.is_empty() {
                SetTextColor(hdc, 0x00B8A394);
                draw_text(hdc, left + 72, top + 75, "Missing executable");
            }
            SetTextColor(hdc, 0x00FFE500);
            draw_pill(hdc, left + TILE_WIDTH - 58, top + 104, 48, 28, "Edit", false);
        }
    }
    EndPaint(hwnd, &paint);
}

unsafe fn draw_status(hdc: windows_sys::Win32::Graphics::Gdi::HDC, client: &RECT) {
    if let Some(app) = APP.get() {
        if let Ok(session) = app.state::<ProcessManager>().info() {
            if session.running {
                SetTextColor(hdc, 0x00FFE500);
                draw_text(
                    hdc,
                    32,
                    88,
                    &format!(
                        "Running: {}  {}",
                        session.game_name.as_deref().unwrap_or("Game"),
                        format_elapsed(session.elapsed_seconds)
                    ),
                );
                let kill_label = if KILL_ARMED.load(Ordering::Relaxed) {
                    "Click again to Confirm Kill"
                } else {
                    "Force Kill"
                };
                draw_text(hdc, (client.right - 220).max(32), 62, kill_label);
            } else {
                SetTextColor(hdc, 0x00B8A394);
                draw_text(hdc, 32, 88, "Ready to launch");
            }
        }
        let use_24h = app
            .state::<AppState>()
            .data
            .lock()
            .map(|data| data.settings.use_24h_clock)
            .unwrap_or(false);
        let mut local_time: SYSTEMTIME = std::mem::zeroed();
        GetLocalTime(&mut local_time);
        let hour = if use_24h {
            local_time.wHour
        } else {
            match local_time.wHour % 12 {
                0 => 12,
                value => value,
            }
        };
        let am_pm = if local_time.wHour < 12 { "AM" } else { "PM" };
        let clock = if use_24h {
            format!("{hour:02}:{:02}", local_time.wMinute)
        } else {
            format!("{hour}:{:02} {am_pm}", local_time.wMinute)
        };
        let date_time = format!(
            "{:02}/{:02}/{:04}  {clock}",
            local_time.wMonth, local_time.wDay, local_time.wYear
        );
        SetTextColor(hdc, 0x00B8A394);
        draw_text(hdc, 32, (client.bottom - 32).max(0), &date_time);
    }
    if let Some(last_error) = LAST_ERROR.get() {
        if let Ok(last_error) = last_error.lock() {
            if let Some((message, at)) = last_error.as_ref() {
                if at.elapsed().as_secs() < 3 {
                    SetTextColor(hdc, 0x000000FF);
                    draw_text(hdc, 32, (client.bottom - 60).max(0), message);
                }
            }
        }
    }
}

fn format_elapsed(seconds: u64) -> String {
    format!("{:02}:{:02}:{:02}", seconds / 3600, (seconds / 60) % 60, seconds % 60)
}

unsafe fn select_ui_font(hdc: windows_sys::Win32::Graphics::Gdi::HDC) -> windows_sys::Win32::Graphics::Gdi::HGDIOBJ {
    const SEGOE_UI: [u16; 9] = [83, 101, 103, 111, 101, 32, 85, 73, 0];
    let font = *UI_FONT.get_or_init(|| {
        CreateFontW(
            -15, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, SEGOE_UI.as_ptr(),
        ) as isize
    });
    SelectObject(hdc, font as _)
}

unsafe fn draw_text(hdc: windows_sys::Win32::Graphics::Gdi::HDC, x: i32, y: i32, value: &str) {
    let wide: Vec<u16> = value.encode_utf16().collect();
    let previous = select_ui_font(hdc);
    TextOutW(hdc, x, y, wide.as_ptr(), wide.len().min(i32::MAX as usize) as i32);
    SelectObject(hdc, previous);
}

unsafe fn draw_text_ellipsized(
    hdc: windows_sys::Win32::Graphics::Gdi::HDC,
    rect: RECT,
    value: &str,
) {
    let max_chars = ((rect.right - rect.left).max(1) / 8).max(1) as usize;
    let display = ellipsize_by_char_count(value, max_chars);
    draw_text(hdc, rect.left, rect.top + 3, &display);
}

fn ellipsize_by_char_count(value: &str, max_chars: usize) -> String {
    let chars: Vec<char> = value.chars().collect();
    if chars.len() <= max_chars {
        return value.to_owned();
    }
    let visible = max_chars.saturating_sub(1);
    chars.into_iter().take(visible).chain(std::iter::once('…')).collect()
}

fn format_playtime(seconds: u64) -> String {
    if seconds < 3600 {
        format!("{} min", seconds / 60)
    } else {
        format!("{:.1}h", seconds as f64 / 3600.0)
    }
}

unsafe fn handle_header_click(hwnd: HWND, lparam: LPARAM) -> bool {
    let x = (lparam as u32 & 0xffff) as u16 as i16 as i32;
    let y = ((lparam as u32 >> 16) & 0xffff) as u16 as i16 as i32;
    if !(16..52).contains(&y) {
        return false;
    }
    let mut client: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut client);
    let Some(app) = APP.get().cloned() else { return false; };
    if x >= client.right - 190 && x < client.right - 100 {
        crate::native_forms::open_game(app, None);
        true
    } else if x >= client.right - 100 {
        crate::native_forms::open_settings(app);
        true
    } else {
        false
    }
}

unsafe fn handle_edit_click(hwnd: HWND, lparam: LPARAM) -> bool {
    let x = (lparam as u32 & 0xffff) as u16 as i16 as i32;
    let y = ((lparam as u32 >> 16) & 0xffff) as u16 as i16 as i32;
    if x < TILE_LEFT || y < TILE_TOP { return false; }
    let mut client: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut client);
    let step_x = TILE_WIDTH + TILE_GAP;
    let step_y = TILE_HEIGHT + TILE_GAP;
    let col = (x - TILE_LEFT) / step_x;
    let row = (y - TILE_TOP) / step_y;
    if col >= GRID_COLUMNS || (x - TILE_LEFT) % step_x < TILE_WIDTH - 60
        || (x - TILE_LEFT) % step_x >= TILE_WIDTH || (y - TILE_TOP) % step_y < 80
        || (y - TILE_TOP) % step_y >= TILE_HEIGHT
    {
        return false;
    }
    let columns = columns_for_width(client.right - client.left);
    let index = row as usize * columns + col as usize;
    let games = visible_games();
    let Some(game) = games.get(index).cloned() else { return false; };
    let Some(app) = APP.get().cloned() else { return false; };
    crate::native_forms::open_game(app, Some(game));
    true
}

unsafe fn launch_tile(hwnd: HWND, lparam: LPARAM) {
    let x = (lparam as u32 & 0xffff) as u16 as i16 as i32;
    let y = ((lparam as u32 >> 16) & 0xffff) as u16 as i16 as i32;
    if x < TILE_LEFT || y < TILE_TOP {
        return;
    }
    let step_x = TILE_WIDTH + TILE_GAP;
    let step_y = TILE_HEIGHT + TILE_GAP;
    let col = (x - TILE_LEFT) / step_x;
    let row = (y - TILE_TOP) / step_y;
    if col >= GRID_COLUMNS || (x - TILE_LEFT) % step_x >= TILE_WIDTH || (y - TILE_TOP) % step_y >= TILE_HEIGHT {
        return;
    }
    let games = visible_games();
    let client_width = {
        let mut client: RECT = std::mem::zeroed();
        GetClientRect(hwnd, &mut client);
        client.right - client.left
    };
    let columns = columns_for_width(client_width);
    let index = row as usize * columns + col as usize;
    let Some(game) = games.get(index) else {
        return;
    };
    FOCUSED_GAME.store(index, Ordering::Relaxed);
    launch_game_by_id(game.id.clone());
}

fn launch_game_by_id(id: String) {
    let Some(app) = APP.get().cloned() else {
        return;
    };
    let flights = IN_FLIGHT_LAUNCHES.get_or_init(|| Mutex::new(HashSet::new()));
    let Ok(mut active) = flights.lock() else {
        return;
    };
    if !active.insert(id.clone()) {
        return;
    }
    drop(active);
    thread::spawn(move || {
        let result = crate::launch_game(app.clone(), id.clone());
        if let Err(error) = result {
            crate::emit_error(&app, error);
        } else {
            crate::hide_main_window(app.clone());
        }
        if let Some(flights) = IN_FLIGHT_LAUNCHES.get() {
            if let Ok(mut active) = flights.lock() {
                active.remove(&id);
            }
        }
    });
}

fn navigate(hwnd: HWND, key: u32) {
    if key as u16 == VK_ESCAPE {
        hide();
        return;
    }
    let games = visible_games();
    if games.is_empty() {
        return;
    }
    let mut selected = FOCUSED_GAME.load(Ordering::Relaxed).min(games.len() - 1);
    let client_width = unsafe {
        let mut client: RECT = std::mem::zeroed();
        GetClientRect(hwnd, &mut client);
        client.right - client.left
    };
    let columns = columns_for_width(client_width);
    match key as u16 {
        VK_LEFT => selected = (selected + games.len() - 1) % games.len(),
        VK_RIGHT => selected = (selected + 1) % games.len(),
        VK_UP => selected = (selected + games.len() - columns.min(games.len())) % games.len(),
        VK_DOWN => selected = (selected + columns) % games.len(),
        VK_RETURN | VK_SPACE => {
            if let Some(game) = games.get(selected) {
                launch_game_by_id(game.id.clone());
            }
            return;
        }
        _ => return,
    }
    FOCUSED_GAME.store(selected, Ordering::Relaxed);
    unsafe { InvalidateRect(hwnd, std::ptr::null(), 1) };
}

unsafe fn handle_kill_click(hwnd: HWND, lparam: LPARAM) -> bool {
    let x = (lparam as u32 & 0xffff) as u16 as i16 as i32;
    let y = ((lparam as u32 >> 16) & 0xffff) as u16 as i16 as i32;
    let mut client: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut client);
    if x < client.right - 240 || y < 48 || y > 104 {
        return false;
    }
    let running = APP.get().is_some_and(|app| {
        app.state::<ProcessManager>()
            .info()
            .map(|session| session.running)
            .unwrap_or(false)
    });
    if !running {
        return false;
    }
    if !KILL_ARMED.swap(true, Ordering::AcqRel) {
        InvalidateRect(hwnd, std::ptr::null(), 1);
        return true;
    }
    KILL_ARMED.store(false, Ordering::Release);
    if let Some(app) = APP.get().cloned() {
        thread::spawn(move || {
            if let Err(error) = crate::force_kill_game(app.clone()) {
                crate::emit_error(&app, error);
            }
        });
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game(id: &str, last_played: u64, playtime_seconds: u64) -> GameEntry {
        GameEntry {
            id: id.into(),
            name: id.into(),
            last_played,
            playtime_seconds,
            ..GameEntry::default()
        }
    }

    #[test]
    fn native_title_ellipsis_keeps_short_titles_and_truncates_unicode_safely() {
        assert_eq!(ellipsize_by_char_count("Hades", 8), "Hades");
        assert_eq!(ellipsize_by_char_count("The Legend of Zelda", 8), "The Leg…");
        assert_eq!(ellipsize_by_char_count("猫とドラゴン", 5), "猫とドラ…");
        assert_eq!(ellipsize_by_char_count("A long title", 1), "…");
    }

    #[test]
    fn launcher_grid_columns_follow_client_width_and_remain_bounded() {
        assert_eq!(columns_for_width(980), 4);
        assert_eq!(columns_for_width(760), 3);
        assert_eq!(columns_for_width(560), 2);
        assert_eq!(columns_for_width(300), 1);
        assert_eq!(columns_for_width(5000), 4);
    }

    #[test]
    fn launcher_sorts_running_first_then_recent_then_playtime() {
        let games = vec![
            game("old", 1, 90_000),
            game("recent", 30, 60),
            game("running", 2, 120),
            game("tie-low", 20, 300),
            game("tie-high", 20, 600),
        ];
        let sorted = sort_game_entries(games, Some("running"));
        let ids: Vec<_> = sorted.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(ids, ["running", "recent", "tie-high", "tie-low", "old"]);
    }

    #[test]
    fn native_playtime_uses_minutes_below_an_hour_and_decimal_hours_after() {
        assert_eq!(format_playtime(3_599), "59 min");
        assert_eq!(format_playtime(3_600), "1.0h");
    }

    #[test]
    fn session_clock_formats_elapsed_hours_minutes_and_seconds() {
        assert_eq!(format_elapsed(3_661), "01:01:01");
    }
}
