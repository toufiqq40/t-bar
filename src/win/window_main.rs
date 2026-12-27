//! Main Launcher window controller: Library grid, active session banner, Add/Edit
//! modal (with native IFileDialog pickers and playtime merge safety), Settings screen
//! (with Browse-pick persistence and auto-start via Task Scheduler), keyboard and XInput gamepad.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};

use windows::core::{w, Result, PCWSTR};
use windows::Win32::Foundation::{HGLOBAL, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWINDOWATTRIBUTE};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, InvalidateRect, ValidateRect, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, DIB_RGB_COLORS, HGDIOBJ,
};
use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, SetFocus, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_RETURN,
    VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use tbar::forms::{ModalControl, ModalKind, SettingsControl, Tab};
use tbar::gamepad::{self, NavEvent};
use tbar::model::{Game, Library};
use tbar::overlay_tools::AutoCloseTimer;
use tbar::process_mgr::{self, SessionTick, SessionTracker};
use tbar::{autostart, launch_plan, overlay_tools, session_clock, ui_logic};
use tbar::text_input::{Filter, TextField};

use super::gfx::{Gfx, Surface};
use super::icons;
use super::launcher_view::{self, Hit, UiLayout, ViewBanner, ViewCard, ViewData};
use super::{ghelper_win, pickers, wic};
use super::tray;

pub const CLASS_NAME: PCWSTR = w!("TBAR_MAIN_WINDOW");
pub const WM_TRAYICON: u32 = WM_APP + 1;
/// Posted by a second T-BAR launch (or single-instance forwarder): open Main Launcher.
pub const WM_TBAR_SHOW: u32 = WM_APP + 2;

const DEFAULT_W: f32 = 980.0;
const DEFAULT_H: f32 = 680.0;
const MIN_W: f32 = 780.0;
const MIN_H: f32 = 540.0;

const TIMER_ID: usize = 7;

struct ActiveSession {
    tracker: SessionTracker,
    name: String,
    tracked_path: Option<PathBuf>,
    playtime_added_secs: u64,
    last_disk_flush_ms: u64,
    last_handoff_scan_ms: u64,
}

struct App {
    hwnd: Cell<HWND>,
    dpi: Cell<u32>,
    gfx: RefCell<Option<Gfx>>,
    surface: RefCell<Option<Surface>>,
    icon: Cell<windows::Win32::UI::WindowsAndMessaging::HICON>,
    taskbar_created_msg: Cell<u32>,

    storage: RefCell<Option<tbar::storage::Storage>>,
    save_locked: Cell<bool>,
    library: RefCell<Library>,
    tab: Cell<Tab>,
    modal: RefCell<Option<ModalKind>>,
    settings_form: RefCell<tbar::forms::SettingsForm>,
    focused: RefCell<Option<Hit>>,
    hovered: RefCell<Option<Hit>>,
    layout: RefCell<Option<UiLayout>>,

    scroll: Cell<f32>,
    settings_scroll: Cell<f32>,
    modal_scroll: Cell<f32>,
    caret_on: Cell<bool>,
    save_msg: RefCell<Option<(String, bool)>>,
    save_msg_until_ms: Cell<u64>,
    cur_timer_ms: Cell<u32>,
    last_banner_secs: Cell<u64>,

    icons_gpu: RefCell<HashMap<String, (String, Option<ID2D1Bitmap>)>>,

    session: RefCell<Option<ActiveSession>>,
    launching_in_flight: Cell<bool>,
    pending_focus_pid: Cell<Option<u32>>,
    pending_focus_until_ms: Cell<u64>,
    tray_ok: Cell<bool>,
    tray_retry_count: Cell<u8>,
    tray_retry_next_ms: Cell<u64>,
    auto_close: RefCell<AutoCloseTimer>,
    tools_manually_stopped: Cell<bool>,
    force_kill_cooldown_until_ms: Cell<u64>,
    ghelper: RefCell<tbar::ghelper::GHelperController>,
    bg_scan_tick: Cell<u8>,
    gamepads: RefCell<Option<gamepad::win32::Gamepads>>,
}

impl App {
    fn new() -> Self {
        Self {
            hwnd: Cell::new(HWND::default()),
            dpi: Cell::new(96),
            gfx: RefCell::new(None),
            surface: RefCell::new(None),
            icon: Cell::new(Default::default()),
            taskbar_created_msg: Cell::new(0),
            storage: RefCell::new(None),
            save_locked: Cell::new(false),
            library: RefCell::new(Library::default()),
            tab: Cell::new(Tab::Library),
            modal: RefCell::new(None),
            settings_form: RefCell::new(tbar::forms::SettingsForm::from_settings(&tbar::model::Settings::default())),
            focused: RefCell::new(None),
            hovered: RefCell::new(None),
            layout: RefCell::new(None),
            scroll: Cell::new(0.0),
            settings_scroll: Cell::new(0.0),
            modal_scroll: Cell::new(0.0),
            caret_on: Cell::new(true),
            save_msg: RefCell::new(None),
            save_msg_until_ms: Cell::new(0),
            cur_timer_ms: Cell::new(0),
            last_banner_secs: Cell::new(u64::MAX),
            icons_gpu: RefCell::new(HashMap::new()),
            session: RefCell::new(None),
            launching_in_flight: Cell::new(false),
            pending_focus_pid: Cell::new(None),
            pending_focus_until_ms: Cell::new(0),
            tray_ok: Cell::new(false),
            tray_retry_count: Cell::new(0),
            tray_retry_next_ms: Cell::new(0),
            auto_close: RefCell::new(AutoCloseTimer::new()),
            tools_manually_stopped: Cell::new(false),
            force_kill_cooldown_until_ms: Cell::new(0),
            ghelper: RefCell::new(tbar::ghelper::GHelperController::new()),
            bg_scan_tick: Cell::new(0),
            gamepads: RefCell::new(None),
        }
    }
}

/// Shared generation counter read by background auto-close threads so cancelling
/// or scheduling a new timer aborts an already-dispatched `exit_tools_now()`.
static AUTO_CLOSE_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Serializes Afterburner launch against background `exit_tools_now()` so generation check + kill are atomic.
static TOOLS_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

thread_local! {
    static APP: App = App::new();
}

// ---------------------------------------------------------------------------
// Public hooks for mod.rs
// ---------------------------------------------------------------------------

pub fn is_visible() -> bool {
    APP.with(|a| unsafe { IsWindowVisible(a.hwnd.get()).as_bool() })
}

pub fn any_pad_button_held() -> bool {
    APP.with(|a| {
        a.gamepads
            .borrow()
            .as_ref()
            .map(|g| g.confirm_or_back_held())
            .unwrap_or(false)
    })
}

/// Poll XInput controllers (called by the message loop every 20 ms).
pub fn poll_gamepads() {
    APP.with(|a| a.poll_gamepads());
    super::overlay::flush_pending_resume();
}

/// Called once per second from the message loop (even while T-BAR is hidden in the tray).
/// Auto-detects externally started library games every 5 s and drives G-Helper AC mode switching.
pub fn poll_background() {
    APP.with(|a| {
        let no_session = a.session.borrow().is_none();
        if no_session {
            let n = a.bg_scan_tick.get().wrapping_add(1);
            if n >= 5 {
                a.bg_scan_tick.set(0);
                auto_detect_running_game();
            } else {
                a.bg_scan_tick.set(n);
            }
        } else {
            a.bg_scan_tick.set(0);
        }
        a.tick_ghelper();
    });
}

pub struct OverlaySnapshot {
    pub games: Vec<Game>,
    pub clock_24h: bool,
    pub active_game_id: Option<String>,
    pub active_elapsed_secs: Option<u64>,
}

pub fn hwnd() -> HWND {
    APP.with(|a| a.hwnd.get())
}

pub fn data_dir() -> Option<PathBuf> {
    APP.with(|a| a.storage.borrow().as_ref().map(|s| s.dir().to_path_buf()))
}

pub fn with_gfx<R>(f: impl FnOnce(&Gfx) -> R) -> Option<R> {
    APP.with(|a| {
        let needs_create = a.gfx.try_borrow().ok()?.is_none();
        if needs_create {
            let created = Gfx::new().ok()?;
            *a.gfx.try_borrow_mut().ok()? = Some(created);
        }
        let gg = a.gfx.try_borrow().ok()?;
        gg.as_ref().map(f)
    })
}

pub fn trim_gpu() {
    APP.with(|a| {
        if !is_visible() {
            if let Ok(gg) = a.gfx.try_borrow() {
                if let Some(g) = gg.as_ref() {
                    g.trim();
                }
            }
        }
    });
}

pub fn icon_file_for(game: &Game) -> Option<PathBuf> {
    APP.with(|a| {
        let custom = game.logo_path.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(PathBuf::from);
        if let Some(lp) = custom {
            if lp.is_file() {
                return Some(lp);
            }
        }
        a.extract_or_cached(game)
    })
}

pub fn overlay_snapshot() -> OverlaySnapshot {
    APP.with(|a| {
        let (games, clock_24h) = {
            let lib = a.library.borrow();
            (lib.games.clone(), lib.settings.clock_24h)
        };
        let running = a.running_ids();
        let order = ui_logic::sort_games(&games, &|id| running.iter().any(|r| r == id));
        let sorted = order.into_iter().map(|i| games[i].clone()).collect();
        let (active_game_id, active_elapsed_secs) = match a.session.borrow().as_ref() {
            Some(s) => (Some(s.tracker.game_id.clone()), Some(s.tracker.elapsed_secs(session_clock::mono_now()))),
            None => (None, None),
        };
        OverlaySnapshot { games: sorted, clock_24h, active_game_id, active_elapsed_secs }
    })
}

pub fn active_suspend_target() -> Option<(u32, PathBuf)> {
    APP.with(|a| {
        let pid = a.session.borrow().as_ref().and_then(|s| {
            if s.tracker.handoff_pending() {
                None
            } else {
                Some(s.tracker.target_pid())
            }
        })?;
        let dir = a.storage.borrow().as_ref()?.dir().to_path_buf();
        Some((pid, dir))
    })
}

pub fn set_session_paused(paused: bool) {
    APP.with(|a| {
        let mono = session_clock::mono_now();
        if let Some(s) = a.session.borrow_mut().as_mut() {
            if paused {
                s.tracker.pause(mono);
            } else {
                s.tracker.resume(mono);
            }
        }
    });
}

/// Auto-detect an already-running library game when opening the overlay.
/// If matched, attaches to it and launches MSI Afterburner `-m` (if not already running).
pub fn has_active_session() -> bool {
    APP.with(|a| a.session.borrow().is_some())
}

pub fn set_tools_manually_stopped(stopped: bool) {
    APP.with(|a| a.tools_manually_stopped.set(stopped));
}

pub fn prune_missing_games() {
    APP.with(|a| {
        let _ = a.prune_missing_games();
    });
}

fn is_game_missing_on_disk(g: &Game) -> bool {
    let raw = g.exe_path.trim().trim_matches('"').trim();
    if raw.is_empty() {
        return true;
    }
    let p = Path::new(raw);
    // Only treat as uninstalled if its drive/volume root is mounted (avoids wiping games on unplugged drives).
    if let Some(std::path::Component::Prefix(prefix)) = p.components().next() {
        let root = PathBuf::from(prefix.as_os_str()).join("\\");
        if !root.exists() {
            return false;
        }
    }
    !p.is_file()
}

pub fn auto_detect_running_game() {
    APP.with(|a| {
        if a.session.borrow().is_some() {
            return;
        }
        // After Force Kill, skip auto-reattach briefly while the process tree exits.
        if session_clock::now_ms() < a.force_kill_cooldown_until_ms.get() {
            return;
        }
        let candidates: Vec<(Game, PathBuf)> = a
            .library
            .borrow()
            .games
            .iter()
            .filter_map(|g| launch_plan::target_exe_for_tracking(g).map(|tp| (g.clone(), tp)))
            .collect();
        let target_paths: Vec<PathBuf> = candidates.iter().map(|(_, tp)| tp.clone()).collect();
        let matched: Option<(Game, u32, Option<PathBuf>)> =
            process_mgr::win32::find_first_matching_pid(&target_paths).map(|(idx, pid)| {
                let g = candidates[idx].0.clone();
                let tracked = g.tracked_exe_path.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(PathBuf::from);
                (g, pid, tracked)
            });
        if let Some((game, pid, tracked_path)) = matched {
            session_clock::clear_last_session();
            {
                let mut ac = a.auto_close.borrow_mut();
                ac.cancel();
                AUTO_CLOSE_GEN.store(ac.generation(), std::sync::atomic::Ordering::SeqCst);
            }
            if !a.tools_manually_stopped.get() {
                let ab_path = a.library.borrow().settings.afterburner_path.clone();
                let _g = TOOLS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
                overlay_tools::win32::launch_afterburner_minimized(&ab_path);
            }
            let tracker = SessionTracker::new(&game.id, pid, tracked_path.is_some(), session_clock::mono_now());
            *a.session.borrow_mut() = Some(ActiveSession {
                tracker,
                name: game.name.clone(),
                tracked_path,
                playtime_added_secs: 0,
                last_disk_flush_ms: session_clock::now_ms(),
                last_handoff_scan_ms: 0,
            });
            {
                let mut lib = a.library.borrow_mut();
                if let Some(g) = lib.find_mut(&game.id) {
                    g.last_played = Some(session_clock::now_ms());
                }
            }
            a.save_library();
            a.update_timer();
            a.render();
        }
    });
}

/// Returns true if an executable path already matches any game (or tracked exe) in the library.
pub fn is_exe_in_library(exe_path: &str) -> bool {
    let needle = launch_plan::normalize_exe_path(exe_path);
    if needle.is_empty() {
        return false;
    }
    APP.with(|a| {
        let lib = a.library.borrow();
        lib.games.iter().any(|g| {
            launch_plan::normalize_exe_path(&g.exe_path) == needle
                || g.tracked_exe_path
                    .as_deref()
                    .map(|p| launch_plan::normalize_exe_path(p) == needle)
                    .unwrap_or(false)
        })
    })
}

/// Instantly add an untracked running game to `games.json`, cache its icon,
/// and attach a live session to its PID so playtime tracking and Force Kill work immediately.
pub fn add_and_attach_running_game(pid: u32, exe_path: &str, name: &str) -> Option<String> {
    APP.with(|a| {
        if a.session.borrow().is_some() {
            return None;
        }
        let mut game = Game::new(name.trim(), exe_path.trim());
        game.last_played = Some(session_clock::now_ms());
        let game_id = game.id.clone();

        // Warm icon cache right away so both launcher and Game Bar show the real icon.
        let _ = a.extract_or_cached(&game);

        {
            let mut lib = a.library.borrow_mut();
            lib.upsert(game.clone());
        }
        a.save_library();

        session_clock::clear_last_session();
        {
            let mut ac = a.auto_close.borrow_mut();
            ac.cancel();
            AUTO_CLOSE_GEN.store(ac.generation(), std::sync::atomic::Ordering::SeqCst);
        }
        if !a.tools_manually_stopped.get() {
            let ab_path = a.library.borrow().settings.afterburner_path.clone();
            let _g = TOOLS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            overlay_tools::win32::launch_afterburner_minimized(&ab_path);
        }
        let tracker = SessionTracker::new(&game_id, pid, false, session_clock::mono_now());
        *a.session.borrow_mut() = Some(ActiveSession {
            tracker,
            name: game.name,
            tracked_path: None,
            playtime_added_secs: 0,
            last_disk_flush_ms: session_clock::now_ms(),
            last_handoff_scan_ms: 0,
        });
        a.update_timer();
        a.render();
        Some(game_id)
    })
}

pub fn launch_from_overlay(game_id: &str) {
    APP.with(|a| {
        let game = a.library.borrow().games.iter().find(|g| g.id == game_id).cloned();
        if let Some(g) = game {
            a.perform_launch(g);
        }
    });
}

pub fn force_kill_from_overlay() -> bool {
    APP.with(|a| a.force_kill_current())
}

pub fn settings_tool_paths() -> (String, String) {
    APP.with(|a| {
        let lib = a.library.borrow();
        (lib.settings.afterburner_path.clone(), lib.settings.rtss_path.clone())
    })
}

pub fn cancel_auto_close_from_overlay() {
    APP.with(|a| {
        let mut ac = a.auto_close.borrow_mut();
        ac.cancel();
        AUTO_CLOSE_GEN.store(ac.generation(), std::sync::atomic::Ordering::SeqCst);
        drop(ac);
        a.update_timer();
    });
}

pub fn reset_gpu_from_overlay() {
    APP.with(|a| a.reset_gpu());
}

pub fn create(minimized: bool, storage: tbar::storage::Storage, lib: Library, save_locked: bool) -> Result<HWND> {
    unsafe {
        let hinst = GetModuleHandleW(None)?;
        let sm_cx = GetSystemMetrics(SM_CXSMICON).max(16) as u32;
        let icon_big = make_icon(32);
        let icon_small = make_icon(sm_cx);

        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hIcon: icon_big,
            hIconSm: icon_small,
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let dpi = GetDpiForSystem().max(96);
        let scale = dpi as f32 / 96.0;
        let (wpx, hpx) = ((DEFAULT_W * scale) as i32, (DEFAULT_H * scale) as i32);
        let mut wa = RECT::default();
        let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&mut wa as *mut RECT as *mut c_void), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
        let x = wa.left + ((wa.right - wa.left) - wpx) / 2;
        let y = wa.top + ((wa.bottom - wa.top) - hpx) / 2;

        let hwnd = CreateWindowExW(WS_EX_WINDOWEDGE, CLASS_NAME, w!("T-BAR"), WS_OVERLAPPEDWINDOW, x, y, wpx, hpx, None, None, Some(hinst.into()), None)?;

        let dark: i32 = 1;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const i32 as *const c_void, 4);
        let caption: u32 = 0x0010_0f0b; // dark navy
        let _ = DwmSetWindowAttribute(hwnd, DWMWINDOWATTRIBUTE(35), &caption as *const u32 as *const c_void, 4);

        let tb_msg = RegisterWindowMessageW(w!("TaskbarCreated"));
        // T-BAR runs elevated (`requireAdministrator`); allow medium-integrity Explorer / second
        // instances to deliver `TaskbarCreated` and `WM_TBAR_SHOW` through UIPI.
        if tb_msg != 0 {
            let _ = ChangeWindowMessageFilterEx(hwnd, tb_msg, MSGFLT_ALLOW, None);
        }
        let _ = ChangeWindowMessageFilterEx(hwnd, WM_TBAR_SHOW, MSGFLT_ALLOW, None);

        let settings_form = tbar::forms::SettingsForm::from_settings(&lib.settings);
        APP.with(|a| {
            a.hwnd.set(hwnd);
            a.dpi.set(GetDpiForWindow(hwnd).max(96));
            a.icon.set(icon_small);
            a.taskbar_created_msg.set(tb_msg);
            if let Some(saved) = tbar::ghelper::load_saved_mode(storage.dir()) {
                a.ghelper.borrow_mut().restore_pending(saved);
            } else if storage.dir().join(tbar::ghelper::SAVED_MODE_FILE).exists() {
                tbar::ghelper::clear_saved_mode(storage.dir());
            }
            *a.storage.borrow_mut() = Some(storage);
            *a.library.borrow_mut() = lib;
            a.save_locked.set(save_locked);
            *a.settings_form.borrow_mut() = settings_form;
            *a.gamepads.borrow_mut() = gamepad::win32::Gamepads::load();
            let first_focus = initial_library_focus(a);
            *a.focused.borrow_mut() = Some(first_focus);
        });
        let added = tray::add(hwnd, WM_TRAYICON, icon_small);
        APP.with(|a| {
            a.tray_ok.set(added);
            if !added {
                a.tray_retry_count.set(0);
                a.tray_retry_next_ms.set(session_clock::now_ms() + 1000);
                a.update_timer();
            }
        });

        if !minimized {
            APP.with(|a| a.show());
        }
        Ok(hwnd)
    }
}

fn initial_library_focus(_a: &App) -> Hit {
    // Focus first card's Launch after build_layout runs; start with AddGame and adjust on show.
    Hit::AddGame
}

fn report_error(msg: &str) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static IN_ERROR_DIALOG: AtomicBool = AtomicBool::new(false);
    if IN_ERROR_DIALOG.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err() {
        return;
    }
    unsafe {
        MessageBoxW(None, &windows::core::HSTRING::from(msg), w!("T-BAR"), MB_OK | MB_ICONERROR);
    }
    IN_ERROR_DIALOG.store(false, Ordering::SeqCst);
}

fn clipboard_text(hwnd: HWND) -> Option<String> {
    unsafe {
        OpenClipboard(Some(hwnd)).ok()?;
        let out = (|| {
            let h = GetClipboardData(13).ok()?; // 13 = CF_UNICODETEXT
            let g = HGLOBAL(h.0);
            let ptr = GlobalLock(g) as *const u16;
            if ptr.is_null() {
                return None;
            }
            let max_u16 = (windows::Win32::System::Memory::GlobalSize(g) / 2).min(65536);
            let mut len = 0usize;
            while len < max_u16 && *ptr.add(len) != 0 {
                len += 1;
            }
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
            let _ = GlobalUnlock(g);
            Some(s)
        })();
        let _ = CloseClipboard();
        out
    }
}

fn current_clock_strings(clock_24h: bool) -> String {
    let st = unsafe { GetLocalTime() };
    ui_logic::format_clock(st.wHour as u32, st.wMinute as u32, clock_24h)
}

pub(super) fn icon_source_key(g: &Game) -> String {
    if let Some(lp) = g.logo_path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        format!("L:{lp}")
    } else {
        format!("E:{}:{}", g.id, g.exe_path)
    }
}

// ---------------------------------------------------------------------------
// App methods
// ---------------------------------------------------------------------------

impl App {
    /// Remove library entries (history + cached icon) whose executable no longer exists on disk.
    /// Called only when opening the Main Launcher or Game Bar.
    fn prune_missing_games(&self) -> bool {
        let active_id = self.session.borrow().as_ref().map(|s| s.tracker.game_id.clone());
        let removed_ids: Vec<String> = {
            let mut lib = self.library.borrow_mut();
            let gone: Vec<String> = lib
                .games
                .iter()
                .filter(|g| active_id.as_deref() != Some(g.id.as_str()) && is_game_missing_on_disk(g))
                .map(|g| g.id.clone())
                .collect();
            for id in &gone {
                lib.remove(id);
            }
            gone
        };
        if removed_ids.is_empty() {
            return false;
        }
        if let Some(s) = self.storage.borrow().as_ref() {
            for id in &removed_ids {
                s.remove_cached_icon(id);
            }
        }
        {
            let mut gpu = self.icons_gpu.borrow_mut();
            for id in &removed_ids {
                gpu.remove(id);
            }
        }
        if let Some(ls) = session_clock::last_session() {
            if removed_ids.iter().any(|id| id == &ls.game_id) {
                session_clock::clear_last_session();
            }
        }
        let clear_focus = self
            .focused
            .borrow()
            .as_ref()
            .map(|h| match h {
                Hit::CardLaunch(id) | Hit::CardEdit(id) | Hit::CardRemove(id) => {
                    removed_ids.iter().any(|r| r == id)
                }
                _ => false,
            })
            .unwrap_or(false);
        if clear_focus {
            *self.focused.borrow_mut() = None;
        }
        self.save_library();
        true
    }

    fn tick_ghelper(&self) {
        let game_running = self.session.borrow().is_some();
        let busy = self.ghelper.borrow().is_busy();
        if !game_running && !busy {
            return;
        }
        let now_ms = session_clock::mono_now().as_millis() as u64;
        let on_ac = ghelper_win::is_on_ac().unwrap_or(false);
        // Delete the persisted file once G-Helper's config.json leaves Turbo after AC has settled.
        if !game_running && self.ghelper.borrow().verifying_restore_mode().is_some() {
            let cur = if self.ghelper.borrow().should_check_restore(now_ms, on_ac).is_some() {
                ghelper_win::read_current_mode()
            } else {
                None
            };
            if self.ghelper.borrow_mut().try_confirm_restore(now_ms, on_ac, cur) {
                if let Some(s) = self.storage.borrow().as_ref() {
                    tbar::ghelper::clear_saved_mode(s.dir());
                }
                return;
            }
        }
        let cpu_temp = if self.ghelper.borrow().needs_temp(now_ms, on_ac) {
            ghelper_win::read_cpu_temp_c()
        } else {
            None
        };
        let action = self.ghelper.borrow_mut().tick(now_ms, game_running, on_ac, cpu_temp);
        match action {
            tbar::ghelper::GHelperAction::None => {}
            tbar::ghelper::GHelperAction::SaveAndSwitchTurbo => {
                let persisted = self.storage.borrow().as_ref().and_then(|s| tbar::ghelper::load_saved_mode(s.dir()));
                if let Some(existing) = persisted {
                    // Never overwrite a pending persisted mode (especially not with Turbo).
                    self.ghelper.borrow_mut().record_saved_mode(existing);
                    ghelper_win::send_mode_hotkey_async(tbar::ghelper::GHelperMode::Turbo);
                } else if let Some(mode) = ghelper_win::read_current_mode() {
                    if mode != tbar::ghelper::GHelperMode::Turbo {
                        if let Some(s) = self.storage.borrow().as_ref() {
                            let _ = tbar::ghelper::save_saved_mode(s.dir(), mode);
                        }
                        self.ghelper.borrow_mut().record_saved_mode(mode);
                        ghelper_win::send_mode_hotkey_async(tbar::ghelper::GHelperMode::Turbo);
                    } else {
                        self.ghelper.borrow_mut().record_saved_mode(mode);
                    }
                }
            }
            tbar::ghelper::GHelperAction::SwitchTurbo => {
                ghelper_win::send_mode_hotkey_async(tbar::ghelper::GHelperMode::Turbo);
            }
            tbar::ghelper::GHelperAction::Restore(mode) => {
                // Keep ghelper_restore.json on disk until config.json confirms the restored mode.
                if mode != tbar::ghelper::GHelperMode::Turbo {
                    ghelper_win::send_mode_hotkey_async(mode);
                }
            }
            tbar::ghelper::GHelperAction::RestoreAbandoned => {
                // Stop retrying for this session, but keep ghelper_restore.json so next launch retries.
            }
        }
    }

    fn show(&self) {
        let hwnd = self.hwnd.get();
        let _ = self.prune_missing_games();
        auto_detect_running_game();
        self.tick_ghelper();
        self.ensure_default_focus();
        unsafe {
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            } else {
                let _ = ShowWindow(hwnd, SW_SHOW);
            }
            let _ = SetForegroundWindow(hwnd);
        }
        self.update_timer();
        self.render();
    }

    fn hide(&self) {
        self.modal.borrow_mut().take();
        unsafe {
            let _ = ShowWindow(self.hwnd.get(), SW_HIDE);
        }
        // Keep the 200 ms background timer alive when a game session or 60 s Afterburner/RTSS
        // auto-close countdown is active; otherwise stop it for near-0% idle CPU.
        self.update_timer();
        // Release GPU icon bitmaps and swap chain while hidden (RAM discipline).
        self.icons_gpu.borrow_mut().clear();
        *self.surface.borrow_mut() = None;
        if let Some(g) = self.gfx.borrow().as_ref() {
            g.trim();
        }
    }

    fn ensure_default_focus(&self) {
        let cur_valid = self.focused.borrow().is_some();
        if !cur_valid {
            let fallback = if self.tab.get() == Tab::Library { self.first_card_focus().unwrap_or(Hit::AddGame) } else { Hit::Set(SettingsControl::AutoStart) };
            *self.focused.borrow_mut() = Some(fallback);
        }
    }

    fn first_card_focus(&self) -> Option<Hit> {
        let lib = self.library.borrow();
        let first_id = sorted_games_list(&lib, self.running_ids()) .into_iter().next().map(|g| g.id);
        first_id.map(Hit::CardLaunch)
    }

    fn running_ids(&self) -> Vec<String> {
        self.session.borrow().as_ref().map(|s| vec![s.tracker.game_id.clone()]).unwrap_or_default()
    }

    fn is_running_id(&self, id: &str) -> bool {
        self.session.borrow().as_ref().map(|s| s.tracker.game_id == id).unwrap_or(false)
    }

    fn ensure_gpu(&self) -> Result<()> {
        let needs_gfx = match self.gfx.try_borrow() {
            Ok(g) => g.is_none(),
            Err(_) => return Ok(()),
        };
        if needs_gfx {
            let created = Gfx::new()?;
            if let Ok(mut gm) = self.gfx.try_borrow_mut() {
                *gm = Some(created);
            }
        }
        let needs_surf = match self.surface.try_borrow() {
            Ok(s) => s.is_none(),
            Err(_) => return Ok(()),
        };
        if needs_surf {
            let hwnd = self.hwnd.get();
            let mut rc = RECT::default();
            unsafe { GetClientRect(hwnd, &mut rc)? };
            let Ok(gw) = self.gfx.try_borrow() else { return Ok(()) };
            let Some(gfx) = gw.as_ref() else { return Ok(()) };
            let surf = Surface::new(gfx, hwnd, (rc.right - rc.left).max(1) as u32, (rc.bottom - rc.top).max(1) as u32, self.dpi.get())?;
            drop(gw);
            if let Ok(mut sm) = self.surface.try_borrow_mut() {
                *sm = Some(surf);
            }
        }
        Ok(())
    }

    fn reset_gpu(&self) {
        if let Ok(mut s) = self.surface.try_borrow_mut() {
            *s = None;
        }
        if let Ok(mut g) = self.gfx.try_borrow_mut() {
            *g = None;
        }
        if let Ok(mut icons) = self.icons_gpu.try_borrow_mut() {
            icons.clear();
        }
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd.get()), None, false);
        }
    }

    fn client_size_dips(&self) -> (f32, f32) {
        let mut rc = RECT::default();
        unsafe { let _ = GetClientRect(self.hwnd.get(), &mut rc); }
        let k = 96.0 / self.dpi.get().max(96) as f32;
        ((rc.right - rc.left) as f32 * k, (rc.bottom - rc.top) as f32 * k)
    }

    fn make_view_data(&self) -> ViewData {
        let tab = self.tab.get();
        let lib_games = self.library.borrow().games.clone();
        let running_set = self.running_ids();
        let order = ui_logic::sort_games(&lib_games, &|id| running_set.iter().any(|r| r == id));
        let cards: Vec<ViewCard> = order.into_iter().map(|i| ViewCard { running: running_set.contains(&lib_games[i].id), game: lib_games[i].clone() }).collect();

        let banner = self.session.borrow().as_ref().map(|s| {
            let secs = s.tracker.elapsed_secs(session_clock::mono_now());

            ViewBanner {
                game_name: format!("Now Playing: {}", s.name),
                detail: format!("Session {}", ui_logic::format_session(secs)),
            }
        });
        // Add handoff status detail if waiting for the real game exe.
        let banner = banner.map(|mut b| {
            if self.session.borrow().as_ref().map(|s| s.tracker.handoff_pending()).unwrap_or(false) {
                b.detail = format!("Waiting for game .exe ({})", ui_logic::format_session(self.session.borrow().as_ref().map(|s| s.tracker.elapsed_secs(session_clock::mono_now())).unwrap_or(0)));
            }
            b
        });

        let clock_24h = if tab == Tab::Settings { self.settings_form.borrow().clock_24h } else { self.library.borrow().settings.clock_24h };
        let modal = self.modal.borrow().clone();
        let focused = if let Some(m) = &modal {
            match m {
                ModalKind::Game(f) => Some(Hit::Modal(f.focus)),
                ModalKind::ConfirmRemove { focus, .. } => {
                    if *focus == 1 {
                        Some(Hit::ConfirmOk)
                    } else {
                        Some(Hit::ConfirmCancel)
                    }
                }
            }
        } else {
            self.focused.borrow().clone()
        };

        ViewData {
            tab,
            cards,
            banner,
            settings: self.settings_form.borrow().clone(),
            modal,
            focused,
            hovered: self.hovered.borrow().clone(),
            scroll: self.scroll.get(),
            settings_scroll: self.settings_scroll.get(),
            modal_scroll: self.modal_scroll.get(),
            save_msg: self.save_msg.borrow().clone(),
            clock_preview: current_clock_strings(clock_24h),
            caret_on: self.caret_on.get(),
        }
    }

    fn render(&self) {
        if !unsafe { IsWindowVisible(self.hwnd.get()).as_bool() } {
            return;
        }
        if self.ensure_gpu().is_err() {
            return;
        }
        let data = self.make_view_data();
        let (cw, ch) = self.client_size_dips();
        let mut layout = launcher_view::build_layout(cw, ch, &data);

        // Compute icons for visible cards before beginning draw (icon decode uses WIC, upload via Surface).
        let mut icon_map: HashMap<String, ID2D1Bitmap> = HashMap::new();
        {
            let Ok(mut sg) = self.surface.try_borrow_mut() else { return };
            let Some(surf) = sg.as_mut() else { return };
            for cb in &layout.cards {
                if cb.rect[3] < layout.grid_clip[1] || cb.rect[1] > layout.grid_clip[3] {
                    continue;
                }
                if let Some(vc) = data.cards.iter().find(|vc| vc.game.id == cb.game_id) {
                    if let Some(bmp) = self.icon_bitmap_for(surf, &vc.game) {
                        icon_map.insert(cb.game_id.clone(), bmp);
                    }
                }
            }
        }

        let draw_res = {
            let Ok(mut sg) = self.surface.try_borrow_mut() else { return };
            let Ok(gg) = self.gfx.try_borrow() else { return };
            let (Some(surf), Some(gfx)) = (sg.as_mut(), gg.as_ref()) else { return };
            let res = (|| {
                surf.begin()?;
                launcher_view::draw(surf, &gfx.dw, &gfx.fonts, &data, &|id: &str| icon_map.get(id).cloned(), &mut layout);
                surf.end_and_present().map(|_| ())
            })();
            res
        };
        if draw_res.is_err() {
            self.reset_gpu();
            return;
        }
        // Rebuild with the exact clamped layout and store it for input hit-testing.
        if let Ok(mut lb) = self.layout.try_borrow_mut() {
            *lb = Some(layout);
        }
        self.save_last_banner_seconds();
    }

    fn save_last_banner_seconds(&self) {
        if let Some(s) = self.session.borrow().as_ref() {
            self.last_banner_secs.set(s.tracker.elapsed_secs(session_clock::mono_now()));
        }
    }

    fn icon_bitmap_for(&self, surf: &Surface, game: &Game) -> Option<ID2D1Bitmap> {
        let key = icon_source_key(game);
        {
            if let Some((cached_key, bmp)) = self.icons_gpu.borrow().get(&game.id) {
                if *cached_key == key {
                    return bmp.clone();
                }
            }
        }
        let custom_logo = game.logo_path.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(PathBuf::from);
        let image_file: Option<PathBuf> = if let Some(lp) = custom_logo {
            if lp.is_file() {
                Some(lp)
            } else {
                self.extract_or_cached(game)
            }
        } else {
            self.extract_or_cached(game)
        };
        let bmp = image_file.and_then(|p| {
            wic::decode_circle_pbgra(&p, 128).ok().and_then(|pbgra| surf.create_pm_bitmap(&pbgra, 128, 128).ok())
        });
        self.icons_gpu.borrow_mut().insert(game.id.clone(), (key, bmp.clone()));
        bmp
    }

    fn extract_or_cached(&self, game: &Game) -> Option<PathBuf> {
        let exe = game.exe_path.trim();
        if exe.is_empty() {
            return None;
        }
        let sp = self.storage.borrow().as_ref()?.clone();
        sp.ensure_cached_icon(&game.id, Path::new(exe), |exe_path| icons::extract_png(exe_path).map(|(png, _)| png)).ok()
    }

    // ---- Layout / focus helpers ----------------------------------------------

    fn focus_list(&self) -> Vec<(Hit, [f32; 4])> {
        self.layout.borrow().as_ref().map(|l| l.focus_list.iter().map(|(h, r)| (h.clone(), *r)).collect()).unwrap_or_default()
    }

    fn reveal_focused(&self) {
        let cur_focus = self.focused.borrow().clone();
        let mut next_scroll = None;
        let mut next_settings_scroll = None;
        let mut next_modal_scroll = None;
        {
            let lb = self.layout.borrow();
            let Some(l) = lb.as_ref() else { return };
            if self.modal.borrow().is_some() {
                if let Some(Hit::Modal(mc)) = &cur_focus {
                    if let Some(r) = l.rect_of(&Hit::Modal(*mc)) {
                        let s = self.modal_scroll.get();
                        next_modal_scroll = Some(ui_logic::reveal_screen_scroll(s, l.modal_clip[1], l.modal_view_h, r[1] - 20.0, r[3], l.modal_content_h));
                    }
                }
            } else if self.tab.get() == Tab::Library {
                if let Some(Hit::CardLaunch(id)) | Some(Hit::CardEdit(id)) | Some(Hit::CardRemove(id)) = &cur_focus {
                    if let Some(cb) = l.cards.iter().find(|c| &c.game_id == id) {
                        let s = self.scroll.get();
                        next_scroll = Some(ui_logic::reveal_screen_scroll(s, l.grid_clip[1], l.grid_view_h, cb.rect[1], cb.rect[3], l.grid_content_h));
                    }
                }
            } else if let Some(Hit::Set(c)) = &cur_focus {
                let s = self.settings_scroll.get();
                if let Some(row) = l.settings_rows.iter().find(|r| r.ctrl == *c) {
                    next_settings_scroll = Some(ui_logic::reveal_screen_scroll(s, l.settings_clip[1], l.settings_view_h, row.label_rect[1].min(row.rect[1]), row.rect[3], l.settings_content_h));
                }
            }
        }
        if let Some(s) = next_scroll {
            self.scroll.set(s);
        }
        if let Some(s) = next_settings_scroll {
            self.settings_scroll.set(s);
        }
        if let Some(s) = next_modal_scroll {
            self.modal_scroll.set(s);
        }
    }

    fn move_focus(&self, dir: ui_logic::Dir4) {
        let is_confirm = self.modal.borrow().as_ref().map(|m| matches!(m, ModalKind::ConfirmRemove { .. })).unwrap_or(false);
        if is_confirm {
            // Confirmation cards: Up/Down ONLY (ignore Left/Right).
            if matches!(dir, ui_logic::Dir4::Up | ui_logic::Dir4::Down) {
                self.modal.borrow_mut().as_mut().map(|m| m.step(matches!(dir, ui_logic::Dir4::Down)));
                self.render();
            }
            return;
        }

        let fl = self.focus_list();
        if fl.is_empty() {
            return;
        }
        let cur = self.focused.borrow().clone().filter(|h| fl.iter().any(|(fh, _)| fh == h)).or_else(|| fl.first().map(|(h, _)| h.clone()));
        let Some(cur_hit) = cur else { return };

        // In text fields (modal or settings paths), Left/Right moves text cursor.
        let is_text_focus = match &cur_hit {
            Hit::Modal(mc) => self.modal.borrow().as_ref().and_then(|m| m.game_form()).map(|f| f.focus == *mc && mc.is_text()).unwrap_or(false),
            Hit::Set(sc) => matches!(sc, SettingsControl::Afterburner | SettingsControl::Rtss) && *sc == self.settings_form.borrow().focus,
            _ => false,
        };

        let origin = fl.iter().find(|(h, _)| *h == cur_hit).map(|(_, r)| *r).unwrap_or([0.0; 4]);
        let mut others_hits = Vec::new();
        let mut others_rects = Vec::new();
        for (h, r) in &fl {
            if *h != cur_hit {
                others_hits.push(h.clone());
                others_rects.push(*r);
            }
        }

        if is_text_focus && matches!(dir, ui_logic::Dir4::Left | ui_logic::Dir4::Right) {
            match &cur_hit {
                Hit::Modal(mc) => {
                    if let Some(f) = self.modal.borrow_mut().as_mut().and_then(|m| m.game_form_mut()) {
                        if let Some(tf) = f.field_mut(*mc) {
                            if dir == ui_logic::Dir4::Left { tf.move_left() } else { tf.move_right() }
                        }
                    }
                }
                Hit::Set(sc) => {
                    if let Some(tf) = self.settings_form.borrow_mut().field_mut(*sc) {
                        if dir == ui_logic::Dir4::Left { tf.move_left() } else { tf.move_right() }
                    }
                }
                _ => {}
            }
            self.caret_on.set(true);
            self.render();
            return;
        }

        // In a modal, Up/Down moves linearly through form order (simple & predictable).
        if self.modal.borrow().as_ref().map(|m| m.is_game_form()).unwrap_or(false) && matches!(dir, ui_logic::Dir4::Up | ui_logic::Dir4::Down) {
            self.step_modal_focus(matches!(dir, ui_logic::Dir4::Down));
            return;
        }

        let next = ui_logic::best_in_direction(origin, &others_rects, dir).map(|idx| others_hits[idx].clone());
        if let Some(n) = next {
            self.apply_focus_target(n);
        }
    }

    fn apply_focus_target(&self, target: Hit) {
        match &target {
            Hit::Modal(mc) => {
                if let Some(f) = self.modal.borrow_mut().as_mut().and_then(|m| m.game_form_mut()) {
                    f.focus_control(*mc);
                }
            }
            Hit::Set(sc) => {
                if self.settings_form.borrow().focus != *sc {
                    self.settings_form.borrow_mut().focus = *sc;
                    self.focus_blur_settings_except(*sc);
                }
            }
            _ => {}
        }
        *self.focused.borrow_mut() = Some(target);
        self.reveal_focused();
        self.update_timer();
        self.render();
    }

    fn focus_blur_settings_except(&self, keep: SettingsControl) {
        let mut sf = self.settings_form.borrow_mut();
        if keep != SettingsControl::Afterburner {
            sf.afterburner.blur();
        }
        if keep != SettingsControl::Rtss {
            sf.rtss.blur();
        }
    }

    fn step_modal_focus(&self, forward: bool) {
        let mut chosen = None;
        if let Some(f) = self.modal.borrow_mut().as_mut().and_then(|m| m.game_form_mut()) {
            let next = f.focus.step(forward);
            f.focus_control(next);
            chosen = Some(Hit::Modal(next));
        }
        if let Some(h) = chosen {
            *self.focused.borrow_mut() = Some(h);
        }
        self.reveal_focused();
        self.update_timer();
        self.render();
    }

    fn cycle_tab_focus(&self, forward: bool) {
        let fl = self.focus_list();
        if fl.is_empty() {
            return;
        }
        let cur = self.focused.borrow().clone();
        let idx = cur.and_then(|c| fl.iter().position(|(h, _)| *h == c)).unwrap_or(0);
        let next = if forward { (idx + 1) % fl.len() } else { (idx + fl.len() - 1) % fl.len() };
        self.apply_focus_target(fl[next].0.clone());
    }

    fn switch_tab(&self, tab: Tab) {
        if self.modal.borrow().is_some() {
            return;
        }
        self.tab.set(tab);
        if tab == Tab::Settings {
            // Preserve unsaved edits (including Browse picks) if the form is dirty.
            if !self.settings_form.borrow().dirty {
                let s = self.library.borrow().settings.clone();
                *self.settings_form.borrow_mut() = tbar::forms::SettingsForm::from_settings(&s);
            }
            self.save_msg.borrow_mut().take();
        } else {
            self.settings_form.borrow_mut().afterburner.blur();
            self.settings_form.borrow_mut().rtss.blur();
        }
        self.focused.borrow_mut().take();
        self.ensure_default_focus();
        self.update_timer();
        self.render();
    }

    // ---- Modal open / close / save --------------------------------------------

    fn open_add_modal(&self) {
        let mut f = tbar::forms::GameForm::for_add();
        f.focus_control(ModalControl::Name);
        *self.modal.borrow_mut() = Some(ModalKind::Game(f));
        self.modal_scroll.set(0.0);
        self.caret_on.set(true);
        *self.focused.borrow_mut() = Some(Hit::Modal(ModalControl::Name));
        self.update_timer();
        self.render();
    }

    fn open_edit_modal(&self, game_id: &str) {
        let g = { self.library.borrow().games.iter().find(|g| g.id == game_id).cloned() };
        if let Some(g) = g {
            let mut f = tbar::forms::GameForm::for_edit(&g);
            f.focus_control(ModalControl::Name);
            *self.modal.borrow_mut() = Some(ModalKind::Game(f));
            self.modal_scroll.set(0.0);
            self.caret_on.set(true);
            *self.focused.borrow_mut() = Some(Hit::Modal(ModalControl::Name));
            self.update_timer();
            self.render();
        }
    }

    fn close_modal(&self) {
        if self.modal.borrow_mut().take().is_some() {
            self.caret_on.set(true);
            self.update_timer();
            self.render();
        }
    }

    fn modal_focused_control(&self) -> Option<ModalControl> {
        self.modal.borrow().as_ref().and_then(|m| m.game_form()).map(|f| f.focus)
    }

    fn activate_modal_browse(&self, kind: BrowseKind, current: &str) -> Option<String> {
        let hwnd = self.hwnd.get();
        // Un-focus text field highlight while dialog runs (COM dialog runs modal loop).
        self.render();
        let res = match kind {
            BrowseKind::Exe => pickers::pick_exe(hwnd, "Choose Game Executable (.exe)", current),
            BrowseKind::Logo => pickers::pick_logo(hwnd, current),
            BrowseKind::Ab => pickers::pick_exe(hwnd, "Choose MSI Afterburner (.exe)", current),
            BrowseKind::Rtss => pickers::pick_exe(hwnd, "Choose RTSS (.exe)", current),
        };
        unsafe { let _ = SetForegroundWindow(self.hwnd.get()); };
        let _ = unsafe { SetFocus(Some(self.hwnd.get())) };
        res
    }

    fn do_browse_modal(&self, mc: ModalControl) {
        let current = self.modal.borrow().as_ref().and_then(|m| m.game_form()).map(|f| match mc {
            ModalControl::Exe => f.exe_path.text.clone(),
            ModalControl::Logo => f.logo_path.text.clone(),
            _ => f.tracked_exe_path.text.clone(),
        }).unwrap_or_default();
        match mc {
            ModalControl::Exe => {
                if let Some(p) = self.activate_modal_browse(BrowseKind::Exe, &current) {
                    if let Some(f) = self.modal.borrow_mut().as_mut().and_then(|m| m.game_form_mut()) {
                        f.exe_path = TextField::new(p.clone(), Filter::Text);
                        if f.name.text.trim().is_empty() {
                            let stem = Path::new(&p).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                            f.name = TextField::new(pretty_name(&stem), Filter::Text);
                        }
                        f.error = None;
                    }
                }
            }
            ModalControl::Logo => {
                if let Some(p) = self.activate_modal_browse(BrowseKind::Logo, &current) {
                    if let Some(f) = self.modal.borrow_mut().as_mut().and_then(|m| m.game_form_mut()) {
                        f.logo_path = TextField::new(p, Filter::Text);
                    }
                }
            }
            ModalControl::TrackedBrowse => {
                if let Some(p) = self.activate_modal_browse(BrowseKind::Exe, &current) {
                    if let Some(f) = self.modal.borrow_mut().as_mut().and_then(|m| m.game_form_mut()) {
                        f.tracked_exe_path = TextField::new(p, Filter::Text);
                    }
                }
            }
            _ => {}
        }
        self.render();
    }

    fn do_save_modal(&self) {
        let form_clone = { self.modal.borrow().as_ref().and_then(|m| m.game_form()).cloned() };
        let Some(mut f) = form_clone else { return };
        if let Err(msg) = f.validate() {
            f.error = Some(msg);
            *self.modal.borrow_mut() = Some(ModalKind::Game(f));
            self.render();
            return;
        }
        if self.save_locked.get() {
            report_error("Your games.json could not be read earlier, so T-BAR has not saved anything (to protect your existing file).\n\nPlease see the startup message for how to fix it.");
            return;
        }

        // In-memory library holds live session playtime (updated every second by the session ticker).
        let cur_lib = self.library.borrow().clone();

        let built: std::result::Result<Game, String> = match &f.id {
            None => {
                let mut base = Game::new(f.name.text.trim(), f.exe_path.text.trim());
                if let Some(pid) = &f.pending_id {
                    base.id = pid.clone();
                }
                f.apply_to(&base, None)
            }
            Some(id) => {
                let base = cur_lib.games.iter().find(|g| &g.id == id).cloned();
                match base {
                    None => Err("This game is no longer in the library.".to_string()),
                    Some(b) => {
                        let latest = cur_lib.games.iter().find(|g| &g.id == id);
                        f.apply_to(&b, latest)
                    }
                }
            }
        };

        match built {
            Ok(saved) => {
                let old_exe = cur_lib.games.iter().find(|g| g.id == saved.id).map(|g| g.exe_path.clone());
                let mut candidate = cur_lib.clone();
                candidate.upsert(saved.clone());
                let save_res = {
                    let sb = self.storage.borrow();
                    match sb.as_ref() {
                        Some(s) => s.save(&candidate).map_err(|e| e.to_string()),
                        None => Err("Storage is not initialized.".to_string()),
                    }
                };
                match save_res {
                    Ok(()) => {
                        *self.library.borrow_mut() = candidate;
                        if old_exe.as_deref() != Some(saved.exe_path.as_str()) {
                            if let Some(s) = self.storage.borrow().as_ref() {
                                s.remove_cached_icon(&saved.id);
                            }
                        }
                        self.icons_gpu.borrow_mut().remove(&saved.id);
                        self.modal.borrow_mut().take();
                        self.modal_scroll.set(0.0);
                        self.tab.set(Tab::Library);
                        if f.id.is_none() {
                            self.scroll.set(0.0);
                        }
                        self.focused.borrow_mut().replace(Hit::CardLaunch(saved.id.clone()));
                        self.reveal_focused();
                        self.update_timer();
                        self.render();
                    }
                    Err(e) => {
                        // Preserve generated ID in pending_id (leaving f.id = None) so retry works as a new game.
                        if f.id.is_none() {
                            f.pending_id = Some(saved.id.clone());
                            *self.modal.borrow_mut() = Some(ModalKind::Game(f));
                        }
                        report_error(&format!("Could not save your game to games.json.\n\n{e}"));
                    }
                }
            }
            Err(e) => {
                f.error = Some(e);
                *self.modal.borrow_mut() = Some(ModalKind::Game(f));
                self.render();
            }
        }
    }

    fn confirm_remove(&self, id: &str) {
        let name = self.library.borrow().games.iter().find(|g| g.id == id).map(|g| g.name.clone()).unwrap_or_else(|| "this game".into());
        *self.modal.borrow_mut() = Some(ModalKind::confirm_remove(id.to_string(), name));
        *self.focused.borrow_mut() = Some(Hit::ConfirmCancel);
        self.update_timer();
        self.render();
    }

    fn execute_confirmed_remove(&self, id: &str) {
        if self.save_locked.get() {
            report_error("Your games.json could not be read earlier, so T-BAR has not removed anything (to protect your existing file).");
            return;
        }
        // Finalize active session playtime before removing the game.
        if self.is_running_id(id) {
            self.stop_session_internal(false);
        }
        let mut candidate = self.library.borrow().clone();
        candidate.remove(id);
        let save_res = {
            let sb = self.storage.borrow();
            match sb.as_ref() {
                Some(s) => s.save(&candidate).map_err(|e| e.to_string()),
                None => Err("Storage is not initialized.".to_string()),
            }
        };
        match save_res {
            Ok(()) => {
                *self.library.borrow_mut() = candidate;
                self.icons_gpu.borrow_mut().remove(id);
                if let Some(s) = self.storage.borrow().as_ref() {
                    s.remove_cached_icon(id);
                }
                self.close_modal();
                self.focused.borrow_mut().replace(self.first_card_focus().unwrap_or(Hit::AddGame));
                self.reveal_focused();
                self.render();
            }
            Err(e) => {
                report_error(&format!("Could not remove game from games.json.\n\n{e}"));
            }
        }
    }

    fn save_library(&self) -> bool {
        if self.save_locked.get() {
            return false;
        }
        let res = {
            let sb = self.storage.borrow();
            let Some(s) = sb.as_ref() else { return false };
            s.save(&self.library.borrow())
        };
        match res {
            Ok(()) => true,
            Err(e) => {
                report_error(&e.to_string());
                false
            }
        }
    }

    // ---- Settings -------------------------------------------------------------

    fn do_save_settings(&self) {
        if self.save_locked.get() {
            report_error("Your games.json was unreadable at startup and is left untouched, so settings cannot be saved to it.");
            return;
        }
        let mut s = self.settings_form.borrow().to_settings();
        let cur_exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("T-BAR.exe"));
        // Sync Task Scheduler with the exact final EXE currently running.
        // Always update when enabled so any stale task pointing elsewhere is replaced.
        let prev_auto = self.library.borrow().settings.auto_start;
        if s.auto_start || prev_auto {
            match autostart::apply(s.auto_start, &cur_exe) {
                Ok(()) => {}
                Err(e) => {
                    s.auto_start = prev_auto;
                    *self.save_msg.borrow_mut() = Some((format!("Auto-start error: {}", short_msg(&e)), false));
                    self.save_msg_until_ms.set(session_clock::now_ms() + 6000);
                    self.settings_form.borrow_mut().auto_start = prev_auto;
                    self.update_timer();
                    self.render();
                    report_error(&e);
                    return;
                }
            }
        }

        {
            let mut lib = self.library.borrow_mut();
            lib.settings = s.clone();
        }
        if self.save_library() {
            self.settings_form.borrow_mut().dirty = false;
            *self.save_msg.borrow_mut() = Some(("Saved!".to_string(), true)); // green #4ade80 in view
            self.save_msg_until_ms.set(session_clock::now_ms() + 4000);
            self.update_timer();
            self.render();
        }
    }

    fn activate_hit(&self, h: Hit) {
        match h {
            Hit::TabLibrary => self.switch_tab(Tab::Library),
            Hit::TabSettings => self.switch_tab(Tab::Settings),
            Hit::AddGame => self.open_add_modal(),
            Hit::CardLaunch(id) => self.request_launch(&id),
            Hit::CardEdit(id) => self.open_edit_modal(&id),
            Hit::CardRemove(id) => self.confirm_remove(&id),
            Hit::BannerKill => { let _ = self.force_kill_current(); }
            Hit::Modal(mc) => self.activate_modal_focus(mc),
            Hit::ConfirmCancel => self.close_modal(),
            Hit::ConfirmOk => self.run_confirm_ok(),
            Hit::Set(sc) => self.activate_settings_control(sc),
        }
    }

    fn focus_hit_in_modal(&self, c: ModalControl) {
        if let Some(f) = self.modal.borrow_mut().as_mut().and_then(|m| m.game_form_mut()) {
            f.focus_control(c);
        }
        *self.focused.borrow_mut() = Some(Hit::Modal(c));
        self.reveal_focused();
        self.update_timer();
        self.render();
    }

    fn activate_settings_control(&self, sc: SettingsControl) {
        match sc {
            SettingsControl::AutoStart | SettingsControl::Clock24h => {
                {
                    self.settings_form.borrow_mut().toggle(sc);
                }
                self.render();
            }
            SettingsControl::Afterburner | SettingsControl::Rtss => {
                if self.settings_form.borrow().focus == sc {
                    // Pressing A/Enter again on an already-focused path box does not open a file dialog by accident;
                    // use Browse button. (Users focus Browse with Tab/arrows.)
                    self.render();
                } else {
                    self.settings_form.borrow_mut().focus = sc;
                    self.focus_blur_settings_except(sc);
                    *self.focused.borrow_mut() = Some(Hit::Set(sc));
                    self.reveal_focused();
                    self.render();
                }
            }
            SettingsControl::AfterburnerBrowse => {
                let cur = self.settings_form.borrow().afterburner.text.clone();
                if let Some(p) = self.activate_modal_browse(BrowseKind::Ab, &cur) {
                    self.settings_form.borrow_mut().set_afterburner(p);
                }
                self.render();
            }
            SettingsControl::RtssBrowse => {
                let cur = self.settings_form.borrow().rtss.text.clone();
                if let Some(p) = self.activate_modal_browse(BrowseKind::Rtss, &cur) {
                    self.settings_form.borrow_mut().set_rtss(p);
                }
                self.render();
            }
            SettingsControl::Save => self.do_save_settings(),
        }
    }

    fn run_confirm_ok(&self) {
        let cur = self.modal.borrow().clone();
        match cur {
            Some(ModalKind::ConfirmRemove { id, .. }) => self.execute_confirmed_remove(&id),
            _ => self.close_modal(),
        }
    }

    // ---- Launching / sessions -------------------------------------------------

    fn request_launch(&self, game_id: &str) {
        // Clicking Launch on our already-running game brings its window forward (no duplicate launch).
        if self.is_running_id(game_id) {
            let pid = self.session.borrow().as_ref().map(|s| s.tracker.target_pid());
            if let Some(pid) = pid {
                process_mgr::win32::focus_window_of_pid(pid);
            }
            return;
        }

        let game = { self.library.borrow().games.iter().find(|g| g.id == game_id).cloned() };
        let Some(game) = game else { return };

        // Another game is already running -> only inform the user (do not stop or switch).
        let current = self.session.borrow().as_ref().map(|s| (s.tracker.game_id.clone(), s.name.clone()));
        if let Some(current) = current {
            if current.0 != game.id {
                report_error(&format!("{} is already running.", current.1));
                return;
            }
        }
        self.perform_launch(game);
    }

    fn perform_launch(&self, game: Game) {
        let plan = match launch_plan::validate_launch(&game) {
            Ok(p) => p,
            Err(e) => {
                report_error(&e);
                return;
            }
        };
        self.spawn_plan_for_game(&game, plan);
    }

    fn spawn_plan_for_game(&self, game: &Game, plan: launch_plan::LaunchPlan) {
        if self.launching_in_flight.get() {
            return;
        }
        self.launching_in_flight.set(true);

        // Target must not already be running on new launch.
        let target_check = launch_plan::target_exe_for_tracking(game);
        if let Some(tp) = &target_check {
            if process_mgr::win32::find_pid_by_full_path(tp).is_some() {
                self.launching_in_flight.set(false);
                report_error(&format!("\"{}\" (or its target game .exe) is already running.\n\nT-BAR will not start a second copy.", tp.display()));
                return;
            }
        }

        // New session clears frozen badge and cancels Afterburner auto-close (generation counter).
        session_clock::clear_last_session();
        {
            let mut ac = self.auto_close.borrow_mut();
            ac.cancel();
            AUTO_CLOSE_GEN.store(ac.generation(), std::sync::atomic::Ordering::SeqCst);
        }
        self.tools_manually_stopped.set(false);

        let ab_path = self.library.borrow().settings.afterburner_path.clone();
        // Launch MSI Afterburner ONLY on game launch (never merely opening windows).
        {
            let _g = TOOLS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            overlay_tools::win32::launch_afterburner_minimized(&ab_path);
        }

        // Grant foreground permission BEFORE spawning so fast-starting games can take focus immediately.
        process_mgr::win32::allow_foreground_any();
        match process_mgr::win32::spawn_game(&plan) {
            Ok(pid) => {
                process_mgr::win32::allow_foreground_for_pid(pid);
                let focused_now = process_mgr::win32::focus_window_of_pid(pid);
                if !focused_now {
                    self.pending_focus_pid.set(Some(pid));
                    self.pending_focus_until_ms.set(session_clock::now_ms() + 20_000);
                }

                let tracker = SessionTracker::new(&game.id, pid, plan.tracked_exe.is_some(), session_clock::mono_now());
                *self.session.borrow_mut() = Some(ActiveSession {
                    tracker,
                    name: game.name.clone(),
                    tracked_path: plan.tracked_exe.clone(),
                    playtime_added_secs: 0,
                    last_disk_flush_ms: session_clock::now_ms(),
                    last_handoff_scan_ms: 0,
                });
                {
                    let mut lib = self.library.borrow_mut();
                    if let Some(g) = lib.find_mut(&game.id) {
                        g.last_played = Some(session_clock::now_ms());
                    }
                }
                self.save_library();
                self.scroll.set(0.0);
                if self.modal.borrow().is_some() {
                    *self.modal.borrow_mut() = None;
                }
                self.focused.borrow_mut().replace(Hit::CardLaunch(game.id.clone()));
                self.update_timer();
                self.render();
            }
            Err(e) => report_error(&e),
        }
        self.launching_in_flight.set(false);
    }

    fn stop_session_internal(&self, kill: bool) -> bool {
        if kill {
            let pid = match self.session.borrow().as_ref() {
                Some(s) => s.tracker.target_pid(),
                None => return true,
            };
            let killed = process_mgr::win32::force_kill(pid).is_ok() || !process_mgr::win32::is_pid_alive(pid);
            self.force_kill_cooldown_until_ms.set(session_clock::now_ms().saturating_add(5_000));
            if !killed {
                return false;
            }
        }
        let taken = self.session.borrow_mut().take();
        if let Some(s) = taken {
            if s.tracker.is_paused() && (force_kill || !super::overlay::has_pending_resume()) {
                if let Some(d) = self.storage.borrow().as_ref().map(|st| st.dir().to_path_buf()) {
                    let _ = tbar::suspend_journal::clear(&d);
                }
            }
            let now_ms = session_clock::now_ms();
            let elapsed = s.tracker.elapsed_secs(session_clock::mono_now());
            {
                let mut lib = self.library.borrow_mut();
                if let Some(g) = lib.find_mut(&s.tracker.game_id) {
                    // Unflushed seconds added here; already-flushed seconds already inside playtime_seconds.
                    let remaining = elapsed.saturating_sub(s.playtime_added_secs);
                    g.playtime_seconds = g.playtime_seconds.saturating_add(remaining);
                }
            }
            session_clock::set_last_session(tbar::session_clock::LastSession {
                game_id: s.tracker.game_id.clone(),
                frozen_elapsed_secs: elapsed,
                ended_at_ms: now_ms,
            });
            self.save_library();
            {
                let mut ac = self.auto_close.borrow_mut();
                ac.schedule_at(now_ms); // 60 s Afterburner/RTSS auto-close countdown
                AUTO_CLOSE_GEN.store(ac.generation(), std::sync::atomic::Ordering::SeqCst);
            }
        }
        true
    }

    fn force_kill_current(&self) -> bool {
        if self.session.borrow().is_some() {
            let killed = self.stop_session_internal(true);
            if killed {
                self.update_timer();
                self.render();
            }
            killed
        } else {
            true
        }
    }

    fn on_timer(&self) {
        let now_ms = session_clock::now_ms();

        // Clear the green "Saved!" confirmation after a few seconds.
        if self.save_msg_until_ms.get() != 0 && now_ms >= self.save_msg_until_ms.get() {
            self.save_msg_until_ms.set(0);
            self.save_msg.borrow_mut().take();
            self.render();
        }

        // Retry adding tray icon if Explorer wasn't ready at startup.
        if !self.tray_ok.get() && self.tray_retry_count.get() < 15 && now_ms >= self.tray_retry_next_ms.get() {
            let ok = tray::add(self.hwnd.get(), WM_TRAYICON, self.icon.get());
            self.tray_ok.set(ok);
            self.tray_retry_count.set(self.tray_retry_count.get().saturating_add(1));
            self.tray_retry_next_ms.set(now_ms + 1000);
        }

        // Focus newly launched game's window once it finishes appearing (like opening manually).
        if let Some(pid) = self.pending_focus_pid.get() {
            if now_ms > self.pending_focus_until_ms.get() {
                self.pending_focus_pid.set(None);
            } else {
                // Prefer handed-off tracked game PID if bootstrap already spawned it.
                let target_pid = self.session.borrow().as_ref().map(|s| s.tracker.target_pid()).unwrap_or(pid);
                if process_mgr::win32::focus_window_of_pid(target_pid) {
                    self.pending_focus_pid.set(None);
                }
            }
        }

        // Afterburner/RTSS 60-second auto-close (run off UI thread so taskkill never freezes T-BAR).
        if self.auto_close.borrow_mut().tick(now_ms) {
            let gen = self.auto_close.borrow().generation();
            AUTO_CLOSE_GEN.store(gen, std::sync::atomic::Ordering::SeqCst);
            std::thread::spawn(move || {
                let _g = TOOLS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
                if AUTO_CLOSE_GEN.load(std::sync::atomic::Ordering::SeqCst) != gen {
                    return;
                }
                overlay_tools::win32::exit_tools_now();
            });
            self.render();
        }

        // Session poll (200 ms) while a game runs.
        if self.session.borrow().is_some() {
            self.tick_session(now_ms);
        }
        let has_text_focus = self
            .modal
            .borrow()
            .as_ref()
            .and_then(|m| match m {
                ModalKind::Game(f) => Some(f.focus.is_text()),
                _ => None,
            })
            .unwrap_or(false);
        if has_text_focus {
            thread_local! {
                static LAST_CARET_MS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
            }
            let blink_due = LAST_CARET_MS.with(|c| {
                if now_ms.saturating_sub(c.get()) >= 500 {
                    c.set(now_ms);
                    true
                } else {
                    false
                }
            });
            if blink_due {
                self.caret_on.set(!self.caret_on.get());
                self.render();
            }
        }

        self.update_timer();
    }

    fn tick_session(&self, now_ms: u64) {
        let mono = session_clock::mono_now();
        enum After {
            None,
            Exited,
            FailedHandoff,
            RunningAndRedraw,
        }
        let after = {
            let mut sb = self.session.borrow_mut();
            let Some(s) = sb.as_mut() else { return };
            let child_alive = process_mgr::win32::is_pid_alive(s.tracker.child_pid);
            let tracked_pid = if let Some(tp) = s.tracked_path.as_ref() {
                if let Some(tpid) = s.tracker.tracked_pid {
                    // After handoff, check the known PID directly instead of snapshotting every 200 ms.
                    if process_mgr::win32::is_pid_alive(tpid) {
                        Some(tpid)
                    } else {
                        process_mgr::win32::find_pid_by_full_path(tp)
                    }
                } else if now_ms.saturating_sub(s.last_handoff_scan_ms) >= 1_000 {
                    s.last_handoff_scan_ms = now_ms;
                    process_mgr::win32::find_pid_by_full_path(tp)
                } else {
                    None
                }
            } else {
                None
            };
            let t = s.tracker.tick(mono, child_alive, tracked_pid);
            let elapsed = s.tracker.elapsed_secs(mono);
            let secs_changed = self.last_banner_secs.get() != elapsed;

            // Merge new playtime into library in exact seconds.
            if elapsed > s.playtime_added_secs {
                let delta = elapsed - s.playtime_added_secs;
                s.playtime_added_secs = elapsed;
                let mut lib = self.library.borrow_mut();
                if let Some(g) = lib.find_mut(&s.tracker.game_id) {
                    g.playtime_seconds = g.playtime_seconds.saturating_add(delta);
                }
            }
            let should_flush = now_ms.saturating_sub(s.last_disk_flush_ms) >= 60_000;
            if should_flush {
                s.last_disk_flush_ms = now_ms;
            }
            (match t {
                SessionTick::Running => if secs_changed { After::RunningAndRedraw } else { After::None },
                SessionTick::HandoffPending => if secs_changed { After::RunningAndRedraw } else { After::None },
                SessionTick::EndExited => After::Exited,
                SessionTick::EndHandoffFailed => After::FailedHandoff,
            }, should_flush, elapsed)
        };

        // Flush playtime to disk every 60 s during gameplay (outside session borrow).
        if after.1 && !self.save_library() {
            // Back off 30 s after a failed disk flush so we do not spam dialogs.
            if let Some(s) = self.session.borrow_mut().as_mut() {
                s.last_disk_flush_ms = now_ms.saturating_add(20_000);
            }
        }

        match after.0 {
            After::None => {}
            After::RunningAndRedraw => {
                self.last_banner_secs.set(after.2);
                if self.tab.get() == Tab::Library && self.modal.borrow().is_none() {
                    self.render();
                }
            }
            After::Exited => {
                self.stop_session_internal(false);
                self.update_timer();
                self.render();
            }
            After::FailedHandoff => {
                self.stop_session_internal(false);
                self.update_timer();
                self.render();
                report_error("Game handoff failed:\n\nYour launcher exited, but the game .exe did not start within 120 seconds.\nThe session has ended (playtime was saved).");
            }
        }
    }

    fn update_timer(&self) {
        let now_ms = session_clock::now_ms();
        let want_ms: u32 = if self.session.borrow().is_some()
            || self.auto_close.borrow().is_pending()
            || self.pending_focus_pid.get().is_some()
            || (self.save_msg_until_ms.get() != 0 && now_ms < self.save_msg_until_ms.get())
        {
            200
        } else if !self.tray_ok.get() && self.tray_retry_count.get() < 15 {
            1000
        } else if self.modal.borrow().is_some() {
            500
        } else {
            0
        };
        if self.cur_timer_ms.get() != want_ms {
            unsafe {
                if want_ms == 0 {
                    let _ = KillTimer(Some(self.hwnd.get()), TIMER_ID);
                } else {
                    SetTimer(Some(self.hwnd.get()), TIMER_ID, want_ms, None);
                }
            }
            self.cur_timer_ms.set(want_ms);
        }
    }

    // ---- Gamepad --------------------------------------------------------------

    fn poll_gamepads(&self) {
        let mut events = Vec::new();
        {
            if let Some(g) = self.gamepads.borrow_mut().as_mut() {
                events = g.poll();
            }
        }
        for ev in events {
            self.on_gamepad(ev);
        }
    }

    fn accepts_input(&self) -> bool {
        if super::overlay::is_visible() || super::overlay::has_pending_resume() {
            return false;
        }
        unsafe {
            let hwnd = self.hwnd.get();
            IsWindowVisible(hwnd).as_bool() && GetForegroundWindow() == hwnd
        }
    }

    fn on_gamepad(&self, ev: NavEvent) {
        if ev == NavEvent::GuideTap {
            // Guide/Home short tap (< 600 ms on release) toggles the Dynamic Island Overlay Bar.
            super::overlay::toggle();
            return;
        }
        if super::overlay::is_visible() {
            super::overlay::on_gamepad(ev);
            return;
        }
        // Only handle launcher controller input when the launcher window is visible and focused.
        if !self.accepts_input() {
            return;
        }
        match ev {
            NavEvent::GuideTap => {}
            NavEvent::Back => {
                if self.modal.borrow().is_some() {
                    self.close_modal();
                } else {
                    // "B hide to tray"
                    self.hide();
                }
            }
            NavEvent::Select => self.activate_focused(),
            NavEvent::Up => self.move_focus(ui_logic::Dir4::Up),
            NavEvent::Down => self.move_focus(ui_logic::Dir4::Down),
            NavEvent::Left => self.move_focus(ui_logic::Dir4::Left),
            NavEvent::Right => self.move_focus(ui_logic::Dir4::Right),
        }
    }

    fn activate_focused(&self) {
        if self.modal.borrow().is_some() {
            let m_clone = self.modal.borrow().as_ref().map(|m| match m {
                ModalKind::Game(f) => (Some(f.focus), None),
                ModalKind::ConfirmRemove { focus, .. } => (None, Some(*focus)),
            });
            if let Some((game_fc, confirm_f)) = m_clone {
                if let Some(fc) = game_fc {
                    self.activate_modal_focus(fc);
                } else if let Some(f) = confirm_f {
                    if f == 1 {
                        self.run_confirm_ok();
                    } else {
                        self.close_modal();
                    }
                }
            }
            return;
        }
        let cur = self.focused.borrow().clone().unwrap_or_else(|| if self.tab.get() == Tab::Library { self.first_card_focus().unwrap_or(Hit::AddGame) } else { Hit::Set(SettingsControl::AutoStart) });
        self.activate_hit(cur);
    }

    fn activate_modal_focus(&self, mc: ModalControl) {
        match mc {
            ModalControl::ExeBrowse => self.do_browse_modal(ModalControl::Exe),
            ModalControl::LogoBrowse => self.do_browse_modal(ModalControl::Logo),
            ModalControl::TrackedBrowse => self.do_browse_modal(ModalControl::TrackedBrowse),
            ModalControl::Cancel => self.close_modal(),
            ModalControl::Save => self.do_save_modal(),
            other => {
                self.focus_hit_in_modal(other);
            }
        }
    }

    // ---- Keyboard & mouse -----------------------------------------------------

    fn on_key_down(&self, vk: u32) {
        if !self.accepts_input() {
            return;
        }
        let ctrl = key_down(VK_CONTROL.0 as i32);
        let shift = key_down(VK_SHIFT.0 as i32);

        // Global Esc: closes modal, else Settings -> Library, else hide to tray.
        if vk == VK_ESCAPE.0 as u32 {
            if self.modal.borrow().is_some() {
                self.close_modal();
            } else if self.tab.get() == Tab::Settings {
                self.switch_tab(Tab::Library);
            } else {
                self.hide();
            }
            return;
        }

        // Modal specific handling
        if self.modal.borrow().is_some() {
            let is_confirm = self.modal.borrow().as_ref().map(|m| !m.is_game_form()).unwrap_or(false);
            if is_confirm {
                match vk {
                    x if x == VK_UP.0 as u32 => self.move_focus(ui_logic::Dir4::Up),
                    x if x == VK_DOWN.0 as u32 => self.move_focus(ui_logic::Dir4::Down),
                    x if x == VK_TAB.0 as u32 => {
                        let fi = {
                            let mut mb = self.modal.borrow_mut();
                            if let Some(m) = mb.as_mut() { m.step(!shift); }
                            mb.as_ref().map(|m| m.focus_index()).unwrap_or(0)
                        };
                        *self.focused.borrow_mut() = Some(if fi == 1 { Hit::ConfirmOk } else { Hit::ConfirmCancel });
                        self.render();
                    }
                    x if x == VK_RETURN.0 as u32 => self.activate_focused(),
                    _ => {}
                }
                return;
            }

            let cur_focus = self.modal_focused_control().unwrap_or(ModalControl::Name);
            // Text editing keys when a text field is focused
            if cur_focus.is_text() {
                match vk {
                    x if x == VK_TAB.0 as u32 => {
                        self.step_modal_focus(!shift);
                        return;
                    }
                    x if x == VK_UP.0 as u32 => {
                        self.step_modal_focus(false);
                        return;
                    }
                    x if x == VK_DOWN.0 as u32 => {
                        self.step_modal_focus(true);
                        return;
                    }
                    x if x == VK_RETURN.0 as u32 => {
                        // Enter in the last input (Playtime) saves, otherwise moves to next field.
                        if cur_focus == ModalControl::Playtime {
                            self.do_save_modal();
                        } else {
                            self.step_modal_focus(true);
                        }
                        return;
                    }
                    x if x == VK_LEFT.0 as u32 => self.edit_active_field(|t| t.move_left()),
                    x if x == VK_RIGHT.0 as u32 => self.edit_active_field(|t| t.move_right()),
                    x if x == VK_HOME.0 as u32 => self.edit_active_field(|t| t.home()),
                    x if x == VK_END.0 as u32 => self.edit_active_field(|t| t.end()),
                    x if x == VK_BACK.0 as u32 => self.edit_active_field(|t| t.backspace()),
                    x if x == VK_DELETE.0 as u32 => self.edit_active_field(|t| t.delete()),
                    x if x == 'A' as u32 && ctrl => self.edit_active_field(|t| t.select_all()),
                    x if x == 'V' as u32 && ctrl => {
                        if let Some(txt) = clipboard_text(self.hwnd.get()) {
                            self.edit_active_field(|t| t.insert_str(&txt));
                        }
                    }
                    _ => {}
                }
                // For Left/Right already handled via edit_active_field, redraw once there.
                return;
            }

            // Focus is on a button (Browse / Cancel / Save)
            match vk {
                x if x == VK_TAB.0 as u32 => self.step_modal_focus(!shift),
                x if x == VK_UP.0 as u32 => self.move_focus(ui_logic::Dir4::Up),
                x if x == VK_DOWN.0 as u32 => self.move_focus(ui_logic::Dir4::Down),
                x if x == VK_LEFT.0 as u32 => {
                    // Left from a Browse button focuses its input box.
                    let to_input = match cur_focus {
                        ModalControl::ExeBrowse => Some(ModalControl::Exe),
                        ModalControl::LogoBrowse => Some(ModalControl::Logo),
                        ModalControl::TrackedBrowse => Some(ModalControl::Tracked),
                        ModalControl::Save => Some(ModalControl::Cancel),
                        _ => None,
                    };
                    if let Some(mc) = to_input {
                        self.focus_hit_in_modal(mc);
                    } else {
                        self.move_focus(ui_logic::Dir4::Left);
                    }
                }
                x if x == VK_RIGHT.0 as u32 => {
                    let to_btn = match cur_focus {
                        ModalControl::Cancel => Some(ModalControl::Save),
                        _ => None,
                    };
                    if let Some(mc) = to_btn {
                        self.focus_hit_in_modal(mc);
                    } else {
                        self.move_focus(ui_logic::Dir4::Right);
                    }
                }
                x if x == VK_RETURN.0 as u32 || x == VK_SPACE.0 as u32 => self.activate_focused(),
                _ => {}
            }
            return;
        }

        // Settings path text boxes: Backspace/Delete/Home/End/Left/Right/Ctrl+V edit text.
        if self.tab.get() == Tab::Settings {
            let sc = self.settings_form.borrow().focus;
            if matches!(sc, SettingsControl::Afterburner | SettingsControl::Rtss) && *self.focused.borrow() == Some(Hit::Set(sc)) {
                match vk {
                    x if x == VK_BACK.0 as u32 => { self.edit_settings_field(sc, |t| t.backspace()); return; }
                    x if x == VK_DELETE.0 as u32 => { self.edit_settings_field(sc, |t| t.delete()); return; }
                    x if x == VK_LEFT.0 as u32 => { self.edit_settings_field(sc, |t| t.move_left()); return; }
                    x if x == VK_RIGHT.0 as u32 => { self.edit_settings_field(sc, |t| t.move_right()); return; }
                    x if x == VK_HOME.0 as u32 => { self.edit_settings_field(sc, |t| t.home()); return; }
                    x if x == VK_END.0 as u32 => { self.edit_settings_field(sc, |t| t.end()); return; }
                    x if x == 'A' as u32 && ctrl => { self.edit_settings_field(sc, |t| t.select_all()); return; }
                    x if x == 'V' as u32 && ctrl => {
                        if let Some(txt) = clipboard_text(self.hwnd.get()) {
                            self.edit_settings_field(sc, |t| t.insert_str(&txt));
                        }
                        return;
                    }
                    _ => {}
                }
            }
        }

        // No modal open — Library or Settings
        match vk {
            x if x == VK_TAB.0 as u32 => self.cycle_tab_focus(!shift),
            x if x == VK_UP.0 as u32 => self.move_focus(ui_logic::Dir4::Up),
            x if x == VK_DOWN.0 as u32 => self.move_focus(ui_logic::Dir4::Down),
            x if x == VK_LEFT.0 as u32 => self.move_focus(ui_logic::Dir4::Left),
            x if x == VK_RIGHT.0 as u32 => self.move_focus(ui_logic::Dir4::Right),
            x if x == VK_RETURN.0 as u32 || x == VK_SPACE.0 as u32 => self.activate_focused(),
            _ => {}
        }
    }

    fn edit_active_field(&self, f: impl FnOnce(&mut TextField)) {
        if let Some(mc) = self.modal_focused_control() {
            if let Some(gf) = self.modal.borrow_mut().as_mut().and_then(|m| m.game_form_mut()) {
                if let Some(t) = gf.field_mut(mc) {
                    f(t);
                }
            }
        }
        self.caret_on.set(true);
        self.update_timer();
        self.render();
    }

    fn edit_settings_field(&self, sc: SettingsControl, f: impl FnOnce(&mut TextField)) {
        let mut sf = self.settings_form.borrow_mut();
        let changed = match sf.field_mut(sc) {
            Some(t) => { f(t); true }
            None => false,
        };
        if changed {
            sf.dirty = true;
        }
        drop(sf);
        if changed {
            self.caret_on.set(true);
            self.update_timer();
            self.render();
        }
    }

    fn on_char(&self, ch: u32) {
        if !self.accepts_input() {
            return;
        }
        if ch < 32 || ch == 0x7f {
            return;
        }
        if key_down(VK_CONTROL.0 as i32) && !key_down(windows::Win32::UI::Input::KeyboardAndMouse::VK_MENU.0 as i32) {
            return; // Ctrl+letter handled by keyboard shortcut; allow AltGr (Ctrl+Alt)
        }
        if let Some(c) = char::from_u32(ch) {
            // Route to focused text field in modal or settings.
            if self.modal.borrow().is_some() {
                if self.modal_focused_control().map(|mc| mc.is_text()).unwrap_or(false) {
                    self.edit_active_field(|t| t.insert_char(c));
                }
            } else if self.tab.get() == Tab::Settings {
                let sc = self.settings_form.borrow().focus;
                if matches!(sc, SettingsControl::Afterburner | SettingsControl::Rtss) && *self.focused.borrow() == Some(Hit::Set(sc)) {
                    self.edit_settings_field(sc, |t| t.insert_char(c));
                }
            }
        }
    }

    fn on_mouse_move(&self, x_px: i32, y_px: i32) {
        if super::overlay::is_visible() || super::overlay::has_pending_resume() {
            return;
        }
        let k = 96.0 / self.dpi.get().max(96) as f32;
        let (x, y) = (x_px as f32 * k, y_px as f32 * k);
        let h = self.layout.borrow().as_ref().and_then(|l| l.hit_at(x, y));
        if *self.hovered.borrow() != h {
            *self.hovered.borrow_mut() = h;
            self.render();
        }
    }

    fn on_mouse_down(&self, x_px: i32, y_px: i32) {
        if super::overlay::is_visible() || super::overlay::has_pending_resume() {
            return;
        }
        let hwnd = self.hwnd.get();
        let _ = unsafe { SetFocus(Some(hwnd)) };
        let k = 96.0 / self.dpi.get().max(96) as f32;
        let (x, y) = (x_px as f32 * k, y_px as f32 * k);

        // Modal consumes all clicks (click outside modal dims nothing / closes? Keep clicks outside modal ignored so you don't lose typed text!).
        if self.modal.borrow().is_some() {
            let hit = self.layout.borrow().as_ref().and_then(|l| l.hit_at(x, y));
            if let Some(hit) = hit {
                // If clicking a text field that is ALREADY focused, place caret near click X instead of selecting all.
                if let Hit::Modal(mc) = &hit {
                    if mc.is_text() && self.modal_focused_control() == Some(*mc) {
                        let r = hit_rect_opt(self, &hit).unwrap_or([0.0; 4]);
                        self.place_modal_caret(*mc, x - (r[0] + 10.0), r);
                        return;
                    }
                }
                if let Hit::Modal(mc) = &hit {
                    if let Some(f) = self.modal.borrow_mut().as_mut().and_then(|m| m.game_form_mut()) {
                        f.focus_control(*mc);
                    }
                } else if let Some(ModalKind::ConfirmRemove { focus, .. }) =
                    self.modal.borrow_mut().as_mut()
                {
                    *focus = match hit {
                        Hit::ConfirmCancel => 0,
                        _ => 1,
                    };
                }
                self.activate_hit(hit);
            }
            return;
        }

        // Settings: toggles via label or pill, path focus via label.
        if self.tab.get() == Tab::Settings {
            let info = self.layout.borrow().as_ref().map(|l| {
                let lbl_hit = l.settings_rows.iter().find(|r| {
                    !r.label.is_empty() && x >= r.label_rect[0] && x <= r.label_rect[2] && y >= r.label_rect[1] && y <= r.label_rect[3]
                }).map(|r| r.ctrl);
                (l.hit_at(x, y), lbl_hit)
            });
            if let Some((hit, lbl_ctrl)) = info {
                if let Some(lc) = lbl_ctrl {
                    self.focused.borrow_mut().replace(Hit::Set(lc));
                    self.settings_form.borrow_mut().focus = lc;
                    self.focus_blur_settings_except(lc);
                    match lc {
                        SettingsControl::AutoStart | SettingsControl::Clock24h => {
                            self.activate_settings_control(lc);
                            return;
                        }
                        SettingsControl::Afterburner | SettingsControl::Rtss => {
                            if let Some(tf) = self.settings_form.borrow_mut().field_mut(lc) {
                                tf.focus();
                            }
                            self.update_timer();
                            self.render();
                            return;
                        }
                        _ => {
                            self.render();
                            return;
                        }
                    }
                }
                if let Some(h) = hit {
                    self.set_focus_target(&h);
                    self.activate_hit(h);
                    return;
                }
            }
        }

        let hit = self.layout.borrow().as_ref().and_then(|l| l.hit_at(x, y));
        if let Some(hit) = hit {
            self.set_focus_target(&hit);
            self.activate_hit(hit);
            return;
        }

        // Clicking empty area of a Library card focuses that card's Launch button (RGB border).
        if self.tab.get() == Tab::Library {
            let found = self.layout.borrow().as_ref().and_then(|l| {
                if x < l.grid_clip[0] || x > l.grid_clip[2] || y < l.grid_clip[1] || y > l.grid_clip[3] {
                    return None;
                }
                l.cards.iter().find(|c| x >= c.rect[0] && x <= c.rect[2] && y >= c.rect[1] && y <= c.rect[3]).map(|c| c.game_id.clone())
            });
            if let Some(id) = found {
                self.focused.borrow_mut().replace(Hit::CardLaunch(id));
                self.render();
            }
        }
    }

    fn set_focus_target(&self, h: &Hit) {
        *self.focused.borrow_mut() = Some(h.clone());
        match h {
            Hit::Set(sc) => {
                self.settings_form.borrow_mut().focus = *sc;
                self.focus_blur_settings_except(*sc);
            }
            _ => {
                let mut sf = self.settings_form.borrow_mut();
                sf.afterburner.blur();
                sf.rtss.blur();
            }
        }
    }

    fn place_modal_caret(&self, mc: ModalControl, x_rel_box: f32, r: [f32; 4]) {
        let (txt, cur_u16) = {
            let mb = self.modal.borrow();
            match mb.as_ref().and_then(|m| m.game_form()) {
                Some(f) => {
                    let field = match mc {
                        ModalControl::Name => Some(&f.name),
                        ModalControl::Exe => Some(&f.exe_path),
                        ModalControl::Logo => Some(&f.logo_path),
                        ModalControl::Args => Some(&f.args),
                        ModalControl::WorkDir => Some(&f.working_dir),
                        ModalControl::Tracked => Some(&f.tracked_exe_path),
                        ModalControl::Playtime => Some(&f.playtime),
                        _ => None,
                    };
                    match field {
                        Some(tf) => (tf.text.clone(), tf.cursor_utf16()),
                        None => return,
                    }
                }
                None => return,
            }
        };
        let pos = if let Ok(gg) = self.gfx.try_borrow() {
            if let Some(gfx) = gg.as_ref() {
                let inner_w = (r[2] - r[0] - 20.0).max(10.0);
                let cursor_x = launcher_view::measure_prefix(&gfx.dw, &gfx.fonts.input, &txt, cur_u16);
                let shift_x = (cursor_x - (inner_w - 16.0)).max(0.0);
                launcher_view::utf16_at_x(&gfx.dw, &gfx.fonts.input, &txt, (x_rel_box + shift_x).max(0.0))
            } else {
                cur_u16
            }
        } else {
            cur_u16
        };
        if let Some(gf) = self.modal.borrow_mut().as_mut().and_then(|m| m.game_form_mut()) {
            let t = match mc {
                ModalControl::Name => &mut gf.name,
                ModalControl::Exe => &mut gf.exe_path,
                ModalControl::Logo => &mut gf.logo_path,
                ModalControl::Args => &mut gf.args,
                ModalControl::WorkDir => &mut gf.working_dir,
                ModalControl::Tracked => &mut gf.tracked_exe_path,
                _ => &mut gf.playtime,
            };
            t.set_cursor_utf16(pos);
        }
        self.render();
    }

    fn on_wheel(&self, delta: i32) {
        if !self.accepts_input() {
            return;
        }
        let step = -(delta as f32) * 0.6;
        let mut changed = false;
        {
            let lb = self.layout.borrow();
            if let Some(l) = lb.as_ref() {
                if self.modal.borrow().is_some() {
                    let max_s = ui_logic::max_scroll(l.modal_content_h, l.modal_view_h);
                    let ns = (self.modal_scroll.get() + step).clamp(0.0, max_s);
                    if (ns - self.modal_scroll.get()).abs() > 0.1 {
                        self.modal_scroll.set(ns);
                        changed = true;
                    }
                } else if self.tab.get() == Tab::Library {
                    let max_s = ui_logic::max_scroll(l.grid_content_h, l.grid_view_h);
                    let ns = (self.scroll.get() + step).clamp(0.0, max_s);
                    if (ns - self.scroll.get()).abs() > 0.1 {
                        self.scroll.set(ns);
                        changed = true;
                    }
                } else {
                    let max_s = ui_logic::max_scroll(l.settings_content_h, l.settings_view_h);
                    let ns = (self.settings_scroll.get() + step).clamp(0.0, max_s);
                    if (ns - self.settings_scroll.get()).abs() > 0.1 {
                        self.settings_scroll.set(ns);
                        changed = true;
                    }
                }
            }
        }
        if changed {
            self.render();
        }
    }
}

fn hit_rect_opt(a: &App, h: &Hit) -> Option<[f32; 4]> {
    a.layout.borrow().as_ref().and_then(|l| l.rect_of(h))
}

fn pretty_name(stem: &str) -> String {
    let s = stem.replace('_', " ").replace('-', " ");
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return "New Game".to_string();
    }
    let mut ch = trimmed.chars();
    match ch.next() {
        Some(first) => first.to_uppercase().collect::<String>() + ch.as_str(),
        None => trimmed.to_string(),
    }
}

fn short_msg(s: &str) -> String {
    let t = s.replace('\n', " ");
    t.chars().take(44).collect()
}

fn key_down(vk: i32) -> bool {
    unsafe { (GetKeyState(vk) as u16 & 0x8000) != 0 }
}

fn sorted_games_list(lib: &Library, running: Vec<String>) -> Vec<Game> {
    let order = ui_logic::sort_games(&lib.games, &|id| running.iter().any(|r| r == id));
    order.into_iter().map(|i| lib.games[i].clone()).collect()
}

enum BrowseKind {
    Exe,
    Logo,
    Ab,
    Rtss,
}


// ---------------------------------------------------------------------------
// Window procedure & helpers
// ---------------------------------------------------------------------------

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        match msg {
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                let _ = ValidateRect(Some(hwnd), None);
                APP.with(|a| a.render());
                return LRESULT(0);
            }
            WM_SIZE => {
                let w = (lparam.0 & 0xffff) as u32;
                let h = ((lparam.0 >> 16) & 0xffff) as u32;
                if w > 0 && h > 0 {
                    APP.with(|a| {
                        let ok = a.surface.try_borrow_mut().map(|mut s| match s.as_mut() {
                            Some(sf) => sf.resize(w, h).is_ok(),
                            None => true,
                        }).unwrap_or(true);
                        if !ok {
                            a.reset_gpu();
                        }
                        a.render();
                    });
                }
                return LRESULT(0);
            }
            WM_GETMINMAXINFO => {
                let scale = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
                let mmi = &mut *(lparam.0 as *mut MINMAXINFO);
                mmi.ptMinTrackSize.x = (MIN_W * scale) as i32;
                mmi.ptMinTrackSize.y = (MIN_H * scale) as i32;
                return LRESULT(0);
            }
            WM_DPICHANGED => {
                let dpi = (wparam.0 & 0xffff) as u32;
                let r = &*(lparam.0 as *const RECT);
                let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
                APP.with(|a| {
                    a.dpi.set(dpi.max(96));
                    if let Ok(mut g) = a.surface.try_borrow_mut() {
                        if let Some(sf) = g.as_mut() {
                            sf.set_dpi(dpi.max(96));
                        }
                    }
                    a.render();
                });
                return LRESULT(0);
            }
            WM_KEYDOWN => {
                let vk = wparam.0 as u32;
                APP.with(|a| a.on_key_down(vk));
                return LRESULT(0);
            }
            WM_CHAR => {
                APP.with(|a| a.on_char(wparam.0 as u32));
                return LRESULT(0);
            }
            WM_LBUTTONDOWN => {
                let x = (lparam.0 & 0xffff) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
                APP.with(|a| a.on_mouse_down(x, y));
                return LRESULT(0);
            }
            WM_MOUSEMOVE => {
                let x = (lparam.0 & 0xffff) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
                APP.with(|a| a.on_mouse_move(x, y));
                return LRESULT(0);
            }
            WM_MOUSEWHEEL => {
                let delta = ((wparam.0 >> 16) & 0xffff) as i16 as i32;
                APP.with(|a| a.on_wheel(delta));
                return LRESULT(0);
            }
            WM_TIMER => {
                APP.with(|a| a.on_timer());
                return LRESULT(0);
            }
            WM_CLOSE => {
                // Close-to-tray: hide, never destroy (except tray Quit).
                APP.with(|a| a.hide());
                return LRESULT(0);
            }
            WM_TBAR_SHOW => {
                APP.with(|a| a.show());
                return LRESULT(0);
            }
            WM_TRAYICON => {
                match (lparam.0 & 0xffff) as u32 {
                    WM_LBUTTONUP | WM_LBUTTONDBLCLK => APP.with(|a| a.show()),
                    WM_RBUTTONUP => APP.with(|a| a.on_tray_menu()),
                    _ => {}
                }
                return LRESULT(0);
            }
            WM_DESTROY => {
                if !super::overlay::hide_immediate() {
                    report_error("Could not resume the suspended game while closing T-BAR. Restart T-BAR to auto-resume it safely.");
                }
                APP.with(|a| {
                    let _ = KillTimer(Some(hwnd), TIMER_ID);
                    // Save any remaining session playtime cleanly if the app really quits.
                    a.stop_session_internal(false);
                });
                tray::remove(hwnd);
                PostQuitMessage(0);
                return LRESULT(0);
            }
            _ => {}
        }
        let tb = APP.with(|a| a.taskbar_created_msg.get());
        if tb != 0 && msg == tb {
            let icon = APP.with(|a| a.icon.get());
            let ok = tray::add(hwnd, WM_TRAYICON, icon);
            APP.with(|a| {
                a.tray_ok.set(ok);
                if !ok {
                    a.tray_retry_count.set(0);
                    a.tray_retry_next_ms.set(session_clock::now_ms() + 1000);
                    a.update_timer();
                }
            });
            return LRESULT(0);
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }));
    res.unwrap_or_else(|_| unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) })
}

impl App {
    fn on_tray_menu(&self) {
        match tray::show_menu(self.hwnd.get()) {
            tray::CMD_OPEN => self.show(),
            tray::CMD_TOGGLE_BAR => super::overlay::toggle(),
            tray::CMD_QUIT => {
                // Allow quitting at any time. WM_DESTROY hides/resumes the overlay if open
                // and saves remaining session playtime without killing the running game.
                unsafe { let _ = DestroyWindow(self.hwnd.get()); };
            }
            _ => {}
        }
    }
}

fn make_icon(size: u32) -> windows::Win32::UI::WindowsAndMessaging::HICON {
    let pixels = tbar::icon_gen::render_bgra_premul(size);
    unsafe {
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size as i32,
                // Negative height = top-down DIB matching render_bgra_premul row order.
                biHeight: -(size as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let color = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0);
        let Ok(color) = color else {
            return LoadIconW(None, IDI_APPLICATION).unwrap_or_default();
        };
        if !bits.is_null() {
            let max_bytes = (size as usize) * (size as usize) * 4;
            let copy_len = pixels.len().min(max_bytes);
            std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u8, copy_len);
        }
        // Explicitly zeroed 1-bpp AND mask so alpha-blended 32-bpp icon is never masked out.
        let mask_stride = ((size as usize + 15) / 16) * 2;
        let zeros = vec![0u8; mask_stride * size as usize];
        let mask = CreateBitmap(size as i32, size as i32, 1, 1, Some(zeros.as_ptr() as *const c_void));
        if mask.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(color.0));
            return LoadIconW(None, IDI_APPLICATION).unwrap_or_default();
        }
        let info = ICONINFO { fIcon: true.into(), xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
        let icon = CreateIconIndirect(&info)
            .unwrap_or_else(|_| LoadIconW(None, IDI_APPLICATION).unwrap_or_default());
        let _ = DeleteObject(HGDIOBJ(color.0));
        let _ = DeleteObject(HGDIOBJ(mask.0));
        icon
    }
}
