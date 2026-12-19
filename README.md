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

Native process detection, suspend/resume, Force Kill, and separate-executable tracking require Windows. The application currently requests administrator privileges for process control and elevated startup-task registration.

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

The target must not already be running when launching a new session. If it never appears within 120 unpaused seconds after the bootstrap exits, T-BAR reports the failed handoff and ends the session. A launcher that stays alive is monitored until the target appears. Target detection polls every 200 ms; select the long-lived game executable, not another short-lived bootstrap.

## Safety and regression checks

- Switching validates the target's executable, working directory, launch arguments, and optional actual-game path **before** stopping the current game. OS-level launch failures can still occur after validation.
- Editing metadata preserves playtime recorded while the edit dialog was open, unless the user explicitly changes the playtime field.
- Edit buttons resolve the current game record even when cards are reused.
- Paths chosen through Settings' Browse buttons remain unsaved edits across background refreshes.
- Opening the overlay freezes the game; the freeze is journaled to `suspended.json` beside `games.json` **before** it is applied. If T-BAR crashes or is killed while a game is frozen, the next T-BAR start automatically resumes it (a normal exit and a main-thread panic also trigger recovery). The journal entry is cleared only after a resume succeeds or the process is confirmed exited, and a process whose PID/creation-time identity no longer matches is never touched. A hard kill cannot run cleanup at the moment of death — startup recovery covers that case.

The JavaScript tests include launcher DOM regressions for stale edits, Browse persistence, explicit versus untouched playtime, and cancellation during icon extraction. Rust tests cover launch validation, metadata/playtime merging, storage migration, and persistence.

Before release, verify the following on Windows as well as running both test suites:

1. Switch to an entry with a missing executable, bad working directory, or unclosed argument quote: the current game must stay alive.
2. Edit only arguments or executable path, save, and reopen Edit: the new values must remain.
3. Keep Edit open while a game exits, then save only its name: newly recorded playtime must remain.
4. Choose an RTSS / Afterburner path through Browse, trigger a session refresh, and confirm the selected path remains.
5. Start with an old portable library and cached icons: verify import, original-file preservation, and subsequent saves to the per-user library.
6. Configure a short-lived bootstrap and its actual game. Test handoff both with the overlay closed and open; verify pause/resume, natural game exit, Force Kill, and switching after handoff. Also check an already-running target and a target that never appears.
