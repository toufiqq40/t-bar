#[cfg(target_os = "windows")]
mod gamepad;
#[cfg(target_os = "windows")]
mod native_window;
#[cfg(target_os = "windows")]
mod native_forms;
#[cfg(target_os = "windows")]
mod native_images;
#[cfg(target_os = "windows")]
mod native_overlay;
mod launch_plan;
mod overlay;
mod process_mgr;
mod session_clock;
mod state;
mod suspend_journal;
mod windows_ops;

use overlay::{OverlayManager, OverlayStatus};
use process_mgr::{ActiveSessionInfo, ProcessManager};
use state::{generate_id, set_auto_start, AppState, GameEntry, LauncherData, Settings, UiEvent};
#[cfg(target_os = "windows")]
use std::path::Path;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Listener, Manager, PhysicalPosition, PhysicalSize};

fn emit_error(app: &AppHandle, message: impl Into<String>) {
    let message = message.into();
    let _ = app.emit("app-error", message.clone());
    app.state::<AppState>().notify_ui(UiEvent::AppError(message));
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
    let close_error = data_snapshot(&app)
        .and_then(|data| overlay.close_owned(&data.settings))
        .err();
    let status = data_snapshot(&app).and_then(|data| overlay.status(&data.settings));
    match status {
        Ok(status) => {
            let _ = app.emit("overlay-status-changed", status.clone());
            app.state::<AppState>()
                .notify_ui(UiEvent::OverlayStatusChanged);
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

/// True when `path` begins with the complete 8-byte PNG signature. A
/// nonzero size alone is not enough: a partially written extraction must
/// never pass as a valid cached icon.
#[cfg(any(test, target_os = "windows"))]
fn is_valid_png(path: &std::path::Path) -> bool {
    use std::io::Read;
    const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut header = [0u8; 8];
    match std::fs::File::open(path) {
        Ok(mut file) => file.read_exact(&mut header).is_ok() && header == PNG_SIGNATURE,
        Err(_) => false,
    }
}

#[tauri::command(async)]
fn extract_exe_icon(app: AppHandle, exe_path: String) -> Result<String, String> {
    #[cfg(target_os = "windows")]
    {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};
        use std::sync::atomic::{AtomicU64, Ordering};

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
        if out_path.exists() {
            if is_valid_png(&out_path) {
                return Ok(out_path.to_string_lossy().to_string());
            }
            // Partial or corrupt entry from an earlier failed extraction:
            // never treat it as a valid cached icon.
            let _ = std::fs::remove_file(&out_path);
        }

        // Extract to a temporary file and publish it atomically so a failed
        // extraction can never leave a partial file at the final cache path.
        static ICON_TMP_SEQ: AtomicU64 = AtomicU64::new(0);
        let tmp_path = cache_dir.join(format!(
            "{stem}_{path_hash:016x}.{}.{}.tmp",
            std::process::id(),
            ICON_TMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));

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

        let status = match windows_ops::hidden_command("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command",
                ps_script,
            ])
            .env("ICON_SRC", &exe_path)
            .env("ICON_OUT", tmp_path.to_string_lossy().as_ref())
            .status()
        {
            Ok(status) => status,
            Err(e) => {
                let _ = std::fs::remove_file(&tmp_path);
                return Err(format!("Icon extraction failed: {e}"));
            }
        };

        if !status.success() {
            let _ = std::fs::remove_file(&tmp_path);
            return Err("No embedded icon found in this .exe".to_string());
        }
        if !is_valid_png(&tmp_path) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err("Icon extraction did not produce a valid PNG.".to_string());
        }
        match std::fs::rename(&tmp_path, &out_path) {
            Ok(()) => Ok(out_path.to_string_lossy().to_string()),
            Err(rename_error) => {
                let _ = std::fs::remove_file(&tmp_path);
                // Another extraction may have published the same entry first.
                if is_valid_png(&out_path) {
                    Ok(out_path.to_string_lossy().to_string())
                } else {
                    Err(format!("Could not store the extracted icon: {rename_error}"))
                }
            }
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
    app.state::<AppState>().notify_ui(UiEvent::LibraryUpdated);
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
    app.state::<AppState>().notify_ui(UiEvent::LibraryUpdated);
    Ok(snapshot)
}

#[tauri::command(async)]
fn save_settings(app: AppHandle, settings: Settings) -> Result<Settings, String> {
    if !settings.ui_volume.is_finite() || !(0.0..=1.0).contains(&settings.ui_volume) {
        return Err("UI volume must be between 0 and 1.".to_string());
    }
    let state = app.state::<AppState>();
    let _settings_guard = state.settings_update.lock().map_err(|e| e.to_string())?;
    let pm = app.state::<ProcessManager>();
    let _lifecycle = pm.lifecycle.lock().map_err(|e| e.to_string())?;
    let previous = data_snapshot(&app)?.settings;
    let auto_start_changed = previous.auto_start != settings.auto_start;

    if auto_start_changed {
        set_auto_start(settings.auto_start)?;
    }
    if let Err(save_error) = state.update(|data| {
        data.settings = settings.clone();
    }) {
        if auto_start_changed {
            if let Err(rollback_error) = set_auto_start(previous.auto_start) {
                return Err(format!(
                    "{save_error}; additionally could not restore the previous startup setting: {rollback_error}"
                ));
            }
        }
        return Err(save_error);
    }

    let _ = app.emit("library-updated", ());
    app.state::<AppState>().notify_ui(UiEvent::LibraryUpdated);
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

/// Runs on the async runtime (not the UI thread): send_ctrl_q deliberately
/// sleeps while the key sequence plays out, and the sequence itself is
/// serialized by a dedicated mutex inside send_ctrl_q.
#[tauri::command(async)]
fn toggle_rtss_osd(app: AppHandle) -> Result<bool, String> {
    windows_ops::send_ctrl_q()?;
    let state = app.state::<AppState>();
    let mut on = state.osd_on.lock().map_err(|e| e.to_string())?;
    *on = !*on;
    Ok(*on)
}

#[tauri::command]
fn get_osd_state(state: tauri::State<'_, AppState>) -> Result<bool, String> {
    let on = state.osd_on.lock().map_err(|e| e.to_string())?;
    Ok(*on)
}

#[tauri::command]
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

#[tauri::command]
fn hide_bar(app: AppHandle) -> Result<(), String> {
    hide_bar_internal(&app, true)
}

#[tauri::command]
fn hide_main_window(_app: AppHandle) {
    #[cfg(target_os = "windows")]
    native_window::hide();
}

fn open_main_window(_app: &AppHandle) {
    #[cfg(target_os = "windows")]
    native_window::show();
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
        if let Ok(Some(monitor)) = bar.primary_monitor() {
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
        position_compact_bar(
            app,
            data.games.len(),
            overlay_status.rtss_running,
            overlay_status.owned_running,
            show_kill,
            false,
        );

        if let Some(bar) = app.get_webview_window("bar") {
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
            let _ = app.emit_to("bar", "bar-opened", ());
        } else {
            #[cfg(target_os = "windows")]
            native_overlay::show()?;
            #[cfg(not(target_os = "windows"))]
            return Err("The T-BAR overlay window is unavailable.".to_string());
        }
        *state.bar_visible.lock().map_err(|e| e.to_string())? = true;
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
        return match pm.resume_if_suspended(app) {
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
    } else {
        #[cfg(target_os = "windows")]
        native_overlay::hide();
    }

    // Preserve the original focus sequence: hide, resume, then restore focus.
    let resume_result = pm.resume_if_suspended(app);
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
        } else {
            #[cfg(target_os = "windows")]
            {
                shown_again = native_overlay::show().is_ok();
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

fn toggle_bar(app: &AppHandle) {
    #[cfg(target_os = "windows")]
    if app.get_webview_window("bar").is_none() {
        let is_open = app
            .state::<AppState>()
            .bar_visible
            .lock()
            .map(|visible| *visible)
            .unwrap_or(false);
        if is_open {
            if let Err(error) = hide_bar_internal(app, true) {
                emit_error(app, error);
            }
        } else if let Err(error) = show_bar_internal(app) {
            open_main_window(app);
            emit_error(app, error);
        }
        return;
    }
    let is_open = app
        .state::<AppState>()
        .bar_visible
        .lock()
        .map(|visible| *visible)
        .unwrap_or(false);
    if is_open {
        let _ = app.emit_to("bar", "bar-close", ());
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
        let data = data_snapshot(app)?;
        app.state::<OverlayManager>().close_owned(&data.settings)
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
    let start_with_native_hud = args.iter().any(|a| a == "--show-native-hud");
    let app_state = match AppState::new() {
        Ok(state) => state,
        Err(e) => {
            windows_ops::show_startup_error(&e);
            return;
        }
    };

    // Resume anything a previous run froze before the UI appears. A hard
    // kill (Task Manager) runs no code at all at the moment of death, so
    // this startup pass is the only recovery it can ever get.
    suspend_journal::set_path(&app_state.data_path);
    let recovery = suspend_journal::recover_from_journal();
    for error in &recovery.errors {
        eprintln!("Could not resume a frozen process on startup: {error}");
    }

    // Best-effort unfreeze if the app dies from a main-thread panic.
    // Background-thread panics leave T-BAR running, so unfreezing there
    // would desync the pause state — only the main thread may recover.
    let main_thread = std::thread::current().id();
    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if std::thread::current().id() == main_thread {
            let _ = suspend_journal::recover_from_journal();
        }
        previous_hook(info);
    }));

    // Config windows can load and invoke commands before setup() runs.
    // Every state they access must therefore be registered on the Builder.
    tauri::Builder::default()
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

            #[cfg(target_os = "windows")]
            {
                native_window::create(app.handle().clone()).map_err(std::io::Error::other)?;
                if start_with_native_hud {
                    toggle_bar(app.handle());
                } else if !start_minimized {
                    native_window::show();
                }
            }

            let handle = app.handle().clone();
            app.listen("home-button-toggle", move |_| {
                toggle_bar(&handle);
            });
            #[cfg(target_os = "windows")]
            gamepad::spawn_gamepad_listener(app.handle().clone());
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
        .build(tauri::generate_context!())
        .expect("error while running T-BAR")
        .run(|_app, event| {
            // ExitRequested can be cancelled by a handler, which would
            // unfreeze the game while the app keeps running; only the
            // final Exit is safe. quit() already refuses to exit with a
            // game running, so this is normally a no-op.
            if let tauri::RunEvent::Exit = event {
                let _ = suspend_journal::recover_from_journal();
            }
        });
}

#[cfg(test)]
mod icon_cache_tests {
    use super::is_valid_png;
    use std::path::PathBuf;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tbar-icon-cache-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir.join(name)
    }

    #[test]
    fn accepts_a_file_with_the_png_signature() {
        let path = scratch("valid.png");
        std::fs::write(&path, [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0])
            .expect("write");
        assert!(is_valid_png(&path));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn rejects_a_nonempty_file_that_is_not_a_png() {
        let path = scratch("garbage.png");
        std::fs::write(&path, b"<html>partial junk</html>").expect("write");
        assert!(
            !is_valid_png(&path),
            "a nonempty partial file must not pass as a cached icon"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn rejects_empty_and_truncated_files() {
        let empty = scratch("empty.png");
        std::fs::write(&empty, b"").expect("write");
        assert!(!is_valid_png(&empty));
        let _ = std::fs::remove_file(&empty);

        let truncated = scratch("truncated.png");
        std::fs::write(&truncated, [0x89, b'P', b'N']).expect("write");
        assert!(!is_valid_png(&truncated));
        let _ = std::fs::remove_file(&truncated);
    }

    #[test]
    fn rejects_a_missing_file() {
        assert!(!is_valid_png(&scratch("missing.png")));
    }
}
