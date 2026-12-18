#[cfg(target_os = "windows")]
mod gamepad;
mod launch_plan;
mod overlay;
mod process_mgr;
mod session_clock;
mod state;
mod windows_ops;

use overlay::{OverlayManager, OverlayStatus};
use process_mgr::{ActiveSessionInfo, ProcessManager};
use state::{generate_id, set_auto_start, AppState, GameEntry, LauncherData, Settings};
#[cfg(target_os = "windows")]
use std::path::Path;
use std::time::Duration;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Listener, Manager, PhysicalPosition, PhysicalSize, WindowEvent};

fn emit_error(app: &AppHandle, message: impl Into<String>) {
    let _ = app.emit("app-error", message.into());
}

fn data_snapshot(app: &AppHandle) -> Result<LauncherData, String> {
    Ok(app
        .state::<AppState>()
        .data
        .lock()
        .map_err(|e| e.to_string())?
        .clone())
}

#[tauri::command(async)]
fn get_data(app: AppHandle) -> Result<LauncherData, String> {
    data_snapshot(&app)
}

#[tauri::command(async)]
fn get_overlay_status(app: AppHandle) -> Result<OverlayStatus, String> {
    let data = data_snapshot(&app)?;
    app.state::<OverlayManager>().status(&data.settings)
}

#[tauri::command(async)]
fn exit_overlay_tools(app: AppHandle) -> Result<OverlayStatus, String> {
    let pm = app.state::<ProcessManager>();
    let _lifecycle = pm.lifecycle.lock().map_err(|e| e.to_string())?;
    let overlay = app.state::<OverlayManager>();
    let close_error = overlay.close_owned().err();
    let status = data_snapshot(&app).and_then(|data| overlay.status(&data.settings));
    match status {
        Ok(status) => {
            let _ = app.emit("overlay-status-changed", status.clone());
            match close_error {
                Some(e) => Err(e),
                None => Ok(status),
            }
        }
        Err(status_error) => Err(match close_error {
            Some(close_error) => {
                format!("{close_error}; additionally could not refresh tool status: {status_error}")
            }
            None => status_error,
        }),
    }
}

#[tauri::command(async)]
fn extract_exe_icon(app: AppHandle, exe_path: String) -> Result<String, String> {
    #[cfg(target_os = "windows")]
    {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};

        let exe = Path::new(&exe_path);
        if !exe.is_file() {
            return Err("Executable not found.".to_string());
        }

        let state = app.state::<AppState>();
        let cache_dir = &state.icon_cache_path;
        std::fs::create_dir_all(&cache_dir)
            .map_err(|e| format!("Could not create icons_cache: {e}"))?;

        let canonical = std::fs::canonicalize(exe).unwrap_or_else(|_| exe.to_path_buf());
        let mut hasher = DefaultHasher::new();
        canonical.to_string_lossy().to_lowercase().hash(&mut hasher);
        if let Ok(metadata) = exe.metadata() {
            metadata.len().hash(&mut hasher);
            metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .hash(&mut hasher);
        }
        let path_hash = hasher.finish();
        let stem = exe
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("game")
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect::<String>();
        let out_path = cache_dir.join(format!("{stem}_{path_hash:016x}.png"));
        if std::fs::metadata(&out_path)
            .map(|metadata| metadata.is_file() && metadata.len() > 0)
            .unwrap_or(false)
        {
            return Ok(out_path.to_string_lossy().to_string());
        }

        let ps_script = r#"
Add-Type -AssemblyName System.Drawing
$code = @"
using System;
using System.Drawing;
using System.Runtime.InteropServices;

public static class ShellIconExtractor {
    [StructLayout(LayoutKind.Sequential)]
    public struct SIZE {
        public int cx;
        public int cy;
        public SIZE(int w, int h) { cx = w; cy = h; }
    }

    [ComImport]
    [InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    [Guid("bcc18b79-ba16-442f-80c4-8a59c30c463b")]
    public interface IShellItemImageFactory {
        void GetImage([In, MarshalAs(UnmanagedType.Struct)] SIZE size, [In] int flags, [Out] out IntPtr phbm);
    }

    [DllImport("shell32.dll", CharSet = CharSet.Unicode, PreserveSig = false)]
    public static extern void SHCreateItemFromParsingName(
        [In] string pszPath,
        [In] IntPtr pbc,
        [In, MarshalAs(UnmanagedType.LPStruct)] Guid riid,
        [Out, MarshalAs(UnmanagedType.Interface, IidParameterIndex = 2)] out IShellItemImageFactory ppv
    );

    [DllImport("gdi32.dll")]
    public static extern bool DeleteObject(IntPtr hObject);

    public static Bitmap GetHighResIcon(string path, int size) {
        Guid iid = new Guid("bcc18b79-ba16-442f-80c4-8a59c30c463b");
        IShellItemImageFactory factory;
        SHCreateItemFromParsingName(path, IntPtr.Zero, iid, out factory);
        IntPtr hBitmap = IntPtr.Zero;
        factory.GetImage(new SIZE(size, size), 0x05, out hBitmap);
        Marshal.ReleaseComObject(factory);
        if (hBitmap == IntPtr.Zero) return null;
        try {
            Bitmap tmp = Image.FromHbitmap(hBitmap);
            Bitmap bmp = new Bitmap(tmp.Width, tmp.Height, System.Drawing.Imaging.PixelFormat.Format32bppArgb);
            using (Graphics g = Graphics.FromImage(bmp)) {
                g.DrawImage(tmp, 0, 0);
            }
            tmp.Dispose();
            return bmp;
        } finally {
            DeleteObject(hBitmap);
        }
    }
}
"@
Add-Type -TypeDefinition $code -ReferencedAssemblies System.Drawing
$bmp = $null
try {
    $bmp = [ShellIconExtractor]::GetHighResIcon($env:ICON_SRC, 256)
} catch {}
if ($null -eq $bmp) {
    $icon = [System.Drawing.Icon]::ExtractAssociatedIcon($env:ICON_SRC)
    if ($null -ne $icon) {
        $bmp = $icon.ToBitmap()
        $icon.Dispose()
    }
}
if ($null -ne $bmp) {
    $bmp.Save($env:ICON_OUT, [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
    exit 0
}
exit 1
"#;

        let status = windows_ops::hidden_command("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command",
                ps_script,
            ])
            .env("ICON_SRC", &exe_path)
            .env("ICON_OUT", out_path.to_string_lossy().as_ref())
            .status()
            .map_err(|e| format!("Icon extraction failed: {e}"))?;

        if status.success() && out_path.exists() {
            Ok(out_path.to_string_lossy().to_string())
        } else {
            Err("No embedded icon found in this .exe".to_string())
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (app, exe_path);
        Err("Icon extraction is only supported on Windows.".to_string())
    }
}

#[tauri::command(async)]
fn add_or_update_game(
    app: AppHandle,
    mut game: GameEntry,
    playtime_edited: Option<bool>,
) -> Result<LauncherData, String> {
    let pm = app.state::<ProcessManager>();
    let _lifecycle = pm.lifecycle.lock().map_err(|e| e.to_string())?;
    game.id = game.id.trim().to_string();
    game.name = game.name.trim().to_string();
    game.exe_path = game.exe_path.trim().to_string();
    game.logo_path = game.logo_path.trim().to_string();
    game.args = game.args.trim().to_string();
    game.working_dir = game.working_dir.trim().to_string();
    game.tracked_exe_path = game.tracked_exe_path.trim().to_string();
    if game.name.is_empty() || game.exe_path.is_empty() {
        return Err("Game name and executable path are required.".to_string());
    }
    if game.id.is_empty() {
        game.id = generate_id();
    }

    let snapshot = app.state::<AppState>().update(|data| {
        if let Some(existing) = data.games.iter_mut().find(|g| g.id == game.id) {
            existing.apply_edit(game.clone(), playtime_edited.unwrap_or(false));
        } else {
            data.games.push(game.clone());
        }
        data.clone()
    })?;
    let _ = app.emit("library-updated", ());
    Ok(snapshot)
}

#[tauri::command(async)]
fn remove_game(app: AppHandle, game_id: String) -> Result<LauncherData, String> {
    let pm = app.state::<ProcessManager>();
    let _lifecycle = pm.lifecycle.lock().map_err(|e| e.to_string())?;
    if pm.info()?.game_id.as_deref() == Some(game_id.as_str()) {
        return Err("Stop the running game before removing it.".to_string());
    }
    if !data_snapshot(&app)?.games.iter().any(|g| g.id == game_id) {
        return Err("Game not found.".to_string());
    }

    let snapshot = app.state::<AppState>().update(|data| {
        data.games.retain(|g| g.id != game_id);
        data.clone()
    })?;
    let _ = app.emit("library-updated", ());
    Ok(snapshot)
}

#[tauri::command(async)]
fn save_settings(app: AppHandle, mut settings: Settings) -> Result<Settings, String> {
    if !settings.ui_volume.is_finite() || !(0.0..=1.0).contains(&settings.ui_volume) {
        return Err("UI volume must be between 0 and 1.".to_string());
    }
    let state = app.state::<AppState>();
    let _settings_guard = state.settings_update.lock().map_err(|e| e.to_string())?;
    let pm = app.state::<ProcessManager>();
    let _lifecycle = pm.lifecycle.lock().map_err(|e| e.to_string())?;
    // The OSD toggle is owned by toggle_rtss_osd; a settings save must never
    // revert it with a value the form does not know about.
    settings.osd_on = *state.osd_on.lock().map_err(|e| e.to_string())?;
    let previous = data_snapshot(&app)?.settings;
    let auto_start_changed = previous.auto_start != settings.auto_start;

    // Persist first: a Task Scheduler failure must never discard the other
    // settings the player just changed.
    state.update(|data| {
        data.settings = settings.clone();
    })?;
    let _ = app.emit("library-updated", ());

    if auto_start_changed {
        if let Err(e) = set_auto_start(settings.auto_start) {
            // Keep the stored flag honest: the Windows entry was not changed.
            let _ = state.update(|data| data.settings.auto_start = previous.auto_start);
            return Err(format!(
                "Settings saved, but the Windows startup entry could not be updated: {e}"
            ));
        }
    }
    Ok(settings)
}

#[tauri::command(async)]
fn get_active_session(app: AppHandle) -> Result<ActiveSessionInfo, String> {
    app.state::<ProcessManager>().info()
}

#[tauri::command(async)]
fn launch_game(app: AppHandle, game_id: String) -> Result<ActiveSessionInfo, String> {
    let result = process_mgr::launch_game(app.clone(), game_id)?;
    if let Err(e) = hide_bar_internal(&app, false) {
        emit_error(&app, e);
    }
    Ok(result)
}

#[tauri::command(async)]
fn switch_game(app: AppHandle, game_id: String) -> Result<ActiveSessionInfo, String> {
    let result = process_mgr::switch_to_game(app.clone(), game_id)?;
    if let Err(e) = hide_bar_internal(&app, false) {
        emit_error(&app, e);
    }
    Ok(result)
}

#[tauri::command(async)]
fn force_kill_game(app: AppHandle) -> Result<ActiveSessionInfo, String> {
    process_mgr::force_kill_current(app)
}

/// Sends Ctrl+Q to RTSS, which takes ~85 ms of sleeps, so this must never run
/// on the main thread. The new state is persisted so a restart agrees with RTSS.
#[tauri::command(async)]
fn toggle_rtss_osd(app: AppHandle) -> Result<bool, String> {
    windows_ops::send_ctrl_q()?;
    let state = app.state::<AppState>();
    let value = {
        let mut on = state.osd_on.lock().map_err(|e| e.to_string())?;
        *on = !*on;
        *on
    };
    if let Err(e) = persist_osd_state(&app, value) {
        emit_error(&app, e);
    }
    Ok(value)
}

#[tauri::command(async)]
fn get_osd_state(app: AppHandle) -> Result<bool, String> {
    let state = app.state::<AppState>();
    let on = state.osd_on.lock().map_err(|e| e.to_string())?;
    Ok(*on)
}

/// Stores the OSD flag in settings.json so it survives a restart.
fn persist_osd_state(app: &AppHandle, value: bool) -> Result<(), String> {
    app.state::<AppState>()
        .update(|data| data.settings.osd_on = value)
        .map_err(|e| format!("The OSD state could not be saved: {e}"))
}

#[tauri::command(async)]
fn bar_resize(
    app: AppHandle,
    game_count: usize,
    show_osd: bool,
    show_exit_tools: bool,
    show_kill: bool,
    modal_open: bool,
) {
    position_compact_bar(
        &app,
        game_count,
        show_osd,
        show_exit_tools,
        show_kill,
        modal_open,
    );
}

#[tauri::command(async)]
fn hide_bar(app: AppHandle) -> Result<(), String> {
    hide_bar_internal(&app, true)
}

#[tauri::command(async)]
fn hide_main_window(app: AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.hide();
    }
}

fn open_main_window(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.show();
        let _ = win.unminimize();
        let _ = win.set_focus();
    }
}

fn position_compact_bar(
    app: &AppHandle,
    game_count: usize,
    show_osd: bool,
    show_exit_tools: bool,
    show_kill: bool,
    modal_open: bool,
) {
    if let Some(bar) = app.get_webview_window("bar") {
        // Follow the display the bar is actually on; the primary monitor is the
        // wrong target on a multi-monitor desktop.
        let monitor = bar
            .current_monitor()
            .ok()
            .flatten()
            .or_else(|| bar.primary_monitor().ok().flatten());
        if let Some(monitor) = monitor {
            let m_pos = monitor.position();
            let m_size = monitor.size();
            let scale = monitor.scale_factor();

            let (final_logical_w, logical_h) = if modal_open {
                (310.0, 206.0)
            } else {
                let visible_games = game_count.min(6) as f64;
                let base_games_w = if visible_games <= 0.0 {
                    200.0
                } else {
                    visible_games * 84.0 + (visible_games - 1.0) * 12.0 + 20.0
                };
                let pill_count = show_osd as usize + show_exit_tools as usize + show_kill as usize;
                let actions_w = if pill_count > 0 { 148.0 } else { 0.0 };
                let w = (base_games_w + actions_w + 60.0).max(260.0);
                let max_w = (m_size.width as f64 / scale) - 48.0;
                let h = if pill_count >= 3 { 212.0 } else { 196.0 };
                (w.min(max_w), h)
            };

            let bar_w = (final_logical_w * scale) as u32;
            let bar_h = (logical_h * scale) as u32;
            let x = m_pos.x + ((m_size.width as i32) - (bar_w as i32)) / 2;
            let y = m_pos.y + (10.0 * scale) as i32;

            // Skip the Win32 resize/move (and the repaint it forces) when the
            // geometry is already correct.
            let target = (bar_w, bar_h, x, y);
            let state = app.state::<AppState>();
            if let Ok(geometry) = state.bar_geometry.lock() {
                if *geometry == Some(target) {
                    return;
                }
            }
            let resized = bar.set_size(PhysicalSize::new(bar_w, bar_h));
            let moved = bar.set_position(PhysicalPosition::new(x, y));
            if let Ok(mut geometry) = state.bar_geometry.lock() {
                *geometry = (resized.is_ok() && moved.is_ok()).then_some(target);
            };
        }
    }
}

/// Returns the overlay window, recreating it if it was destroyed (for example
/// by a display reset or a crash in the webview process). Without this the bar
/// could never be opened again for the rest of the session.
fn bar_window(app: &AppHandle) -> Result<(tauri::WebviewWindow, bool), String> {
    if let Some(bar) = app.get_webview_window("bar") {
        return Ok((bar, false));
    }
    let config = app
        .config()
        .app
        .windows
        .iter()
        .find(|window| window.label == "bar")
        .cloned()
        .ok_or_else(|| "The T-BAR overlay window is not configured.".to_string())?;
    let bar = tauri::WebviewWindowBuilder::from_config(app, &config)
        .and_then(|builder| builder.build())
        .map_err(|e| format!("Could not recreate the T-BAR overlay window: {e}"))?;
    if let Ok(mut geometry) = app.state::<AppState>().bar_geometry.lock() {
        *geometry = None;
    }
    attach_bar_close_handler(app, &bar);
    Ok((bar, true))
}

/// Closing the bar (Alt+F4, a stray window close, or the OS) must behave like
/// the normal hide path: resume the game and hand focus back to it.
fn attach_bar_close_handler(app: &AppHandle, bar: &tauri::WebviewWindow) {
    let handle = app.clone();
    bar.on_window_event(move |event| {
        if let WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            if let Err(e) = hide_bar_internal(&handle, true) {
                emit_error(&handle, e);
            }
        }
    });
}

fn show_bar_internal(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    let _operation = state.bar_operation.lock().map_err(|e| e.to_string())?;
    process_mgr::detect_and_attach_running_game(app)?;
    let pm = app.state::<ProcessManager>();
    let data = data_snapshot(app)?;
    let overlay_status = match app.state::<OverlayManager>().status(&data.settings) {
        Ok(status) => status,
        Err(e) => {
            emit_error(app, e);
            OverlayStatus::default()
        }
    };
    let show_kill = pm.info()?.running;

    #[cfg(target_os = "windows")]
    {
        let foreground = windows_ops::get_foreground_hwnd();
        *state.prev_hwnd.lock().map_err(|e| e.to_string())? = foreground;
    }

    pm.suspend_active_if_running(app)?;
    let show_result = (|| -> Result<(), String> {
        // The window must exist before it can be measured and positioned.
        let (bar, created) = bar_window(app)?;
        position_compact_bar(
            app,
            data.games.len(),
            overlay_status.rtss_running,
            overlay_status.owned_running,
            show_kill,
            false,
        );

        #[cfg(target_os = "windows")]
        {
            let hwnd = bar
                .hwnd()
                .map_err(|e| format!("Could not access the overlay window: {e}"))?;
            windows_ops::show_bar_and_focus(hwnd.0 as isize);
        }
        #[cfg(not(target_os = "windows"))]
        {
            bar.show().map_err(|e| e.to_string())?;
            bar.set_focus().map_err(|e| e.to_string())?;
        }
        *state.bar_visible.lock().map_err(|e| e.to_string())? = true;
        let _ = app.emit_to("bar", "bar-opened", ());
        if created {
            // A freshly created webview is still loading bar.html, so repeat the
            // open event once its scripts are listening.
            let handle = app.clone();
            std::thread::spawn(move || {
                std::thread::sleep(BAR_OPEN_REPLAY);
                let still_visible = handle
                    .state::<AppState>()
                    .bar_visible
                    .lock()
                    .map(|visible| *visible)
                    .unwrap_or(false);
                if still_visible {
                    let _ = handle.emit_to("bar", "bar-opened", ());
                }
            });
        }
        Ok(())
    })();

    if let Err(show_error) = show_result {
        if let Some(bar) = app.get_webview_window("bar") {
            #[cfg(target_os = "windows")]
            if let Ok(hwnd) = bar.hwnd() {
                windows_ops::hide_bar_hard(hwnd.0 as isize);
            }
            let _ = bar.hide();
        }
        return match pm.resume_if_suspended() {
            Ok(_) => Err(show_error),
            Err(resume_error) => Err(format!(
                "{show_error}; additionally could not resume the game: {resume_error}"
            )),
        };
    }
    Ok(())
}

fn hide_bar_internal(app: &AppHandle, restore_focus: bool) -> Result<(), String> {
    let state = app.state::<AppState>();
    let _operation = state.bar_operation.lock().map_err(|e| e.to_string())?;
    let pm = app.state::<ProcessManager>();

    let was_open = {
        let mut visible = state.bar_visible.lock().map_err(|e| e.to_string())?;
        let previous = *visible;
        *visible = false;
        previous
    };
    if let Some(bar) = app.get_webview_window("bar") {
        #[cfg(target_os = "windows")]
        if let Ok(hwnd) = bar.hwnd() {
            windows_ops::hide_bar_hard(hwnd.0 as isize);
        }
        let _ = bar.hide();
    }

    // Preserve the original focus sequence: hide, resume, then restore focus.
    let resume_result = pm.resume_if_suspended();
    if was_open && restore_focus {
        #[cfg(target_os = "windows")]
        {
            let previous = *state.prev_hwnd.lock().map_err(|e| e.to_string())?;
            windows_ops::restore_foreground_hwnd(previous);
        }
    }
    if let Err(resume_error) = resume_result {
        // The window is already hidden but the game was never resumed. Put the
        // bar back on screen and report it as visible again, otherwise the bar
        // stays logically open (frontend keeps its "open" state) while hidden.
        let mut shown_again = false;
        if let Some(bar) = app.get_webview_window("bar") {
            #[cfg(target_os = "windows")]
            if let Ok(hwnd) = bar.hwnd() {
                windows_ops::show_bar_and_focus(hwnd.0 as isize);
                shown_again = true;
            }
            if !shown_again {
                shown_again = bar.show().is_ok();
            }
        }
        if shown_again {
            if let Ok(mut visible) = state.bar_visible.lock() {
                *visible = true;
            }
        }
        return Err(resume_error);
    }
    Ok(())
}

/// How long the overlay's close animation is given to report back before the
/// native path closes the bar itself.
const BAR_CLOSE_FALLBACK: Duration = Duration::from_millis(450);
/// Grace period before replaying `bar-opened` to a freshly recreated webview.
const BAR_OPEN_REPLAY: Duration = Duration::from_millis(600);

fn toggle_bar(app: &AppHandle) {
    let is_open = app
        .state::<AppState>()
        .bar_visible
        .lock()
        .map(|visible| *visible)
        .unwrap_or(false);
    if is_open {
        let _ = app.emit_to("bar", "bar-close", ());
        // The frontend animates and then calls hide_bar. If that never happens
        // (wedged webview, crashed script) the game would stay paused behind an
        // invisible window, so fall back to closing it natively.
        let handle = app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(BAR_CLOSE_FALLBACK);
            let still_visible = handle
                .state::<AppState>()
                .bar_visible
                .lock()
                .map(|visible| *visible)
                .unwrap_or(false);
            if still_visible {
                if let Err(e) = hide_bar_internal(&handle, true) {
                    emit_error(&handle, e);
                }
            }
        });
    } else if let Err(e) = show_bar_internal(app) {
        open_main_window(app);
        emit_error(app, e);
    }
}

fn quit(app: &AppHandle) {
    let result = (|| {
        let pm = app.state::<ProcessManager>();
        let _lifecycle = pm.lifecycle.lock().map_err(|e| e.to_string())?;
        if pm.info()?.running {
            return Err(
                "Stop the running game before quitting so its playtime can be saved.".to_string(),
            );
        }
        app.state::<OverlayManager>().close_owned()
    })();
    if let Err(e) = result {
        open_main_window(app);
        emit_error(app, e);
        return;
    }
    app.exit(0);
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let args: Vec<String> = std::env::args().collect();
    let start_minimized = args.iter().any(|a| a == "--minimized");
    let app_state = match AppState::new() {
        Ok(state) => state,
        Err(e) => {
            windows_ops::show_startup_error(&e);
            return;
        }
    };

    install_panic_hook();

    // Config windows can load and invoke commands before setup() runs.
    // Every state they access must therefore be registered on the Builder.
    let app = tauri::Builder::default()
        .manage(app_state)
        .manage(OverlayManager::new())
        .manage(ProcessManager::new())
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            open_main_window(app);
        }))
        .plugin(tauri_plugin_dialog::init())
        .setup(move |app| {
            let open_item = MenuItem::with_id(app, "open_main", "Open T-BAR", true, None::<&str>)?;
            let bar_item =
                MenuItem::with_id(app, "toggle_bar", "Show / Hide Bar", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&open_item, &bar_item, &quit_item])?;
            let icon = app.default_window_icon().cloned().ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::NotFound, "Application icon is missing")
            })?;

            TrayIconBuilder::new()
                .icon(icon)
                .menu(&menu)
                .tooltip("T-BAR")
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "open_main" => open_main_window(app),
                    "toggle_bar" => toggle_bar(app),
                    "quit" => {
                        let app = app.clone();
                        std::thread::spawn(move || quit(&app));
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        open_main_window(tray.app_handle());
                    }
                })
                .build(app)?;

            if let Some(main_win) = app.get_webview_window("main") {
                let win_clone = main_win.clone();
                main_win.on_window_event(move |event| {
                    if let WindowEvent::CloseRequested { api, .. } = event {
                        api.prevent_close();
                        let _ = win_clone.hide();
                    }
                });
                if !start_minimized {
                    let _ = main_win.show();
                    let _ = main_win.set_focus();
                }
            }

            if let Some(bar) = app.get_webview_window("bar") {
                attach_bar_close_handler(app.handle(), &bar);
            }

            let handle = app.handle().clone();
            app.listen("home-button-toggle", move |_| {
                toggle_bar(&handle);
            });
            #[cfg(target_os = "windows")]
            gamepad::spawn_gamepad_listener(app.handle().clone());
            // Reconciles sessions whose watcher thread disappeared.
            process_mgr::spawn_watchdog(app.handle().clone());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_data,
            get_overlay_status,
            exit_overlay_tools,
            extract_exe_icon,
            add_or_update_game,
            remove_game,
            save_settings,
            get_active_session,
            launch_game,
            switch_game,
            force_kill_game,
            toggle_rtss_osd,
            get_osd_state,
            bar_resize,
            hide_bar,
            hide_main_window,
        ])
        .build(tauri::generate_context!());

    let app = match app {
        Ok(app) => app,
        Err(e) => {
            // A release build has no console, so this is the only visible report.
            windows_ops::show_startup_error(&format!("T-BAR could not start: {e}"));
            std::process::exit(1);
        }
    };

    app.run(|handle, event| match event {
        // Clean up before the event loop tears the windows down.
        tauri::RunEvent::ExitRequested { .. } => shutdown_cleanup(handle),
        // Last chance: never leave the game paused behind a closed app.
        tauri::RunEvent::Exit => handle.state::<ProcessManager>().resume_for_shutdown(),
        tauri::RunEvent::WindowEvent {
            label,
            event: WindowEvent::Destroyed,
            ..
        } if label == "bar" => {
            // The overlay vanished without going through hide_bar.
            if let Ok(mut visible) = handle.state::<AppState>().bar_visible.lock() {
                *visible = false;
            }
            if let Err(e) = handle.state::<ProcessManager>().resume_if_suspended() {
                eprintln!("Could not resume the game after the overlay closed: {e}");
            }
        }
        _ => {}
    });
}

/// Release builds run without a console (`windows_subsystem = "windows"`), so a
/// panic would otherwise end the process silently.
fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if !cfg!(debug_assertions) {
            windows_ops::show_error_box(
                "T-BAR stopped",
                &format!("T-BAR hit an unexpected error and has to close.\n\n{info}"),
            );
        }
        previous(info);
    }));
}

/// Best-effort cleanup on the way out: resume a paused game, close only the
/// overlay tools T-BAR started, and drop icons nothing references any more.
fn shutdown_cleanup(app: &AppHandle) {
    app.state::<ProcessManager>().resume_for_shutdown();
    if let Err(e) = app.state::<OverlayManager>().close_owned() {
        eprintln!("Could not close overlay tools on exit: {e}");
    }
    app.state::<AppState>().prune_icon_cache();
}
