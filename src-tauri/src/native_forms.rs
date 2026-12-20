//! Native game-edit and settings dialogs for the launcher.

use std::sync::atomic::{AtomicIsize, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::DialogExt;
use windows_sys::Win32::Foundation::{HWND, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{CreateSolidBrush, SetBkColor, SetTextColor};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BM_GETCHECK, BM_SETCHECK, BS_AUTOCHECKBOX, BS_PUSHBUTTON, CreateWindowExW,
    DefWindowProcW, DestroyWindow, GetDlgItem, GetSystemMetrics,
    GetDlgCtrlID, GetWindowTextLengthW, GetWindowTextW, MessageBoxW, RegisterClassW,
    SendMessageW, SetForegroundWindow, SetWindowTextW, ShowWindow, WNDCLASSW,
    WS_CAPTION, WS_CHILD, WS_EX_CLIENTEDGE, WS_EX_DLGMODALFRAME, WS_OVERLAPPED,
    WS_SYSMENU, WS_TABSTOP, WS_VISIBLE, ES_AUTOHSCROLL, MB_ICONWARNING,
    MB_OK, SM_CXSCREEN, SM_CYSCREEN, SW_HIDE, WM_CLOSE, WM_COMMAND,
    WM_CREATE, WM_CTLCOLORBTN, WM_CTLCOLORSTATIC, WM_CTLCOLOREDIT, WM_DESTROY,
};

use crate::state::{AppState, GameEntry, Settings};

const CLASS: [u16; 17] = [78, 97, 116, 105, 118, 101, 70, 111, 114, 109, 87, 105, 110, 100, 111, 119, 0];
const FORM_W: i32 = 520;
const GAME_H: i32 = 610;
const SETTINGS_H: i32 = 500;
const NAME: u16 = 101;
const EXE: u16 = 102;
const LOGO: u16 = 103;
const ARGS: u16 = 104;
const WORK_DIR: u16 = 105;
const TRACKED_EXE: u16 = 106;
const PLAYTIME: u16 = 107;
const AUTO_START: u16 = 201;
const CLOCK_24: u16 = 202;
const MUTED: u16 = 203;
const VOLUME: u16 = 204;
const AFTERBURNER: u16 = 205;
const RTSS: u16 = 206;
const SAVE: u16 = 900;
const CANCEL: u16 = 901;
const BROWSE_EXE: u16 = 910;
const BROWSE_LOGO: u16 = 911;
const BROWSE_TRACKED: u16 = 912;
const BROWSE_AFTERBURNER: u16 = 913;
const BROWSE_RTSS: u16 = 914;

#[derive(Clone)]
enum Form {
    Game(Option<GameEntry>),
    Settings(Settings),
}

struct ActiveForm {
    generation: u64,
    kind: Form,
}

static FORM: OnceLock<Mutex<Option<ActiveForm>>> = OnceLock::new();
static FORM_WINDOW: AtomicIsize = AtomicIsize::new(0);
static GENERATION: AtomicU64 = AtomicU64::new(1);
static FIELD_BRUSH: OnceLock<isize> = OnceLock::new();
static BUTTON_BRUSH: OnceLock<isize> = OnceLock::new();
static PRIMARY_BRUSH: OnceLock<isize> = OnceLock::new();

#[link(name = "user32")]
extern "system" {
    fn EnableWindow(hwnd: HWND, enable: i32) -> i32;
}

fn form_state() -> &'static Mutex<Option<ActiveForm>> {
    FORM.get_or_init(|| Mutex::new(None))
}

pub fn register() -> Result<(), String> {
    unsafe {
        let instance = windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(std::ptr::null());
        let class = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(form_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: instance,
            hIcon: std::ptr::null_mut(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: CreateSolidBrush(0x00100A07),
            lpszMenuName: std::ptr::null(),
            lpszClassName: CLASS.as_ptr(),
        };
        if RegisterClassW(&class) == 0 {
            return Err("Could not register the native form window class".into());
        }
    }
    Ok(())
}

pub fn open_game(app: AppHandle, game: Option<GameEntry>) {
    let title = if game.is_some() { "Edit Game" } else { "Add Game" };
    open(app, Form::Game(game), title, GAME_H);
}

pub fn open_settings(app: AppHandle) {
    let settings = app
        .state::<AppState>()
        .data
        .lock()
        .map(|data| data.settings.clone())
        .unwrap_or_default();
    open(app, Form::Settings(settings), "Settings", SETTINGS_H);
}

fn open(app: AppHandle, form: Form, title: &str, height: i32) {
    let main = crate::native_window::hwnd();
    if main.is_null() {
        return;
    }
    let generation = GENERATION.fetch_add(1, Ordering::Relaxed);
    if let Ok(mut current) = form_state().lock() {
        *current = Some(ActiveForm { generation, kind: form });
    } else {
        return;
    }
    unsafe {
        let x = (GetSystemMetrics(SM_CXSCREEN) - FORM_W) / 2;
        let y = (GetSystemMetrics(SM_CYSCREEN) - height) / 2;
        EnableWindow(main, 0);
        let hwnd = CreateWindowExW(
            WS_EX_DLGMODALFRAME,
            CLASS.as_ptr(),
            wide(title).as_ptr(),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_VISIBLE,
            x.max(0),
            y.max(0),
            FORM_W,
            height,
            main,
            std::ptr::null_mut(),
            windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(std::ptr::null()),
            std::ptr::null(),
        );
        if hwnd.is_null() {
            EnableWindow(main, 1);
            if let Ok(mut current) = form_state().lock() { *current = None; }
            crate::emit_error(&app, "Could not open the native dialog.");
            return;
        }
        let _ = app;
        FORM_WINDOW.store(hwnd as isize, Ordering::Release);
        SetForegroundWindow(hwnd);
    }
}

unsafe extern "system" fn form_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: isize) -> LRESULT {
    match message {
        WM_CREATE => {
            create_controls(hwnd);
            0
        }
        WM_COMMAND => {
            if (wparam & 0xffff) as u16 == CANCEL {
                close(hwnd);
            } else if (wparam & 0xffff) as u16 == SAVE {
                save(hwnd);
            } else {
                browse(hwnd, (wparam & 0xffff) as u16);
            }
            0
        }
        WM_CLOSE => {
            close(hwnd);
            0
        }
        WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC => {
            let hdc = wparam as windows_sys::Win32::Graphics::Gdi::HDC;
            SetTextColor(hdc, 0x00F9F5F1);
            SetBkColor(hdc, 0x00261812);
            *FIELD_BRUSH.get_or_init(|| CreateSolidBrush(0x00261812) as isize) as LRESULT
        }
        WM_CTLCOLORBTN => {
            let hdc = wparam as windows_sys::Win32::Graphics::Gdi::HDC;
            let control_id = GetDlgCtrlID(lparam as HWND) as u16;
            if control_id == SAVE {
                SetTextColor(hdc, 0x001F1208);
                SetBkColor(hdc, 0x00F8BD38);
                *PRIMARY_BRUSH.get_or_init(|| CreateSolidBrush(0x00F8BD38) as isize) as LRESULT
            } else {
                SetTextColor(hdc, 0x00F9F5F1);
                SetBkColor(hdc, 0x0032241B);
                *BUTTON_BRUSH.get_or_init(|| CreateSolidBrush(0x0032241B) as isize) as LRESULT
            }
        }
        WM_DESTROY => 0,
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

unsafe fn create_controls(hwnd: HWND) {
    let form = form_state().lock().ok().and_then(|state| state.as_ref().map(|f| f.kind.clone()));
    let button_y = if matches!(&form, Some(Form::Settings(_))) { 438 } else { 548 };
    match form {
        Some(Form::Game(game)) => create_game_fields(hwnd, game.as_ref()),
        Some(Form::Settings(settings)) => create_settings_fields(hwnd, &settings),
        None => return,
    }
    child(hwnd, "BUTTON", "Cancel", 405, button_y, 110, 34, CANCEL, WS_TABSTOP | BS_PUSHBUTTON as u32);
    child(hwnd, "BUTTON", "Save", 285, button_y, 110, 34, SAVE, WS_TABSTOP | BS_PUSHBUTTON as u32);
}

unsafe fn create_game_fields(hwnd: HWND, game: Option<&GameEntry>) {
    field(hwnd, "Game Name", NAME, game.map(|g| g.name.as_str()).unwrap_or(""), 22, FORM_W - 44, None);
    field(hwnd, "Game Executable (.exe)", EXE, game.map(|g| g.exe_path.as_str()).unwrap_or(""), 90, FORM_W - 44, Some((BROWSE_EXE, "Browse…")));
    field(hwnd, "Custom Logo / Icon (optional)", LOGO, game.map(|g| g.logo_path.as_str()).unwrap_or(""), 158, FORM_W - 44, Some((BROWSE_LOGO, "Browse…")));
    field(hwnd, "Launch Arguments (optional)", ARGS, game.map(|g| g.args.as_str()).unwrap_or(""), 226, FORM_W - 44, None);
    field(hwnd, "Working Directory (optional)", WORK_DIR, game.map(|g| g.working_dir.as_str()).unwrap_or(""), 294, FORM_W - 44, None);
    field(hwnd, "Actual Game Executable (optional)", TRACKED_EXE, game.map(|g| g.tracked_exe_path.as_str()).unwrap_or(""), 362, FORM_W - 44, Some((BROWSE_TRACKED, "Browse…")));
    let playtime = game.map(|g| format!("{}", g.playtime_seconds as f64 / 3600.0)).unwrap_or_else(|| "0".into());
    field(hwnd, "Playtime (hours)", PLAYTIME, &playtime, 430, FORM_W - 44, None);
}

unsafe fn create_settings_fields(hwnd: HWND, settings: &Settings) {
    checkbox(hwnd, "Auto-Start with Windows", AUTO_START, 36, settings.auto_start);
    checkbox(hwnd, "24-Hour Clock Format", CLOCK_24, 76, settings.use_24h_clock);
    checkbox(hwnd, "Mute Navigation Sounds", MUTED, 116, settings.ui_muted);
    field(hwnd, "UI Sound Volume (0–100)", VOLUME, &format!("{}", (settings.ui_volume * 100.0).round() as u8), 166, FORM_W - 44, None);
    field(hwnd, "MSI Afterburner Path (optional)", AFTERBURNER, &settings.afterburner_path, 234, FORM_W - 44, Some((BROWSE_AFTERBURNER, "Browse…")));
    field(hwnd, "RTSS Path (optional)", RTSS, &settings.rtss_path, 302, FORM_W - 44, Some((BROWSE_RTSS, "Browse…")));
}

fn field_geometry(width: i32, has_browse: bool) -> (i32, Option<(i32, i32)>) {
    let width = width.max(0);
    if has_browse {
        let browse_width = width.min(86);
        let gap = if width >= 94 { 8 } else { 0 };
        let input_width = (width - browse_width - gap).max(0);
        (input_width, Some((22 + input_width + gap, browse_width)))
    } else {
        (width, None)
    }
}

unsafe fn field(hwnd: HWND, label: &str, id: u16, value: &str, y: i32, width: i32, browse: Option<(u16, &str)>) {
    child(hwnd, "STATIC", label, 22, y, FORM_W - 44, 20, 0, 0);
    let (field_width, browse_geometry) = field_geometry(width, browse.is_some());
    child(hwnd, "EDIT", value, 22, y + 22, field_width, 28, id, WS_TABSTOP | ES_AUTOHSCROLL as u32);
    if let (Some((browse_id, text)), Some((browse_x, browse_width))) = (browse, browse_geometry) {
        child(hwnd, "BUTTON", text, browse_x, y + 22, browse_width, 28, browse_id, WS_TABSTOP | BS_PUSHBUTTON as u32);
    }
}

unsafe fn checkbox(hwnd: HWND, text: &str, id: u16, y: i32, checked: bool) {
    let control = child(hwnd, "BUTTON", text, 22, y, FORM_W - 44, 28, id, WS_TABSTOP | BS_AUTOCHECKBOX as u32);
    SendMessageW(control, BM_SETCHECK, if checked { 1 } else { 0 }, 0);
}

unsafe fn child(parent: HWND, class: &str, text: &str, x: i32, y: i32, w: i32, h: i32, id: u16, style: u32) -> HWND {
    let class = wide(class);
    let text = wide(text);
    CreateWindowExW(
        if class.as_slice() == wide("EDIT").as_slice() { WS_EX_CLIENTEDGE } else { 0 },
        class.as_ptr(),
        text.as_ptr(),
        WS_CHILD | WS_VISIBLE | style,
        x, y, w, h,
        parent,
        id as usize as _,
        windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(std::ptr::null()),
        std::ptr::null(),
    )
}

unsafe fn read(hwnd: HWND, id: u16) -> String {
    let control = GetDlgItem(hwnd, id as i32);
    if control.is_null() { return String::new(); }
    let length = GetWindowTextLengthW(control).max(0) as usize;
    let mut buffer = vec![0u16; length + 1];
    let copied = GetWindowTextW(control, buffer.as_mut_ptr(), buffer.len() as i32).max(0) as usize;
    String::from_utf16_lossy(&buffer[..copied]).trim().to_string()
}

unsafe fn save(hwnd: HWND) {
    let active = form_state().lock().ok().and_then(|s| s.as_ref().map(|f| f.kind.clone()));
    let Some(active) = active else { return; };
    let Some(app) = crate::native_window::app_handle() else { return; };
    match active {
        Form::Game(original) => {
            let name = read(hwnd, NAME);
            let exe_path = read(hwnd, EXE);
            if name.is_empty() || exe_path.is_empty() {
                message(hwnd, "Please enter both a Game Name and an Executable (.exe) path.");
                return;
            }
            let playtime_text = read(hwnd, PLAYTIME);
            let original_seconds = original.as_ref().map(|g| g.playtime_seconds).unwrap_or(0);
            let original_text = format!("{}", original_seconds as f64 / 3600.0);
            let playtime_seconds = match parse_playtime(&playtime_text, &original_text, original_seconds) {
                Ok(value) => value,
                Err(error) => { message(hwnd, error); return; }
            };
            let mut game = GameEntry {
                id: original.as_ref().map(|g| g.id.clone()).unwrap_or_default(),
                name,
                exe_path: exe_path.clone(),
                logo_path: read(hwnd, LOGO),
                args: read(hwnd, ARGS),
                working_dir: read(hwnd, WORK_DIR),
                tracked_exe_path: read(hwnd, TRACKED_EXE),
                playtime_seconds,
                last_played: original.as_ref().map(|g| g.last_played).unwrap_or(0),
            };
            if game.logo_path.is_empty() {
                if let Ok(path) = crate::extract_exe_icon(app.clone(), exe_path) {
                    game.logo_path = path;
                }
            }
            let edited = playtime_seconds != original_seconds;
            if let Err(error) = crate::add_or_update_game(app, game, Some(edited)) {
                message(hwnd, &error);
                return;
            }
            close(hwnd);
        }
        Form::Settings(previous) => {
            let mut settings = previous;
            settings.auto_start = checked(hwnd, AUTO_START);
            settings.use_24h_clock = checked(hwnd, CLOCK_24);
            settings.ui_muted = checked(hwnd, MUTED);
            let volume_text = read(hwnd, VOLUME);
            settings.ui_volume = if volume_text.is_empty() {
                0.0
            } else {
                match volume_text.parse::<u8>() {
                    Ok(value) if value <= 100 => value as f32 / 100.0,
                    _ => { message(hwnd, "UI sound volume must be between 0 and 100."); return; }
                }
            };
            settings.afterburner_path = read(hwnd, AFTERBURNER);
            settings.rtss_path = read(hwnd, RTSS);
            if let Err(error) = crate::save_settings(app, settings) {
                message(hwnd, &error);
                return;
            }
            close(hwnd);
        }
    }
}

fn parse_playtime(value: &str, original_value: &str, original_seconds: u64) -> Result<u64, &'static str> {
    if value == original_value { return Ok(original_seconds); }
    let hours = if value.is_empty() { return Err("Enter a valid playtime in hours."); } else {
        value.parse::<f64>().map_err(|_| "Playtime must be a non-negative number of hours.")?
    };
    if !hours.is_finite() || hours < 0.0 {
        return Err("Playtime must be a non-negative number of hours.");
    }
    if hours == original_value.parse::<f64>().unwrap_or(f64::NAN) {
        return Ok(original_seconds);
    }
    let seconds = (hours * 3600.0).round();
    if !seconds.is_finite() || seconds > 9_007_199_254_740_991.0 {
        return Err("Playtime must be a non-negative whole number of seconds.");
    }
    Ok(seconds as u64)
}

unsafe fn checked(hwnd: HWND, id: u16) -> bool {
    SendMessageW(GetDlgItem(hwnd, id as i32), BM_GETCHECK, 0, 0) == 1
}

unsafe fn browse(hwnd: HWND, id: u16) {
    let (filter, extensions, target) = match id {
        BROWSE_EXE => ("Executable", vec!["exe"], EXE),
        BROWSE_LOGO => ("Images", vec!["png", "jpg", "jpeg", "webp", "ico"], LOGO),
        BROWSE_TRACKED => ("Executable", vec!["exe"], TRACKED_EXE),
        BROWSE_AFTERBURNER => ("Executable", vec!["exe"], AFTERBURNER),
        BROWSE_RTSS => ("Executable", vec!["exe"], RTSS),
        _ => return,
    };
    let Some(app) = crate::native_window::app_handle() else { return; };
    let generation = form_state().lock().ok().and_then(|f| f.as_ref().map(|f| f.generation));
    let window = hwnd as isize;
    app.dialog().file().add_filter(filter, &extensions).pick_file(move |picked| {
        let Some(path) = picked.and_then(|file| file.into_path().ok()) else { return; };
        if FORM_WINDOW.load(Ordering::Acquire) != window { return; }
        if form_state().lock().ok().and_then(|f| f.as_ref().map(|f| f.generation)) != generation { return; }
        let value = wide(&path.to_string_lossy());
        unsafe { SetWindowTextW(GetDlgItem(window as HWND, target as i32), value.as_ptr()); }
        if id == BROWSE_EXE {
            let current_name = unsafe { read(window as HWND, NAME) };
            if current_name.is_empty() {
                if let Some(stem) = path.file_stem().and_then(|part| part.to_str()) {
                    let name = wide(stem);
                    unsafe { SetWindowTextW(GetDlgItem(window as HWND, NAME as i32), name.as_ptr()); }
                }
            }
        }
    });
}

unsafe fn close(hwnd: HWND) {
    let main = crate::native_window::hwnd();
    FORM_WINDOW.store(0, Ordering::Release);
    if let Ok(mut current) = form_state().lock() { *current = None; }
    ShowWindow(hwnd, SW_HIDE);
    DestroyWindow(hwnd);
    EnableWindow(main, 1);
    SetForegroundWindow(main);
}

unsafe fn message(hwnd: HWND, text: &str) {
    MessageBoxW(hwnd, wide(text).as_ptr(), wide("T-BAR").as_ptr(), MB_OK | MB_ICONWARNING);
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}


#[cfg(test)]
mod tests {
    use super::{field_geometry, parse_playtime};

    #[test]
    fn form_fields_reserve_a_valid_full_width_for_browse_controls() {
        assert_eq!(field_geometry(476, false), (476, None));
        assert_eq!(field_geometry(476, true), (382, Some((412, 86))));
        assert_eq!(field_geometry(40, true), (0, Some((22, 40))));
    }

    #[test]
    fn formatting_only_playtime_changes_preserve_exact_seconds() {
        assert_eq!(parse_playtime("1.0000", "1", 3_600), Ok(3_600));
        assert_eq!(parse_playtime("0.50000", "0.5", 1_800), Ok(1_800));
    }

    #[test]
    fn explicit_playtime_edits_round_to_seconds() {
        assert_eq!(parse_playtime("1.25", "1", 3_600), Ok(4_500));
        assert_eq!(parse_playtime("0.00014", "0", 0), Ok(1));
    }

    #[test]
    fn playtime_input_errors_match_the_reference_copy() {
        assert_eq!(parse_playtime("", "0", 0), Err("Enter a valid playtime in hours."));
        assert_eq!(parse_playtime("-1", "0", 0), Err("Playtime must be a non-negative number of hours."));
    }

    #[test]
    fn rejects_nan_infinity_and_values_outside_safe_integer_range() {
        assert!(parse_playtime("NaN", "0", 0).is_err());
        assert!(parse_playtime("inf", "0", 0).is_err());
        assert!(parse_playtime("2501999792990", "0", 0).is_err());
    }
}
