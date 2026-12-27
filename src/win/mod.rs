//! Windows-only application shell (window, tray, GPU, message loop, XInput polling).

mod gfx;
mod ghelper_win;
mod icons;
mod launcher_view;
mod native_ops;
mod overlay;
mod overlay_view;
mod pickers;
mod single_instance;
mod tray;
mod wic;
pub mod window_main;

use std::time::{Duration, Instant};

use windows::core::{w, HSTRING};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MessageBoxW, MsgWaitForMultipleObjectsEx, PeekMessageW, TranslateMessage, MB_ICONERROR, MB_OK, MSG,
    MWMO_INPUTAVAILABLE, PM_REMOVE, QS_ALLINPUT, WM_QUIT,
};

use single_instance::Acquire;
use tbar::model::Library;
use tbar::storage::Storage;

struct ComGuard;

impl Drop for ComGuard {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

pub fn show_fatal(msg: &str) {
    unsafe {
        MessageBoxW(None, &HSTRING::from(msg), w!("T-BAR — internal error"), MB_OK | MB_ICONERROR);
    }
}

pub fn run() {
    let args = tbar::startup::StartupArgs::parse(std::env::args().skip(1));

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    // Main thread apartment for WIC (logo decoding) and IFileOpenDialog (Browse buttons).
    let com_guard = if unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok() { Some(ComGuard) } else { None };

    // Single instance: a second launch opens the Main Launcher of the first one and exits.
    let _guard = match single_instance::acquire() {
        Acquire::First(g) => g,
        Acquire::AlreadyRunning => {
            if !args.minimized {
                single_instance::notify_existing();
            }
            return;
        }
    };

    let (storage, lib, save_locked) = boot_storage();

    // Keep Task Scheduler auto-start synced off the main thread so spawning `schtasks`
    // never slows startup (skipping Cargo's target\debug or target\release folders).
    let auto_start = lib.settings.auto_start;
    std::thread::spawn(move || {
        if auto_start {
            if let Ok(cur_exe) = std::env::current_exe() {
                if !tbar::autostart::is_dev_target_path(&cur_exe) {
                    let _ = tbar::autostart::enable(&cur_exe);
                }
            }
        } else if tbar::autostart::is_enabled() {
            let _ = tbar::autostart::disable();
        }
    });

    // Crash recovery: auto-resume any game left suspended by a previous crash (identity checked).
    for outcome in native_ops::recover_journal_at_startup(storage.dir()) {
        match outcome {
            tbar::suspend_journal::RecoveryOutcome::ResumeFailed(entry, err) => {
                let msg = format!(
                    "Could not auto-resume a previously suspended game:\n\n{} (PID {})\n{err}\n\nThe recovery journal was kept intact.",
                    entry.exe_path, entry.pid
                );
                unsafe {
                    MessageBoxW(None, &HSTRING::from(&msg), w!("T-BAR — recovery problem"), MB_OK | MB_ICONERROR);
                }
            }
            tbar::suspend_journal::RecoveryOutcome::QuarantinedCorrupt(bad_path) => {
                let msg = format!(
                    "A corrupted suspend recovery journal was quarantined to:\n\n{}",
                    bad_path.display()
                );
                unsafe {
                    MessageBoxW(None, &HSTRING::from(&msg), w!("T-BAR — recovery warning"), MB_OK | MB_ICONERROR);
                }
            }
            _ => {}
        }
    }

    if let Err(e) = window_main::create(args.minimized, storage, lib, save_locked) {
        unsafe {
            MessageBoxW(None, &HSTRING::from(format!("T-BAR could not start:\n\n{e}")), w!("T-BAR"), MB_OK | MB_ICONERROR);
        }
        return;
    }

    let _ = overlay::create();

    message_loop();
    drop(com_guard);
}

/// Load (or create / migrate) the portable library right beside the running `T-BAR.exe`
/// (`<exe_dir>\games.json` + `<exe_dir>\icons_cache\`).
/// Returns `(storage, library, save_locked)`. When an existing `games.json` is damaged,
/// `save_locked = true` so T-BAR NEVER overwrites it with an empty library.
fn boot_storage() -> (Storage, Library, bool) {
    let storage = Storage::from_exe_dir()
        .or_else(|_| Storage::from_local_app_data())
        .unwrap_or_else(|_| Storage::new(std::env::temp_dir().join("com.local.tbar")));
    let _ = storage.ensure_icons_dir();
    // If `<exe_dir>\games.json` does not exist yet, import once from `%LOCALAPPDATA%\com.local.tbar`.
    let legacy = Storage::from_local_app_data().ok().map(|s| s.dir().to_path_buf());
    match storage.load_or_migrate(legacy.as_deref()) {
        Ok(loaded) => (storage, loaded.library, false),
        Err(e) => {
            let msg = e.to_string();
            unsafe {
                MessageBoxW(None, &HSTRING::from(&msg), w!("T-BAR — game library problem"), MB_OK | MB_ICONERROR);
            }
            (storage, Library::default(), true)
        }
    }
}

/// Message loop with **near-0% idle CPU**:
/// Blocks in `MsgWaitForMultipleObjectsEx` and wakes only for Windows messages or the
/// XInput poll timeout (20 ms so short Home/Guide taps are never missed).
/// During Dynamic Island open/close morphs, waits on the DXGI frame-latency object for 144 Hz pacing.
fn message_loop() {
    let mut msg = MSG::default();
    let mut last_pad_poll = Instant::now().checked_sub(Duration::from_secs(1)).unwrap_or_else(Instant::now);
    let mut last_bg_poll = Instant::now().checked_sub(Duration::from_secs(3)).unwrap_or_else(Instant::now);
    unsafe {
        'outer: loop {
            let animating = overlay::is_animating();
            let interval_dur = Duration::from_millis(tbar::gamepad::POLL_MS as u64);

            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    break 'outer;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            if last_pad_poll.elapsed() >= interval_dur {
                last_pad_poll = Instant::now();
                window_main::poll_gamepads();
            }

            if last_bg_poll.elapsed() >= Duration::from_secs(1) {
                last_bg_poll = Instant::now();
                window_main::poll_background();
            }

            if animating {
                overlay::wait_frame_handle_ms(16);
                overlay::tick_frame();
            } else {
                let remaining = interval_dur.saturating_sub(last_pad_poll.elapsed()).as_millis() as u32;
                let _ = MsgWaitForMultipleObjectsEx(None, remaining.max(1), QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            }
        }
    }
}
