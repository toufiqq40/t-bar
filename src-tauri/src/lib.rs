mod gamepad;
mod process_mgr;
mod state;
mod windows_ops;

use process_mgr::{ActiveSessionInfo, ProcessManager};
use serde::Serialize;
use state::{generate_id, set_auto_start, AppState, GameEntry, LauncherData, Settings};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Listener, Manager, PhysicalPosition, PhysicalSize, WindowEvent};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, Serialize)]
pub struct OverlayStatus {
    pub msi_running: bool,
    pub rtss_running: bool,
}

#[tauri::command]
fn get_data(state: tauri::State<'_, AppState>) -> LauncherData {
    state.data.lock().unwrap().clone()
}

#[tauri::command]
fn get_overlay_status() -> OverlayStatus {
    let (msi_running, rtss_running) = windows_ops::get_overlay_tools_status();
    OverlayStatus {
        msi_running,
        rtss_running,
    }
}

#[tauri::command]
fn exit_msi_and_rtss() {
    windows_ops::close_afterburner_and_rtss();
}

#[tauri::command]
fn extract_exe_icon(state: tauri::State<'_, AppState>, exe_path: String) -> Result<String, String> {
    let exe = Path::new(&exe_path);
    if !exe.exists() {
        return Err("Executable not found.".to_string());
    }

    let base_dir = state.data_path.parent().unwrap_or_else(|| Path::new("."));
    let cache_dir = base_dir.join("icons_cache");
    std::fs::create_dir_all(&cache_dir).map_err(|e| format!("Could not create icons_cache: {e}"))?;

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

    let out_path = cache_dir.join(format!("{stem}.png"));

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

    let status = Command::new("powershell")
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
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map_err(|e| format!("Icon extraction failed: {e}"))?;

    if status.success() && out_path.exists() {
        Ok(out_path.to_string_lossy().to_string())
    } else {
        Err("No embedded icon found in this .exe".to_string())
    }
}

#[tauri::command]
fn add_or_update_game(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    mut game: GameEntry,
) -> Result<LauncherData, String> {
    if game.id.trim().is_empty() {
        game.id = generate_id();
    }
    let snapshot = {
        let mut data = state.data.lock().map_err(|e| e.to_string())?;
        if let Some(existing) = data.games.iter_mut().find(|g| g.id == game.id) {
            if game.last_played == 0 {
                game.last_played = existing.last_played;
            }
            *existing = game;
        } else {
            data.games.push(game);
        }
        data.clone()
    };
    state.save()?;
    let _ = app.emit("library-updated", ());
    Ok(snapshot)
}

#[tauri::command]
fn remove_game(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    game_id: String,
) -> Result<LauncherData, String> {
    let snapshot = {
        let mut data = state.data.lock().map_err(|e| e.to_string())?;
        data.games.retain(|g| g.id != game_id);
        data.clone()
    };
    state.save()?;
    let _ = app.emit("library-updated", ());
    Ok(snapshot)
}

#[tauri::command]
fn save_settings(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    mut settings: Settings,
) -> Result<Settings, String> {
    settings.rtss_osd_hotkey = "Ctrl+Q".to_string();
    set_auto_start(settings.auto_start)?;
    {
        let mut data = state.data.lock().map_err(|e| e.to_string())?;
        data.settings = settings.clone();
    }
    state.save()?;
    let _ = app.emit("library-updated", ());
    Ok(settings)
}

#[tauri::command]
fn get_active_session(pm: tauri::State<'_, ProcessManager>) -> ActiveSessionInfo {
    pm.info()
}

#[tauri::command]
fn launch_game(app: AppHandle, game_id: String) -> Result<ActiveSessionInfo, String> {
    let res = process_mgr::launch_game(app.clone(), game_id)?;
    hide_bar_internal(&app, false);
    Ok(res)
}

#[tauri::command]
fn switch_game(app: AppHandle, game_id: String) -> Result<ActiveSessionInfo, String> {
    let res = process_mgr::switch_to_game(app.clone(), game_id)?;
    hide_bar_internal(&app, false);
    Ok(res)
}

#[tauri::command]
fn force_kill_game(app: AppHandle) -> Result<ActiveSessionInfo, String> {
    process_mgr::force_kill_current(app)
}

#[tauri::command]
fn toggle_rtss_osd(state: tauri::State<'_, AppState>) -> Result<bool, String> {
    #[cfg(target_os = "windows")]
    windows_ops::send_ctrl_q()?;

    let mut on = state.osd_on.lock().map_err(|e| e.to_string())?;
    *on = !*on;
    Ok(*on)
}

#[tauri::command]
fn get_osd_state(state: tauri::State<'_, AppState>) -> bool {
    *state.osd_on.lock().unwrap()
}

#[tauri::command]
fn bar_resize(
    app: AppHandle,
    game_count: usize,
    show_osd: bool,
    show_exit_msi: bool,
    show_kill: bool,
    modal_open: bool,
) {
    position_compact_bar(&app, game_count, show_osd, show_exit_msi, show_kill, modal_open);
}

#[tauri::command]
fn hide_bar(app: AppHandle) {
    hide_bar_internal(&app, true);
}

#[tauri::command]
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
    show_exit_msi: bool,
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

                let mut pill_count = 0;
                if show_osd {
                    pill_count += 1;
                }
                if show_exit_msi {
                    pill_count += 1;
                }
                if show_kill {
                    pill_count += 1;
                }
                let actions_w = if pill_count > 0 { 148.0 } else { 0.0 };

                let chrome_w = 60.0;
                let w = (base_games_w + actions_w + chrome_w).max(260.0);
                let max_w = (m_size.width as f64 / scale) - 48.0;
                let h = if pill_count >= 3 { 212.0 } else { 196.0 };
                (w.min(max_w), h)
            };

            let bar_w = (final_logical_w * scale) as u32;
            let bar_h = (logical_h * scale) as u32;
            let margin_top = (10.0 * scale) as i32;

            let x = m_pos.x + ((m_size.width as i32) - (bar_w as i32)) / 2;
            let y = m_pos.y + margin_top;

            let _ = bar.set_size(PhysicalSize::new(bar_w, bar_h));
            let _ = bar.set_position(PhysicalPosition::new(x, y));
        }
    }
}

fn show_bar_internal(app: &AppHandle) {
    let state = app.state::<AppState>();
    let pm = app.state::<ProcessManager>();

    // Auto-detect games started outside T-BAR before suspending!
    process_mgr::detect_and_attach_running_game(app);

    let game_count = {
        let data = state.data.lock().unwrap();
        data.games.len()
    };
    let (msi_running, rtss_running) = windows_ops::get_overlay_tools_status();
    let show_kill = pm.info().running;

    #[cfg(target_os = "windows")]
    {
        let fg = windows_ops::get_foreground_hwnd();
        *state.prev_hwnd.lock().unwrap() = fg;
    }

    pm.suspend_active_if_running();

    position_compact_bar(
        app,
        game_count,
        rtss_running,
        msi_running || rtss_running,
        show_kill,
        false,
    );

    if let Some(bar) = app.get_webview_window("bar") {
        #[cfg(target_os = "windows")]
        if let Ok(hwnd) = bar.hwnd() {
            windows_ops::show_bar_and_focus(hwnd.0 as isize);
        }

        #[cfg(not(target_os = "windows"))]
        {
            let _ = bar.show();
            let _ = bar.set_focus();
        }

        *state.bar_visible.lock().unwrap() = true;
        let _ = app.emit_to("bar", "bar-opened", ());
    }
}

fn hide_bar_internal(app: &AppHandle, restore_focus: bool) {
    let state = app.state::<AppState>();
    let pm = app.state::<ProcessManager>();

    let was_open = {
        let mut vis = state.bar_visible.lock().unwrap();
        let prev = *vis;
        *vis = false;
        prev
    };

    if let Some(bar) = app.get_webview_window("bar") {
        #[cfg(target_os = "windows")]
        if let Ok(hwnd) = bar.hwnd() {
            windows_ops::hide_bar_hard(hwnd.0 as isize);
        }
        let _ = bar.hide();
    }

    pm.resume_if_suspended();

    if was_open && restore_focus {
        #[cfg(target_os = "windows")]
        {
            let prev = *state.prev_hwnd.lock().unwrap();
            windows_ops::restore_foreground_hwnd(prev);
        }
    }
}

fn toggle_bar(app: &AppHandle) {
    let is_open = {
        let state = app.state::<AppState>();
        let open = *state.bar_visible.lock().unwrap();
        open
    };
    if is_open {
        let _ = app.emit_to("bar", "bar-close", ());
    } else {
        show_bar_internal(app);
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let args: Vec<String> = std::env::args().collect();
    let start_minimized = args.iter().any(|a| a == "--minimized");

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            open_main_window(app);
        }))
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState::new())
        .manage(ProcessManager::new())
        .setup(move |app| {
            let open_item = MenuItem::with_id(app, "open_main", "Open T-BAR", true, None::<&str>)?;
            let bar_item = MenuItem::with_id(app, "toggle_bar", "Show / Hide Bar", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&open_item, &bar_item, &quit_item])?;

            TrayIconBuilder::new()
                .icon(app.default_window_icon().unwrap().clone())
                .menu(&menu)
                .tooltip("T-BAR")
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "open_main" => open_main_window(app),
                    "toggle_bar" => toggle_bar(app),
                    "quit" => {
                        let pm = app.state::<ProcessManager>();
                        pm.resume_if_suspended();
                        app.exit(0);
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

            let handle = app.handle().clone();
            app.listen("home-button-toggle", move |_| {
                toggle_bar(&handle);
            });

            gamepad::spawn_gamepad_listener(app.handle().clone());

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_data,
            get_overlay_status,
            exit_msi_and_rtss,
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
        .run(tauri::generate_context!())
        .expect("error while running T-BAR");
}
