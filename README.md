# T-BAR

Ultra-lightweight native Windows 10/11 game launcher and controller-first Dynamic Island overlay bar, built in pure **Rust + Win32 + Direct2D / DirectWrite / DXGI / DirectComposition** (no Electron, no WebView2).

## Highlights

- **Native & lightweight** — Single portable `.exe`, hardware-accelerated Direct2D UI, ~0% idle CPU, releases GPU surfaces when hidden to tray.
- **Dynamic Island Game Bar** — Top-center per-pixel transparent overlay toggled via **controller Guide/Home short tap** (`< 600 ms`) or the system tray menu (`Show / Hide Bar`), with iOS-style underdamped spring animation.
- **Smart default focus** — Opening the Game Bar focuses the currently running game's icon automatically, or the first game icon when idle.
- **Middle-top Wi-Fi toggle** — Controller-, keyboard-, and mouse-navigable Wi-Fi pill in the Game Bar (**green** = ON, **red with slash** = OFF) powered by the Native Wifi API (`wlanapi.dll`), toggling the software radio while keeping Wi-Fi visible in the taskbar / Quick Settings.
- **RTSS + MSI Afterburner toggle** — Smart action pills (`OSD: ON / OFF` only when a game and `RTSS.exe` are running; `RTSS: ON / OFF` when a game is running or tools are still open, including the 60 s post-game countdown). Launches **both** `MSIAfterburner.exe -m` and `RTSS.exe` together or exits both at once with retry-based polling, respects manual stop across Force Kill / auto-detect (plus a 5 s post-kill cooldown), and toggles OSD via `Ctrl + Q`.
- **Controller isolation across all screen modes** — Uses **Heartbeat Suspend** (`NtSuspendProcess` with a brief ~20 ms pulse every 4.2 s) so games don't read inputs while the Game Bar is open and Windows won't flag them as "Not Responding." Crash-safe `suspend_journal.json` ensures suspended games are always resumed on exit or restart.
- **Fullscreen-safe focus & dynamic keyboard control** — Keeps `WS_EX_NOACTIVATE` + `SW_SHOWNOACTIVATE` on frame 0 and whenever a game is running so fullscreen games never minimize; removes `WS_EX_NOACTIVATE` and takes focus on the desktop when idle for full keyboard control. Temporary low-level hooks (`WH_MOUSE_LL` / `WH_KEYBOARD_LL`) active only while open close the bar on outside clicks or `Esc`.
- **Game window auto-focus** — Grants foreground rights before launch and tracks descendant PIDs (handles launcher/bootstrap wrappers) so launched games come straight to the front like opening them manually.
- **Portable storage & smart Auto-Start** — Keeps `games.json` and `icons_cache\` right beside `T-BAR.exe`. Task Scheduler Auto-Start (`/RL HIGHEST`, no UAC prompt) automatically follows the executable whenever you move it.
- **Controller-first navigation** — Full XInput support (D-pad / Left Stick, `A` select, `B` back/hide, Guide short-tap overlay toggle), keyboard shortcuts, and synthesized PCM UI sound effects via `cpal`.

## Installation

1. Download **`T-BAR_0.1.exe`** from the [Releases](https://github.com/toufiqq40/t-bar/releases) page.
2. Place it in its own folder, e.g. `C:\T-BAR\T-BAR.exe` (rename to `T-BAR.exe` if you prefer).
3. Run it as Administrator (required by its manifest for Task Scheduler Auto-Start, `netsh` Wi-Fi toggling, process tracking, and `NtSuspendProcess` / `NtResumeProcess`).
4. Optional: in **Settings**, enable **Auto-Start with Windows** and click **Save Settings**. If you later move the `.exe` to another folder, running it once updates the Task Scheduler entry automatically.


## Controls

| Action | Controller | Keyboard | Mouse |
| :--- | :--- | :--- | :--- |
| Toggle Game Bar | Guide / Home short tap | — | Tray icon → **Show / Hide Bar** |
| Move focus | D-pad / Left Stick | Arrow keys / `Tab` | Hover |
| Focus Wi-Fi pill | **Up** from Games / Actions | **Up** / `Tab` | Hover |
| Select / Launch / Toggle | `A` | `Enter` / `Space` | Click |
| Back / Close / Hide to tray | `B` | `Esc` | Click outside pill |

## Building from source

Requires Windows 10/11 (x64) and Rust (MSVC toolchain).

```powershell
cargo test --lib
cargo build --release
```

The release binary is output to `target\release\T-BAR.exe`.

## Data files

T-BAR stores its configuration right beside the running executable:

- `games.json` — Library entries, playtime, and settings.
- `icons_cache\` — Extracted circular game icons.
- `suspend_journal.json` — Temporary crash-recovery journal (automatically cleared on normal resume/close).

## Project layout

- `src/` — Pure, unit-tested core logic (storage, forms, launch plan, process tracking, overlay state, Wi-Fi/tools helpers, audio synthesis, gamepad tracker, autostart).
- `src/win/` — Native Win32 shell (`window_main.rs`, `launcher_view.rs`, `overlay.rs`, `overlay_view.rs`, `gfx.rs`, `tray.rs`, `native_ops.rs`, `wic.rs`, `pickers.rs`, `icons.rs`, `single_instance.rs`, `selftest.rs`).
- `PROGRESS.md` — Detailed development log and changelog.
