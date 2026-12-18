# T-BAR — Bug & Error Report

**Commit reviewed:** `b105e15` (branch `arena/4d218f65-t-bar`)
**Scope:** every tracked source file (`src/*.js`, `src/*.html`, `src/*.css`, `src-tauri/src/*.rs`, `tauri.conf.json`, capabilities, `build.rs`, `Cargo.toml`, CI, tests, README).

**What I could execute here**

| Check | Result |
|---|---|
| `npm run check` (syntax + 41 tests) | ✅ passes, 0 failures (after the fixes below) |
| Static review of all Rust | ✅ done (no toolchain in this sandbox; the Windows CI job compiles and tests the fixed code) |
| Runtime simulation of `src/main.js` in a VM (same harness style as `tests/`), with an **async** `confirm` | ❌ reproduced bug #1 — now covered by a regression test |
| Upstream verification of Tauri/plugin behaviour used in the analysis | ✅ `tauri-plugin-dialog` 2.9.0 (= `Cargo.lock`), `tauri` 2.13.1 docs/macros |

Confidence labels: **Confirmed** = proven from code + upstream behaviour (or reproduced); **Likely** = follows from the mechanism but needs a Windows machine to observe; **Note** = hardening / maintainability.

---

## Fix status (branch `arena/4d218f65-t-bar`)

Every item below was fixed on this branch except §2, which the maintainer explicitly wants kept as-is.

| § | Item | Status | Change |
|---|---|---|---|
| 1 | Remove deletes on Cancel | **FIXED** | `await confirm(...)`; async-confirm regression tests |
| 2 | Games run elevated | **INTENTIONAL** | Unchanged: single-player offline games are launched elevated on purpose |
| 3 | Overlay tools started after the game | **FIXED** | Tools start before `Command::spawn`; owned tools close if the launch aborts |
| 4 | Blocking work on the main thread | **FIXED** | Five commands moved to `#[tauri::command(async)]` |
| 5 | No overlay close/recovery path | **FIXED** | Close handler + window recreation |
| 6 | OSD pill can lie | **FIXED** | Persisted `osd_on`, reset on fresh tool start |
| 7 | Held stick moves the selection | **FIXED** | Held directions suppressed until released |
| 8 | Stale icon in another modal | **FIXED** | `modalGeneration` guard + test |
| 9 | Missing startup task blocks saves | **FIXED** | Tolerant delete, persist-then-apply |
| 10 | Silent fatal failures | **FIXED** | Panic hook + startup error box |
| 11 | Stale tool path hides a running tool | **FIXED** | Process-name fallback, protected-name guard |
| 12.1 | No CSP, `scope: ["**"]` | **FIXED** | Baseline CSP; asset scope limited to `$APPCACHE/icons_cache` |
| 12.2 | `primary_monitor` | **FIXED** | `current_monitor()` with a primary-monitor fallback |
| 12.3 | No XInput fallback | **NOT CHANGED** | Needs XInput hardware to validate; still open |
| 12.4 | Foreground stealing | **FIXED** | `focus_window` attaches to the foreground thread before `SetForegroundWindow` |
| 12.5 | Errors surface in a hidden window | **NOT CHANGED** | Overlay already logs `app-error`; a tray-only error surface needs UI design |
| 12.6 | Dead defensive code | **NOT CHANGED** | Harmless; left for a focused cleanup |
| 12.7 | Generation bump after the await | **FIXED** | Generation claimed before `launch_game` / `switch_game`; test added |
| 12.8 | Unused assets, naming | **NOT CHANGED** | Cosmetic, out of scope for a bug fix |
| 12.9 | Corrupt library has no reset path | **NOT CHANGED** | Intentional per README; needs UX work |

### Stability items

| Item | Status | Change |
|---|---|---|
| Game left paused when the app exits / the bar is destroyed | **FIXED** | `resume_for_shutdown` on `ExitRequested`/`Exit`, session resume on `bar` destroyed, poisoned-lock recovery |
| No native close path | **FIXED** | 450 ms fallback closes the bar if the animated close never reports back |
| Stuck session blocks every later launch | **FIXED** | Watchdog reconciles sessions whose watcher thread is gone |
| Handoff polls 5×/s for 2 minutes | **FIXED** | Back-off from 100 ms to 1 s, reset to 100 ms once the launcher exits |
| Icon cache grows forever | **FIXED** | `prune_icon_cache` on exit; unit test |
| Poisoned mutexes | **FIXED** | `lock_recover` on shutdown/watchdog paths |
| Silent panic in release | **FIXED** | Panic hook + message box |

### Verification on this branch

- `npm run check`: **41 tests, 0 failures** (was 36). New tests: async remove confirm (cancel/confirm), stale executable pick, reopen-during-launch race, force-kill confirm text.
- Each new JavaScript regression test was mutation-checked: reverting the fix makes the test fail.
- The Rust changes were **compiled and tested on Windows** by the `windows-backend` CI job (`cargo test --locked`), which also runs the two new Rust unit tests (icon pruning, protected process names). Three compile errors in the first CI run (a broken builder chain, `SetFocus` imported from the wrong `windows-sys` module, and a temporary-borrow in `get_osd_state`) were fixed before the final green run.
- The CI job now annotates the tail of the Rust log on failure, so a compile error is readable from the pull request instead of only from the Actions log.
- The hardened CSP matches the policy published in the Tauri documentation (`connect-src ipc: http://ipc.localhost`, `img-src 'self' asset: http://asset.localhost`). It is the one change here that still deserves a manual smoke test in a real build.

---

## 1. [High · Confirmed] “Remove” deletes the game even when the user clicks **Cancel** — **FIXED**

`src/main.js:222`

```js
if (!confirm(`Remove "${game.name}" from T-BAR?`)) return;
```

`Cargo.lock` pins `tauri-plugin-dialog 2.9.0`, and that crate injects a document-start script into **every** webview (`plugins/dialog/src/lib.rs` → `.js_init_script(include_str!("init-iife.js"))`). On desktop that script replaces the built-ins with:

```js
window.alert  = function (m) { void invoke('plugin:dialog|message', { message: m.toString() }) }
window.confirm = async function (m) { return (await invoke('plugin:dialog|message', {…})) === 'Ok' }
```

`window.confirm` therefore returns a **Promise**, and `!Promise` is always `false`, so the early-return never happens. The native dialog is still shown, but `remove_game` has already been invoked — clicking *Cancel* does nothing, and the entry (with its playtime) is gone.

Reproduced with the real `src/main.js` under a VM using the project’s own `tests/dom_stub.js` and `confirm` implemented exactly as the plugin does (async, returning `false`):

```
remove_game invoked with async confirm(Cancel): true | games left: 0
```

**Why the suite misses it:** `tests/main_dom.test.js` supplies a *synchronous* `confirm: () => true`, so the guard always behaves classically in tests.

**Fix**

```js
if (!(await confirm(`Remove "${game.name}" from T-BAR?`))) return;
```
(or `await window.__TAURI__.dialog.confirm(...)`, which is what the injected implementation uses under the hood). Add a regression test whose `confirm` returns `Promise.resolve(false)` and assert `remove_game` is **not** called. The same file’s other `alert()` calls are fine (they are fire-and-forget by design), but note that `reportError` no longer blocks anything — see §4.

---

## 2. [High · Confirmed mechanism] Every launched game/launcher runs **elevated** — **INTENTIONAL (user decision)**

`src-tauri/build.rs:22` bakes `requestedExecutionLevel level="requireAdministrator"` into the executable (debug *and* release, since there is no `debug_assertions` guard). `Command::new(&exe_path).spawn()` (`process_mgr.rs:334`) and `spawn_tool` (`windows_ops.rs:505`) use `CreateProcess`, which inherits the parent’s token — so Steam, launchers, and every game start **as administrator**.

Consequences that are unavoidable from this design: Steam refuses to run elevated; Easy Anti-Cheat/BattlEye and many launchers refuse or misbehave when elevated; saves/files created in `Documents`/`Saved Games` are owned by the elevated token and later look “missing” to the non-elevated Explorer/Steam Cloud; the Steam overlay and some DRM hooks cannot inject into an elevated child.

The README documents that *T-BAR* needs admin (for `NtSuspendProcess`, `taskkill`, OpenProcess, `schtasks /RL HIGHEST`), but not that the **games** inherit it.

**Fix options:** launch games through a de-elevated intermediary (e.g. `ShellExecuteEx` via the shell token / `explorer.exe`, or a small non-elevated helper process), or drop elevation and use only rights that don’t need it (limited-information queries + `WM_CLOSE`/job objects). At minimum this must be a documented, deliberate limitation.

---

## 3. [Medium · Likely] Overlay tools are started **after** the game process — **FIXED**

`process_mgr.rs:334` spawns the game; `process_mgr.rs:397` only then calls `ensure_overlay_tools` → `OverlayManager::ensure_running` → `spawn_tool` for Afterburner/RTSS.

RTSS installs its injection hooks when *it* starts and applies them to processes created afterwards; a game that is already running normally needs a restart before the OSD appears. `detect_and_attach_running_game` (`process_mgr.rs:682`) has the same ordering for attached sessions. So the OSD commonly will not show for the first game of a session even though the UI reports “OSD: ON”.

**Fix:** start the tools *before* `Command::spawn` (and, for the attach path, at least warn/retry), then launch. If a tool fails to start, report it but continue.

---

## 4. [Medium · Confirmed] Blocking work runs on the Tauri **main thread** — **FIXED**

Tauri’s own docs (`tauri-docs/develop/calling-rust.mdx`): *“Commands without the async keyword are executed on the main thread.”* These commands are declared without `#[tauri::command(async)]`:

| Command | Blocking work |
|---|---|
| `hide_bar` (`lib.rs:365`) | `hide_bar_internal` → `pm.resume_if_suspended()` waits on `ProcessManager::lifecycle`, which is held for entire process scans / `taskkill` / RTSS spawns; plus Win32 `ShowWindow`/`SetForegroundWindow` |
| `toggle_rtss_osd` (`lib.rs:332`) | `send_ctrl_q()` sleeps 20 + 45 + 20 ms (`windows_ops.rs:765`) |
| `bar_resize` (`lib.rs:346`) | Win32 `set_size`/`set_position` |
| `hide_main_window` (`lib.rs:370`) | `win.hide()` |

`hide_bar` is the dangerous one: it can wait seconds behind `monitor_handoff`/`ensure_running` while holding the main thread, freezing **both** windows’ event loops, and the bar’s `closeBar()` is `await`ing that very IPC reply (`bar.js:807`) — the overlay visibly hangs. Because `resume_if_suspended` also takes `lifecycle`, a slow RTSS/Afterburner start (or a 120 s handoff wait poll) can make *closing* the overlay take as long as the scan.

**Fix:** `#[tauri::command(async)]` for `hide_bar`, `toggle_rtss_osd`, `bar_resize`, `hide_main_window`; move `send_ctrl_q`’s sleeps onto a worker thread.

---

## 5. [Medium · Confirmed] The overlay window can be destroyed with no recovery path — **FIXED**

`lib.rs:655` installs a `CloseRequested` handler **only for `main`**. The `bar` window is frameless but still takes focus (`show_bar_and_focus` → `SetForegroundWindow`), so `Alt+F4` (or any `WM_CLOSE`) destroys it. Afterwards:

* `AppState::bar_visible` is still `true` → the guide button / tray “Show / Hide Bar” emits `bar-close` to a dead webview (no-op) instead of re-opening;
* `toggle_bar` → `show_bar_internal` reaches `.ok_or_else(|| "The T-BAR overlay window is unavailable.")?.` (`lib.rs:472`) → error, and the overlay cannot be recreated. Only an app restart fixes it.
* Even if `bar_visible` were `false`, `show_bar_internal` has no path that re-creates the window.

**Fix:** add the same `on_window_event(CloseRequested ⇒ prevent_close + hide + bar_visible = false)` handler for `bar`, and/or re-create the window on demand.

---

## 6. [Medium/Low · Confirmed] OSD pill state can lie — **FIXED**

`state.rs:130` initialises `osd_on: Mutex::new(true)`; it is never persisted and never read back from RTSS (RTSS has no query API), and it is only flipped by `toggle_rtss_osd` (`lib.rs:333`).

* Restart T-BAR after turning the OSD off → the pill says **OSD: ON** while RTSS keeps its own (off) state.
* Toggle the OSD with the in-game `Ctrl+Q` hotkey instead of the overlay → the pill is now inverted; the next click also *flips* the real state in the opposite direction of the label.
* `osd_on` is not reset when RTSS restarts/exit-tools.

**Fix:** persist `osd_on` in `Settings`, reset it when RTSS is (re)started (default on), and label the pill as an action (“Toggle OSD”) rather than an authoritative state.

---

## 7. [Low · Confirmed] Holding a direction/stick while the overlay opens still moves the selection — **FIXED**

`gamepad.rs:160-203`. On the first tick after `bar_open` becomes true:

```rust
prev_dirs = [true; 4];          // "require a fresh press …" (comment at :163)
...
let fresh = !prev_dirs[dir];
if !fresh && now < next_repeat[dir] { continue; }
```

`next_repeat` is initialised to `Instant::now()` at thread start (`gamepad.rs:133`), i.e. long in the past, so the `!fresh` guard is defeated and a held D-pad/stick immediately emits a move and then auto-repeats every 190 ms. A/B are correctly suppressed (they only test `!prev_a` / `!prev_b`).

**Fix:** on bar open also set `next_repeat = [now + REPEAT_DELAY_MS; 4]`.

---

## 8. [Low · Confirmed] `browseExeBtn` writes a stale icon into a **different** modal — **FIXED**

`src/main.js:354-370`: after the native file dialog returns, the handler does

```js
const iconPath = await invoke("extract_exe_icon", { exePath: p });   // PowerShell + Add-Type: ~0.5–3 s
document.getElementById("gameLogo").value = iconPath;
```

There is **no `modalGeneration` guard**, unlike the sibling handler two lines below (`browseTrackedExeBtn`, `src/main.js:378-382`, which captures `modalGeneration` and checks it after the await). If the user cancels/opens another modal during that window, the new game inherits the previous game’s icon path. (`openModal` resets `#gameLogo`, so the stale write lands *after* the reset.)

**Fix:** capture `const generation = modalGeneration;` at the top and guard both writes, exactly like `browseTrackedExeBtn`.

---

## 9. [Low · Confirmed] A missing startup task blocks **every** settings save — **FIXED**

`save_settings` (`lib.rs:290`) calls `set_auto_start(settings.auto_start)?` **before** persisting anything, and `set_auto_start(false)` (`state.rs:290-300`) runs `schtasks /Delete /TN T-BAR /F` and treats any non-zero exit as fatal.

If the scheduled task was removed externally (Task Scheduler cleanup, updated exe path, OS re-install, AV/GP policy) while `auto_start` is `true` in `games.json`, the delete fails → the whole `save_settings` fails → the user cannot save volume, clock format, theme paths or **anything else**, and re-trying keeps failing. Turning auto-start off is likewise impossible.

**Fix:** treat “task does not exist” (schtasks exit code 1 / “cannot find the file”) as success on delete, and apply the auto-start change *after* persisting the settings (or keep the settings save independent of the scheduler).

---

## 10. [Low · Confirmed] Fatal startup failures are silent in release builds — **FIXED**

`src-tauri/src/main.rs:1` sets `windows_subsystem = "windows"` for non-debug builds (no console), and `lib.rs:694` ends with `.expect("error while running T-BAR")`. `AppState::new()` failures are nicely surfaced with `MessageBoxW`, but `setup()` failures (tray/menu/icon: `lib.rs:614-616`) and runtime failures (`run()` returning `Err`) hit that `expect` → the process dies with no window, no tray, no dialog. A user double-clicking the exe sees nothing happen.

**Fix:** `match …run(…) { Err(e) => windows_ops::show_startup_error(&e.to_string()), … }`, and `panic::set_hook` that shows a message box.

---

## 11. [Low · Likely] A stale configured tool path hides a running tool — **FIXED**

`overlay.rs:101-113`: when `rtss_path`/`afterburner_path` is configured, `find_running` only searches by **full path** and returns `Ok(None)` if that file no longer exists; it never falls back to the process-name search that the empty-path branch uses. Move/upgrade RTSS (or restore the library from another machine) and the OSD pill disappears although `RTSS.exe` is running — and `ensure_tool` then fails the launch with `"… was not found at …"` (`overlay.rs:122`).

**Fix:** fall back to `find_process_by_name(kind.default_name())` when the configured path is missing, and report the stale path without failing the launch.

---

## 12. Notes / hardening (not defects, but worth fixing)

1. **No CSP + `assetProtocol.scope: ["**"]`** (`tauri.conf.json`): the webview can read any file on disk and `csp: null` removes all script restrictions. Nothing remote is loaded today, so risk is low, but scope it to the icon cache / library logo directories and add a baseline CSP.
2. **Multi-monitor:** `position_compact_bar` always uses `bar.primary_monitor()` (`lib.rs:394`), so the bar appears on the primary display even when the game runs on a secondary one. Use `bar.current_monitor()` or the monitor of the foreground window.
3. **No XInput fallback:** if `XInputGetStateEx` (ordinal 100) cannot be resolved, `spawn_gamepad_listener` returns immediately (`gamepad.rs:126`) — all controller support, including plain navigation, silently disappears. A `XInputGetState` fallback would still allow navigation. `LoadLibraryW` handles are also never freed.
4. **Foreground stealing:** `show_bar_and_focus` calls raw `SetForegroundWindow` (`windows_ops.rs:711`). Windows only permits this for processes that own the foreground or received the last *input* event; a gamepad poll is not an input event, so the bar may open without keyboard focus (arrows/Esc then do nothing; controller still works). `AttachThreadInput`/`AllowSetForegroundWindow` is the usual remedy.
5. **Main-thread dialogs from a hidden window:** the plugin turns `alert()` into a native dialog, and `main.js:516` forwards every background `app-error` (handoff timeouts, finalization failures, overlay-tool failures, quit refusals) to `reportError` → `alert`, even when the main window is hidden in the tray and the user is looking at the overlay — where `bar.js:892` only `console.error`s the same event. Background errors are therefore reported in the wrong window (and are invisible in WebView2 devtools-less release use).
6. **Dead defensive code:** `refreshGeneration` (`bar.js:43,702,714`) can never differ — `refreshInFlight` already prevents overlap — and `lastStatusTime` (`bar.js:64,305`) stores a composite minute-key, not a time. Both are correct but misleading.
7. **Double-press race:** `activateItem()`'s launch branch increments `barOpenGeneration` *after* `await invoke("launch_game")` (`bar.js:634-641`), while `launch_game` hides the window server-side. A `bar-opened` processed during that await leaves the frontend with `open` removed while the window is visible. Self-heals on the next toggle, but the generation bump belongs before the await (or in a single guarded helper).
8. **Leftovers:** `src/assets/javascript.svg`, `src/assets/tauri.svg` are unused template files; naming is inconsistent (`package.json`/crate `ps5-launcher`, lib `ps5_launcher_lib`, product `T-BAR`, capability description “PS5 bar”).
9. **Recovery from a corrupt library:** `load_data` treats a malformed `games.json` as fatal (`state.rs:186-200`) — intentional per README, but there is no UI path to back it up/reset, so a bad value (e.g. `ui_volume: 2`) bricks startup.

---

## Verified correct (checked, no defect found)

* **IPC contract:** every `invoke` name exists in `generate_handler!`; every camelCase argument maps to the snake_case Rust parameter (Tauri’s default conversion — verified in `tauri-macros`); every emitted event has a listener and vice versa (`bar-opened`, `bar-close`, `bar-nav`, `bar-nav-y`, `bar-select`, `main-nav`, `main-select`, `main-close`, `home-button-toggle`, `game-state-changed`, `library-updated`, `overlay-status-changed`, `app-error`); every serialized payload uses the field names the JS reads.
* **Lock ordering:** always `lifecycle → current/data/overlay`, `settings_update → lifecycle`; no cycle exists between `lifecycle`, `current`, `data`, `overlay`, `bar_operation`, `bar_visible`, `prev_hwnd`, `geometry`, `settings_update` on any path.
* **Session state machine:** suspend/resume are idempotent per `SessionClock`; `bootstrap_suspended` is published only while the clock is suspended and cleared on a successful resume; finalisation is session-ID-guarded, retried 3×, keeps the session for Force Kill retry, and cannot double-count playtime; `force_kill` / `switch` / `attach` all run under `lifecycle`.
* **PID-reuse safety:** every kill/suspend/resume path re-verifies `creation_time` (`ProcessWaitHandle::open`, `call_nt_process_fn`, `process_matches`), and `taskkill` output is cross-checked against the wait handle.
* **`parse_args`** matches the MSVC quoting/backslash rules (verified against all test vectors plus doubled-quote and trailing-backslash cases).
* **`SessionClock`/`HandoffTimer`** arithmetic (suspended time excluded, finished freezes elapsed, timeout only accrues after the bootstrap exits while not suspended) is correct, including repeated/idempotent calls.
* **Storage:** atomic temp-file + `rename` with rollback of the in-memory copy on failure; legacy import copies icons without deleting originals; ID validation/dedup; `apply_edit` preserves playtime/`last_played` unless explicitly edited.
* **Frontend state:** bar tile reuse, nav-cache reuse, focus/zone bookkeeping, `zoneFocusIndices` restoration, confirm-card focus default (Cancel) and danger-mode rules, `bar_resize` de-duplication, and the refresh/load coalescing all behave as documented (I brute-forced `barNavigationTarget` over 0–6 games × 0–3 actions × all zones/directions/deltas: never out of range, never non-integer).
* **Layout math:** `position_compact_bar`’s widths/heights are ≥ what `bar.css` needs for 0–6 games and 0–3 pills (tiles 78 px + 12 gap + 20 padding vs. the 84 px-per-tile budget), so no clipping; modal 310×206 fits its 246×156 content box.

---

## Suggested order of work

All of the above is done on this branch in the order §1, §3, §4, §5, §6, §9, §7, §8, §10, §11, then the §12 hardening notes. §2 was left unchanged by explicit decision. Remaining open items are 12.3, 12.5, 12.6, 12.8 and 12.9; 12.3 in particular should be re-checked on a machine with an XInput controller before it is touched.
