# T-BAR — Progress & Changelog

Pure native Rust · Win32 + Direct2D / DirectWrite / DXGI / DirectComposition · no WebView2 · 144 Hz morph animations.

## Milestone status

| # | Milestone | Status |
|---|-----------|--------|
| 1 | Skeleton & 144 Hz proof | ✅ Complete |
| 2 | Portable storage, icons & settings backend | ✅ Complete |
| 3 | Process control, session tracking & gamepad backend | ✅ Complete |
| 4 | Main Launcher native UI | ✅ Complete |
| 5 | Overlay Bar UI & Dynamic Island | ✅ Complete |
| 6 | Release hardening, tray/focus/Wi-Fi/RTSS/heartbeat, audio & Auto-Start fixes | ✅ Complete (`v0.1.0`) |

## What's implemented (current state)

### Core Launcher & Storage
- **Portable storage beside `T-BAR.exe`**: `<exe_dir>\games.json` and `<exe_dir>\icons_cache\` (with one-time migration from `%LOCALAPPDATA%\com.local.tbar` if missing, and `save_locked` protection if an existing file is unreadable).
- **Game launch & safe switching** (`src/launch_plan.rs`, `src/process_mgr.rs`): validates `.exe`, working dir, and optional tracked `.exe` before stopping any active session. Tracks bootstrap handoffs (`200 ms` poll, `120 s` handoff timeout), records exact playtime every `10 s` and on exit/Force Kill.
- **Game window auto-focus** (`src/process_mgr.rs`, `src/win/window_main.rs`): calls `AllowSetForegroundWindow(ASFW_ANY)` before spawning, walks descendant PID trees (handles launcher/bootstrap games such as UE shipping binaries), skips `WS_EX_TOOLWINDOW` and tiny helper windows (`< 120×80`), and focuses the largest visible unowned window.
- **UI & Audio** (`src/win/launcher_view.rs`, `src/win/wic.rs`, `src/audio.rs`): Direct2D dark theme, native `IFileOpenDialog` pickers, WIC cover-crop `128×128` circular icons, lazy `cpal` PCM UI sounds (respects mute/volume, recovers after audio device changes, releases stream when idle/hidden so Windows can sleep), full keyboard + XInput navigation.
- **Single instance & elevated UIPI safety** (`src/win/single_instance.rs`, `src/win/window_main.rs`): `ChangeWindowMessageFilterEx(..., MSGFLT_ALLOW, None)` allows `TaskbarCreated` and `WM_TBAR_SHOW` through UIPI so second launches and Explorer restarts reach the elevated app cleanly.

### System Tray
- **Reliable registration** (`src/win/tray.rs`, `src/win/window_main.rs`): uses `NIF_MESSAGE | NIF_ICON | NIF_TIP` (standard callback `lParam` packing without `NIF_SHOWTIP`/`NOTIFYICON_VERSION_4` mismatch), falls back from `NIM_ADD` → `NIM_MODIFY` → `NIM_DELETE` + `NIM_ADD` to clear stale elevated entries, validates `HICON` / `CreateBitmap` mask with `IDI_APPLICATION` fallback, retries up to 15 times if Explorer isn't ready at logon, and updates `tray_ok` on `TaskbarCreated`.

### Dynamic Island Game Bar (Overlay)
- **144 Hz DirectComposition pill** (`src/overlay_state.rs`, `src/win/overlay.rs`, `src/win/overlay_view.rs`): top-center per-pixel alpha pill with underdamped iOS-style spring morph (`420 ms` open / `280 ms` close), layered shadows, content fade/scale, and GPU surface reset on `begin()` / `end_and_present()` errors (survives resolution/display changes).
- **Default focus on every open**: resets focus to `OverlayZone::Games` on the currently running game's icon (after `auto_detect_running_game()`), or index `0` (first game icon) when no game is running.
- **Middle-top Wi-Fi toggle** (`src/overlay_tools.rs`, `src/win/overlay.rs`, `src/win/overlay_view.rs`):
  - Full controller/keyboard/mouse navigation via `OverlayZone::Wifi` (**Up** from Games/Actions, **Down** to return, **Tab** cycles `Games → Actions → Wifi`, **A / Enter / Space** or click toggles).
  - Unmistakable state colors: **green** (`#4ade80`) when ON, **red with slash** (`#f87171`) when OFF, **muted slate** while checking/unknown, with RGB focus ring when selected.
  - Robust `netsh interface show interface` parsing (supports adapter names containing spaces) and immediate UI repaint via `WM_OVERLAY_REFRESH` (`WM_APP + 10`) when background work completes.
- **RTSS & MSI Afterburner toggle** (`src/overlay_state.rs`, `src/overlay_tools.rs`, `src/win/overlay.rs`): replaces `Exit Tools` with `RTSS: ON / OFF`, launching **both** `MSIAfterburner.exe -m` and `RTSS.exe` (with `.current_dir(parent)`) or killing **both** together. Auto-close after `60 s` post-game exit runs on a background thread so `taskkill` never stalls the UI loop.
- **Controller isolation (no "Not Responding")**:
  - **Heartbeat Suspend** (`src/win/overlay.rs`, `src/win/native_ops.rs`): suspends the active game via `NtSuspendProcess` + `suspend_journal.json` while the Game Bar is open to block XInput across fullscreen, borderless, and windowed modes, pulsing `NtResumeProcess` for **~20 ms every 4200 ms** (800 ms safety buffer under Windows' `5000 ms` ghost-window timeout). Releases confirm buttons before restoring foreground focus on close.
  - **Sound button & audio stream hardening** (`src/win/window_main.rs`, `src/audio.rs`): toggling the top-bar Sound button no longer clears `settings_form.dirty` (unsaved Settings edits are preserved); `cpal` output stream automatically rebuilds after audio device changes/errors and releases when idle (3 s) or hidden so it never blocks Windows sleep.
  - **HidHide removed & comments cleaned** (`src/lib.rs`, `src/main.rs`, `src/win/mod.rs`, `src/win/overlay.rs`, `src/state.rs`, `src/storage.rs`): removed `src/hidhide.rs` and all HidHide hooks/PowerShell watchdogs now that the 4.2 s Heartbeat Suspend handles controller isolation cleanly; updated outdated comments in `state.rs` and `storage.rs`.

### Auto-Start with Windows
- **Follows the moved EXE automatically** (`src/autostart.rs`, `src/win/mod.rs`, `src/win/window_main.rs`): uses Task Scheduler (`/SC ONLOGON /RL HIGHEST /TR "\"<exe>\" --minimized"`) so elevated startup works without UAC prompts. Refuses to register from Cargo `target\debug` or `target\release` build directories. On every startup with `auto_start` enabled outside a build folder, automatically re-registers the task to `std::env::current_exe()` so moving `T-BAR.exe` (e.g. to `C:\T-BAR\T-BAR.exe`) updates Auto-Start automatically.

### Codebase Cleanup & Verification
- Removed 9 unused dead files from `src/win/`: `gamepad.rs`, `overlay_tools.rs`, `process_mgr.rs`, `scene.rs`, `selftest3.rs`, `selftest_m3.rs`, `sessions.rs`, `sysinfo.rs`, and `windows_ops.rs`.
- Switched `window_main::with_gfx` to `try_borrow()` / `try_borrow_mut()` to eliminate re-entrant `RefCell` panic risk.
- Verified all 37 `.rs` files are wired cleanly into `src/lib.rs` / `src/win/mod.rs` with zero syntax/delimiter errors.
