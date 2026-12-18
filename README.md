# T-BAR

A Tauri 2 / vanilla JavaScript Windows game launcher with a controller-driven overlay, playtime tracking, and optional MSI Afterburner / RTSS integration.

## Development

Install Node.js, Rust, and the [Tauri Windows prerequisites](https://v2.tauri.app/start/prerequisites/), then run:

```sh
npm ci
npm run dev
```

```sh
npm run check                           # JavaScript syntax checks and tests
cargo test --locked --manifest-path src-tauri/Cargo.toml
npm run build
```

Native process detection, suspend/resume, Force Kill, and separate-executable tracking require Windows. The application currently requests administrator privileges for process control and elevated startup-task registration; this is deliberate, because T-BAR is used for single-player offline games that are themselves started elevated. Nothing in T-BAR is designed around third-party launchers, online games, or anti-cheat.

## Storage and migration

The library and settings live in the per-user local application-data directory:

- **Windows:** `%LOCALAPPDATA%\com.local.tbar\games.json`
- Extracted icons use the per-user cache directory, under `com.local.tbar\icons_cache` (also under `%LOCALAPPDATA%` on Windows).

On first use, if no per-user library exists, T-BAR imports `games.json` from beside the executable. Referenced icons in the old `icons_cache` directory are copied and their paths updated. The original library and icons are **not deleted or changed**. A per-user library always takes precedence; invalid existing data produces an error instead of being replaced with an empty library.

## Games that use a launcher or bootstrap executable

In **Add Game / Edit Game**:

- **Game Executable:** the executable to launch.
- **Actual Game Executable:** optionally select the actual game process if the executable above starts it and exits. Leave blank for games that run directly.

T-BAR matches the actual game's full executable path, not just its filename. It keeps the session alive when the bootstrap exits, transfers overlay pause/resume to the actual game, and saves playtime when that game exits. Force Kill and switching use the tracked process and retain the original launcher identity for cleanup. Opening the overlay can also attach to an already-running actual game.

The target must not already be running when launching a new session. If it never appears within 120 unpaused seconds after the bootstrap exits, T-BAR reports the failed handoff and ends the session. A launcher that stays alive is monitored until the target appears. Target detection starts at 100 ms and backs off to one poll per second, so a slow launcher is not scanned five times a second for two minutes. Select the long-lived game executable, not another short-lived bootstrap.

## Safety and regression checks

- Switching validates the target's executable, working directory, launch arguments, and optional actual-game path **before** stopping the current game. OS-level launch failures can still occur after validation.
- Editing metadata preserves playtime recorded while the edit dialog was open, unless the user explicitly changes the playtime field.
- Edit buttons resolve the current game record even when cards are reused.
- Paths chosen through Settings' Browse buttons remain unsaved edits across background refreshes, and a file dialog that resolves after the modal was closed or reopened never writes into the new form.
- Removing a game asks for confirmation through Tauri's dialog plugin, whose `confirm` is asynchronous; Cancel never removes the entry.
- The bar's OSD state is stored in `games.json` (`osd_on`) and rewritten to "on" whenever T-BAR starts a fresh MSI Afterburner / RTSS, because those tools show their OSD again on start.
- Closing the bar window in any way (the close animation, Alt+F4, or the OS) resumes the game and returns focus to it. If the pause/resume handshake fails, the bar reopens instead of staying hidden.
- A destroyed overlay window is recreated the next time the bar opens, so the controller shortcut keeps working for the whole session.
- Launching and switching bump the overlay's open generation before the IPC call, so a bar reopened while the launch is still running cannot be closed by the late result.
- Exiting T-BAR, letting the bar window be destroyed, or losing a watcher thread never leaves the game suspended: shutdown resumes it and a watchdog reconciles sessions whose monitor thread is gone.
- The overlay's tool paths fall back to the tool's process name if the saved path went stale, so a reinstalled Afterburner/RTSS is still detected. System and shell process names are rejected outright.
- Only the icon cache (`$APPCACHE/icons_cache`) is exposed through the asset protocol, the CSP is no longer disabled, and cached icons that no library entry references are pruned on exit.

The JavaScript tests include launcher DOM regressions for stale edits, Browse persistence, explicit versus untouched playtime, cancellation during icon extraction, asynchronous remove confirmation, and stale file-dialog results; the overlay tests cover the reopen-during-launch race and the confirm card's stale title. Rust tests cover launch validation, metadata/playtime merging, storage migration, persistence, icon-cache pruning, and protected process names.

Before release, verify the following on Windows as well as running both test suites:

1. Switch to an entry with a missing executable, bad working directory, or unclosed argument quote: the current game must stay alive.
2. Edit only arguments or executable path, save, and reopen Edit: the new values must remain.
3. Keep Edit open while a game exits, then save only its name: newly recorded playtime must remain.
4. Choose an RTSS / Afterburner path through Browse, trigger a session refresh, and confirm the selected path remains.
5. Start with an old portable library and cached icons: verify import, original-file preservation, and subsequent saves to the per-user library.
6. Configure a short-lived bootstrap and its actual game. Test handoff both with the overlay closed and open; verify pause/resume, natural game exit, Force Kill, and switching after handoff. Also check an already-running target and a target that never appears.
7. Remove a game and choose **Cancel** in the confirmation dialog: the entry must stay in the library.
8. With the overlay open, close it with Alt+F4 and with the controller's B button: the game must resume and receive focus both times.
9. Toggle the OSD, restart T-BAR: the pill must still show the state RTSS kept. Let T-BAR start a stopped Afterburner/RTSS and confirm the pill returns to "on".
10. Pause the game by opening the bar, then quit T-BAR from the tray: the game must be running, not frozen.
11. Open the bar, let the launch of a second game start, and press the controller shortcut again while the launch is in flight: the bar must stay visible.
