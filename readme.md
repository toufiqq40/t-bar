# T-BAR

Ultra-lightweight native Windows 10/11 game launcher and controller-first Dynamic Island overlay bar, built in pure **Rust + Win32 + Direct2D / DirectWrite / DXGI / DirectComposition** (no Electron, no WebView2).

## Highlights

* **Native & lightweight** — Single portable `.exe`, hardware-accelerated Direct2D UI, \~0% idle CPU, releases GPU surfaces when hidden to tray.
* **Dynamic Island Game Bar** — Top-center per-pixel transparent overlay toggled via **controller Guide/Home short tap** (`< 600 ms`) or the system tray menu (`Show / Hide Bar`), with iOS-style underdamped spring animation.
* **Smart default focus** — Opening the Game Bar focuses the currently running game's icon automatically, or the first game icon when idle.
* **Middle-top Wi-Fi toggle** — Controller-, keyboard-, and mouse-navigable Wi-Fi pill in the Game Bar (**green** = ON, **red with slash** = OFF) powered by `netsh`.
* **RTSS + MSI Afterburner toggle** — Single `RTSS: ON / OFF` pill to launch **both** `MSIAfterburner.exe -m` and `RTSS.exe` together or exit both at once, plus automatic 60-second cleanup after exiting a game and `Ctrl + Q` OSD toggle.
* **Controller isolation across all screen modes** — Uses **Heartbeat Suspend** (`NtSuspendProcess` with a brief \~20 ms pulse every 4.2 s) so games don't read inputs while the Game Bar is open and Windows won't flag them as "Not Responding." Optional crash-safe **HidHide** integration with journal, detached watchdog, panic hook, and startup recovery for DirectInput/HID devices.
* **Game window auto-focus** — Grants foreground rights before launch and tracks descendant PIDs (handles launcher/bootstrap wrappers) so launched games come straight to the front like opening them manually.
* **Portable storage & smart Auto-Start** — Keeps `games.json` and `icons_cache\` right beside `T-BAR.exe`. Task Scheduler Auto-Start (`/RL HIGHEST`, no UAC prompt) automatically follows the executable whenever you move it.
* **Controller-first navigation** — Full XInput support (D-pad / Left Stick, `A` select, `B` back/hide, Guide short-tap overlay toggle), keyboard shortcuts, and synthesized PCM UI sound effects via `cpal`.

## Installation

1. Download **`T-BAR_0.1.exe`** from the [Releases](https://www.google.com/search?q=https%3A%2F%2Fgithub.com%2Ftoufiqq40%2Ft-bar%2Freleases) page.
2. Place it in its own folder, e.g. `C:\T-BAR\T-BAR.exe` (rename to `T-BAR.exe` if you prefer).
3. Run it as Administrator (required by its manifest for Task Scheduler Auto-Start, `netsh` Wi-Fi toggling, process tracking, and `NtSuspendProcess` / `NtResumeProcess`).
4. Optional: in **Settings**, enable **Auto-Start with Windows** and click **Save Settings**. If you later move the `.exe` to another folder, running it once updates the Task Scheduler entry automatically.

> **Optional HidHide setup:** If you also use [HidHide](https://www.google.com/search?q=https%3A%2F%2Fgithub.com%2Fnefarius%2FHidHide), check your controller in HidHide Configuration Client and leave **Enable device hiding** unchecked—T-BAR toggles it safely when the Game Bar opens/closes and automatically unhides it on exit, crash, or force-kill.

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

* `games.json` — Library entries, playtime, and settings.
* `icons_cache\` — Extracted circular game icons.
* `suspend_journal.json` / `hidhide_journal.json` — Temporary crash-recovery journals (automatically cleared on normal resume/close).

## Project layout

* `src/` — Pure, unit-tested core logic (storage, forms, launch plan, process tracking, overlay state, Wi-Fi/tools helpers, HidHide safety layer, audio synthesis, gamepad tracker, autostart).
* `src/win/` — Native Win32 shell (`window_main.rs`, `launcher_view.rs`, `overlay.rs`, `overlay_view.rs`, `gfx.rs`, `tray.rs`, `native_ops.rs`, `wic.rs`, `pickers.rs`, `icons.rs`, `single_instance.rs`, `selftest.rs`).
* `PROGRESS.md` — Detailed development log and changelog.