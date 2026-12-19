//! Native Win32 launcher surface. This milestone provides the native game grid
//! and launch interaction; subsequent milestones replace the GDI spike drawing
//! with Direct2D/DirectWrite and add the edit/settings workflows.

use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::OnceLock;
use tauri::{AppHandle, Manager};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, InvalidateRect, SetBkMode,
    SetTextColor, TextOutW, UpdateWindow, COLOR_WINDOW, PAINTSTRUCT, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetClientRect, GetSystemMetrics, RegisterClassW,
    SetForegroundWindow, ShowWindow, WNDCLASSW, WS_CLIPCHILDREN,
    WS_OVERLAPPEDWINDOW, SM_CXSCREEN, SM_CYSCREEN, SW_HIDE, SW_SHOW, WM_CLOSE, WM_DESTROY,
    WM_LBUTTONUP, WM_PAINT,
};

use crate::process_mgr::ProcessManager;
use crate::state::{AppState, GameEntry};

const CLASS_NAME: [u16; 18] = [
    84, 66, 97, 114, 78, 97, 116, 105, 118, 101, 87, 105, 110, 100, 111, 119, 0, 0,
];
const CLASS_NAME_TITLE: [u16; 7] = [84, 45, 66, 65, 82, 0, 0];
const TILE_LEFT: i32 = 32;
const TILE_TOP: i32 = 112;
const TILE_WIDTH: i32 = 208;
const TILE_HEIGHT: i32 = 120;
const TILE_GAP: i32 = 16;
const GRID_COLUMNS: i32 = 4;

static LAUNCHER: AtomicIsize = AtomicIsize::new(0);
static APP: OnceLock<AppHandle> = OnceLock::new();

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_CLOSE => {
            ShowWindow(hwnd, SW_HIDE);
            0
        }
        WM_PAINT => {
            paint(hwnd);
            0
        }
        WM_LBUTTONUP => {
            launch_tile(hwnd, lparam);
            0
        }
        WM_DESTROY => 0,
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

/// Create the launcher HWND on the Tauri setup thread. No WebView fallback is
/// allowed if native window registration or creation fails.
pub fn create(app: AppHandle) -> Result<(), String> {
    let _ = APP.set(app);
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
            hbrBackground: (COLOR_WINDOW + 1) as _,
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

fn visible_games() -> Vec<GameEntry> {
    let Some(app) = APP.get() else {
        return Vec::new();
    };
    let state = app.state::<AppState>();
    let Ok(data) = state.data.lock() else {
        return Vec::new();
    };
    let mut games = data.games.clone();
    let running_id = app
        .state::<ProcessManager>()
        .info()
        .ok()
        .and_then(|session| session.game_id);
    games.sort_by(|a, b| {
        let a_running = running_id.as_deref() == Some(a.id.as_str());
        let b_running = running_id.as_deref() == Some(b.id.as_str());
        b_running
            .cmp(&a_running)
            .then_with(|| b.last_played.cmp(&a.last_played))
            .then_with(|| b.playtime_seconds.cmp(&a.playtime_seconds))
    });
    games
}

unsafe fn paint(hwnd: HWND) {
    let mut paint: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut paint);
    if hdc.is_null() {
        return;
    }
    let mut client: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut client);
    SetBkMode(hdc, TRANSPARENT as i32);
    SetTextColor(hdc, 0x00202020);
    draw_text(hdc, 32, 28, "T-BAR");
    draw_text(hdc, 32, 62, "Your games");

    let games = visible_games();
    if games.is_empty() {
        draw_text(hdc, 32, 124, "No games yet. Add-game editing is coming in the next native UI milestone.");
    } else {
        let columns = (((client.right - client.left - TILE_LEFT * 2 + TILE_GAP)
            / (TILE_WIDTH + TILE_GAP))
            .clamp(1, GRID_COLUMNS)) as usize;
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
            let brush = CreateSolidBrush(0x00F4F4F4);
            if !brush.is_null() {
                FillRect(hdc, &rect, brush);
                DeleteObject(brush);
            }
            draw_text(hdc, left + 16, top + 24, &game.name);
            draw_text(hdc, left + 16, top + 66, &format_playtime(game.playtime_seconds));
            if game.exe_path.is_empty() {
                draw_text(hdc, left + 16, top + 92, "Missing executable");
            }
        }
    }
    EndPaint(hwnd, &paint);
}

unsafe fn draw_text(hdc: windows_sys::Win32::Graphics::Gdi::HDC, x: i32, y: i32, value: &str) {
    let wide: Vec<u16> = value.encode_utf16().collect();
    TextOutW(hdc, x, y, wide.as_ptr(), wide.len().min(i32::MAX as usize) as i32);
}

fn format_playtime(seconds: u64) -> String {
    if seconds < 3600 {
        format!("{} min", seconds / 60)
    } else {
        format!("{:.1}h", seconds as f64 / 3600.0)
    }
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
    let columns = (((client_width - TILE_LEFT * 2 + TILE_GAP) / step_x).clamp(1, GRID_COLUMNS)) as usize;
    let index = row as usize * columns + col as usize;
    let Some(game) = games.get(index) else {
        return;
    };
    let Some(app) = APP.get().cloned() else {
        return;
    };
    let id = game.id.clone();
    std::thread::spawn(move || match crate::launch_game(app.clone(), id) {
        Ok(_) => crate::hide_main_window(app),
        Err(error) => crate::emit_error(&app, error),
    });
}
