# T-BAR

A lightweight native Windows 10/11 (x64) game launcher and controller overlay written in Rust with Direct2D, DirectComposition, and XInput.

## Features

- **Main Launcher:** Game library grid with playtime tracking, Add/Edit/Remove modals, native file pickers, portable `games.json` + `icons_cache\` stored beside `T-BAR.exe`, and system-tray residency (close hides to tray).
- **Dynamic Island Overlay Bar:** Top-center transparent overlay (`WS_EX_TOPMOST | WS_EX_NOREDIRECTIONBITMAP`) toggled with a short **Guide/Home** tap (`< 600 ms`, polled every 20 ms for responsive detection) or from the tray menu. Uses heartbeat suspend (`NtSuspendProcess` + crash-safe `suspend_journal.json`) so controller input never leaks into a running game.
- **Auto-Detect Running Games:** Detects library games started outside T-BAR on Launcher open, on Game Bar open, and every 5 seconds in the background (even while hidden in the tray). Attaches playtime tracking and auto-launches MSI Afterburner minimized.
- **Automatic Uninstalled Game Cleanup:** Only when opening the Launcher or Game Bar, removes entries whose executable no longer exists on a mounted drive and deletes their cached PNG icon in `icons_cache\`, while preserving their playtime in `saved_playtime` (automatically restored if you re-add the game).
- **Automatic G-Helper AC Mode Switching:**
  - Switches G-Helper to **Turbo** (`Ctrl+Shift+Alt+F18`) when a library game is running on AC, saving the current AC mode from `%APPDATA%\GHelper\config.json`.
  - After the game closes, waits until CPU temperature stays **below 50 °C for 3 consecutive seconds**, then restores the saved mode (`F16` Silent / `F17` Balanced).
  - Never touches the battery profile. Handles AC loss/return mid-game, games started on battery, and games closed on battery.
  - Reads CPU temperature directly from ASUS ACPI (`\\.\ATKACPI`, `DSTS` `0x00120094`). A failed read resets the cooldown timer and is never treated as `< 50 °C`.
- **Hardware & System Controls:** MSI Afterburner / RTSS launch & auto-close (60 s after game exit), OSD toggle (`RTSSHooks64.dll` with `Ctrl+Q` fallback), Wi-Fi toggle (`wlanapi`), and Force Kill for stuck games.
- **Minimal Footprint:** Pure event-driven `MsgWaitForMultipleObjectsEx` loop, no audio stack, GPU icon caches and swap chains released while hidden, and atomic `games.json` writes.

## Build & Test

Requires Rust (Windows x64 MSVC toolchain):

```powershell
cargo test --lib
cargo build --release
```

The final binary is written to `target\release\T-BAR.exe`. Copy it into a dedicated folder (it stores `games.json` and `icons_cache\` next to the executable) rather than running Auto-Start from `target\release`.

## Layout

- `src/*.rs` — platform-independent core logic (state machines, G-Helper switching rules, storage, forms, gamepad tracker, launch validation, suspend journal) with unit tests.
- `src/win/*.rs` — thin Win32 shell (Direct2D/DirectComposition rendering, XInput loop, overlay hooks, G-Helper ACPI/power/hotkey helpers, tray, icon extraction).
