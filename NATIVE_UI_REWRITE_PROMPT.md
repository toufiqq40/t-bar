# PROMPT FOR AI AGENT: Replace T-BAR's WebView2 UI with a native Rust UI

You have full access to this repository. Your job is to **eliminate WebView2 entirely** by rewriting the two UI screens as native Windows code, so T-BAR runs as a single lightweight process. Read this whole prompt before touching anything; the repository itself is the source of truth for all details.

## 1. Mission (measurable acceptance criteria)

T-BAR is a Windows 10/11 x64 tray utility (Tauri 2 + Rust backend + two HTML/JS screens rendered in WebView2). Today it costs **~150MB**: ~130MB of `msedgewebview2.exe` processes + ~20MB `T-BAR.exe`. The user's requirements, in priority order:

1. **Maximum 30MB total working set at all times** — idle with only the tray, with the launcher open, and with the overlay bar open. Target realistic result: 15–30MB.
2. **Zero `msedgewebview2.exe` processes ever** — WebView2 must never initialize (verify in Task Manager across every scenario).
3. **Fast response**: any window visible within **100ms**; app usable <1s after start; animations locked to the display refresh rate (smooth 60–120Hz+, no dropped frames — the redraw workload is a sub-1ms GPU pass for surfaces this size).
4. **Identical style and behavior**: the launcher and the overlay bar must look and behave the same as today — same layout, colors, radii, gradients, fonts, sizes, animations, sounds, keyboard/gamepad navigation, and all features.

**Approved approach (do not substitute):** raw Win32 windowing + **Direct2D/DirectWrite/WIC drawing**, written in Rust with the `windows` crate. Explicitly rejected alternatives — do not propose or use them: WinUI 3 / Windows App SDK (~100MB+ runtime, fails criterion 1), C#/WinForms/.NET (adds a runtime dependency and forces porting the Rust backend), egui/iced/slint (GPU stacks typically exceed the memory budget; egui's aesthetic fights pixel-parity), and any webview/Electron.

## 2. Architecture decision (pre-approved)

**Keep the Tauri crate as a headless host.** It already provides, with zero changes: tray icon + menu, single-instance plugin, managed state (`AppState`, `OverlayManager`, `ProcessManager`), the dialog plugin, and the main-thread event loop (tao). Tauri only creates WebView2 when a `WebviewWindow` is created — so:

- Set `app.windows` to `[]` in `src-tauri/tauri.conf.json`. No webview window is ever created. (Tray-only Tauri apps are a supported pattern. If — and only if — you hit a hard blocker with zero-window operation, fall back to running `tao` standalone with `tray-icon` + `muda`, and introduce a small `AppHandle`-compatible shim so backend call sites stay source-compatible. Document if this fallback is taken.)
- Create the two native windows yourself with the `windows` crate **on the main thread inside Tauri's `setup` hook** (before the event loop pumps). Tauri's loop dispatches messages for foreign windows on the same thread via normal `DispatchMessage`, so your `WNDPROC`s, `SetTimer`, and input all work.
- The native UI calls backend functions **directly** (same process, same crate) — the `invoke()` IPC disappears. `#[tauri::command]` functions are plain Rust functions; call them directly, or call the underlying logic. Keep their behavior identical.
- Plugins that already work without a webview (dialog → native `IFileDialog`, single-instance, tray) stay as-is.

**Backend stays untouched except two documented additions:**
1. **Local event bus**: the backend emits `game-state-changed`, `library-updated`, `overlay-status-changed`, `app-error` via `app.emit(...)` (a no-op with zero webviews). Add a small UI listener registry (e.g. `ui_listeners: Mutex<Vec<mpsc::Sender<UiEvent>>>` in managed state) and notify it at the same call sites — do not remove the existing `app.emit` calls. The UI thread receives events and repaints (InvalidateRect). Also route `emit_error` to the bus so errors are visible in the UI (they currently surface as `app-error` to the webviews).
2. **Paused-badge restoration**: PR #16 froze the session badge for 60s after game exit using module-level state in `bar.js`. With native windows that state must live in the backend: at finalize, record `last_session: Option<LastSession { game_id, frozen_elapsed_secs, ended_at_ms }>`, expose it through `get_active_session`/`ActiveSessionInfo` as `ended_at_ms: Option<u64>` + `last_frozen_elapsed: Option<u64>` (serde skip when None), and clear it when a new session launches. The UI initializes the badge pause from this payload on window open. Add Rust tests for set/clear/serialize behavior.

## 3. What exists (repo map)

- `src-tauri/src/` — **keep all of it**: `lib.rs` (commands, tray setup, `run()`, show/hide bar, quit, positioning math `position_compact_bar`), `process_mgr.rs` (launch/monitor/finalize/force-kill/switch/suspend), `suspend_journal.rs`, `windows_ops.rs` (process identity, kill tree, wait handles, `CTRL_Q_SEQUENCE`), `overlay.rs` (RTSS/Afterburner tools), `session_clock.rs`, `state.rs` (games.json, atomic save), `gamepad.rs` (XInput), `launch_plan.rs`. **These 15+ merged PRs of logic are battle-tested — do not refactor their behavior.**
- `src/main.js` + `src/index.html` + `src/styles.css` — launcher screen (**the spec** for the port).
- `src/bar.js` + `src/bar.html` + `src/bar.css` — overlay bar screen (**the spec** for the port).
- `src/utils.js` — pure logic: `formatHours`, `formatTimerHMS`, `playtimeSecondsForSave`, `hoursToSeconds`, `secondsToHoursInput`, `sessionBadgeVisible`, `SESSION_BADGE_GRACE_MS` (60_000).
- `tests/*.test.js` (53 tests) — **executable behavioral spec**; port every case to Rust unit tests.
- `.github/workflows/check.yml` — `javascript` job (npm run check) + `windows-backend` job (`cargo test --locked`, the only compiler gate; Rust tests run in CI).

## 4. Port inventory (from the HTML/JS/CSS specs)

### Launcher window (`index.html` inventory — read it for the full widget list)
- Standard decorated window, 980×680, min 780×540, centered, follows system dark/light titlebar like today.
- Game grid: tiles with logo (image with cover-crop like `object-fit: cover`, fallback = first letter), name, playtime via `formatHours` (minutes under 1h, `N.Nh` at/above 1h), running indicator ring, hover/focus states, click = launch (guarded by the per-action in-flight set — port `inFlightActions` exactly).
- Sort order = `getSortedRecentGames()`: running game first → `last_played` desc → `playtime_seconds` desc.
- Edit/Add modal: fields from `index.html` (name, exe, logo, args, working dir, tracked exe, playtime hours) with the exact save semantics of `main.js`: `playtimeSecondsForSave` round-trip, `playtimeEdited` flag (formatting-only changes are NOT edits), `apply_edit` preserving concurrently recorded playtime, validation messages verbatim. Text fields: native Win32 `EDIT` child controls with dark `WM_CTLCOLOREDIT` styling are acceptable; otherwise custom single-line editors — either way match the current field styling.
- Status strip: date + time (respect `use_24h_clock`), **session badge** (see island), and per-tile behavior above.
- Error surfacing: `reportError` semantics (visible alert, 3s dedupe) for user actions; background errors non-blocking.

### Overlay bar (`bar.html` inventory)
- Transparent, undecorated, always-on-top, skip-taskbar, no shadow, 520×196 base — native: `WS_POPUP` + `WS_EX_TOPMOST` + `WS_EX_TOOLWINDOW` (no taskbar) + per-pixel alpha. Prefer `WS_EX_NOREDIRECTIONBITMAP` with D2D alpha rendering; fall back to `WS_EX_LAYERED` + `UpdateLayeredWindow` (premultiplied) if needed. Verify transparency on Win10 and Win11.
- Positioning: reuse `position_compact_bar` math (top-center, per-game-count width, modal variant 310×206) — port it as-is.
- Island open/close animation: same duration/easing as `bar_animation.js`/CSS transitions (time-based interpolation). Drive frames at display refresh: high-precision timer (`timeBeginPeriod(1)` or waitable timers) + `DwmFlush()` after present — do not rely on the default 15.6ms `SetTimer`, which caps near 60fps.
- Game tiles (max 6 visible), action pills (OSD toggle with ON/OFF label + dot, Exit Tools, Force Kill), confirm card (kill/switch flows with the exact copy strings), empty state, focus ring + navigation exactly as `bar_navigation.js` (zones: games/actions; horizontal+vertical wrap; gamepad too).
- **Session badge**: frozen playtime during the 60s grace after exit (`sessionBadgeVisible` semantics: ended-timestamp rules, stale running can't stretch it), then hidden; visible live count while running; restore from backend `ended_at_ms` on open (§2.2). Idle/no-session → hidden.
- Suspend/resume: opening the bar suspends the running game (`suspend_active_if_running`), closing resumes — keep the exact current call ordering in show/hide paths, including error paths that resume.
- Sounds: port `playCue` in `bar.js` exactly — same waveform (sine/sawtooth/square), same frequencies (e.g. move 660Hz sine, kill 220Hz sawtooth), same durations/envelopes — using `rodio`/`cpal` with generated PCM (no audio files needed).
- Gamepad: reuse `gamepad.rs` XInput; wire it to the same navigation actions the JS handles today.

### Cross-cutting
- `formatHours` etc. → port `utils.js` line-for-line into a `ui_logic` (or similar) module with the JS tests mirrored.
- Tray menu: "Open T-BAR" / "Show / Hide Bar" / "Quit" — existing setup keeps working; `quit` still refuses while a game runs (same message).
- Single-instance second launch → open/create the launcher window.
- Icon extraction, file pickers, asset paths: unchanged logic, called directly.
- `hide_bar` from `launch_game`: hides the bar if it exists — native windows are cheap, so hide/show is instant; there is no recreate penalty. You may hide (not destroy) both windows on close to keep response <100ms — a hidden native window must not retain large bitmaps (release D2D bitmaps/targets on hide if measured memory stays high).

## 5. Visual parity rules (hard requirement)

- `src/*.css` is the authoritative style sheet: match every color, radius, padding, font-size, weight, gradient stop, shadow, and transition duration. Load **Segoe UI** via DirectWrite (the CSS uses the system font stack).
- Images: PNG/JPG/ICO decode via WIC, cover-crop scaling like `object-fit: cover`.
- Audit `styles.css`/`bar.css` for `backdrop-filter`/blur; if present, replicate with DWM blur/acrylic (`DwmEnableBlurBehindWindow` / `DWMWA_SYSTEMBACKDROP_TYPE`) — otherwise a matching solid rgba background is correct.
- DPI: PerMonitorV2 aware; scale the same way the web UI did (logical sizes × scale factor — `position_compact_bar` already computes physical sizes).
- Keep `src/` and `tests/` in the repo as the reference spec until parity is verified (they are no longer bundled/loaded). Remove them only in the final cleanup PR, after ported tests pass.

## 6. Build & performance requirements

- Add a `[profile.release]` to `src-tauri/Cargo.toml`: `lto = true`, `codegen-units = 1`, `strip = true`, `opt-level = "s"` (validate `cargo test` still passes; if `"s"` measurably hurts animation timing, use `3`).
- No new heavy dependencies. Allowed: `windows` (or `windows-sys`) with the Direct2D/DirectWrite/WIC/DWM/XInput features, `rodio` or `cpal` for sound, `tray-icon`/`muda` only if the headless-Tauri fallback triggers.
- Memory budget gate (measure with Task Manager and/or `GetProcessMemoryInfo`, record numbers in the PR):
  - idle, tray only: **≤30MB** (aim ≤20MB)
  - launcher open: **≤30MB**
  - bar open: **≤30MB**
  - zero `msedgewebview2.exe` in every scenario
  - If over budget: levers, in order — release D2D render targets/bitmaps when hidden, share one D2D/D3D device across both windows, avoid caching decoded images (decode per paint or small LRU), GDI for the launcher if D2D dominates, trim font caches.

## 7. Testing & CI

- **Port all 53 JS tests to Rust** (`cargo test`): utils formatting/round-trips/badge boundaries, in-flight guards, navigation targeting, modal save semantics, badge pause restore (new), last-session record (new).
- Keep existing Rust tests green (session clock, suspend journal, state, overlay, wait handles…).
- Update `.github/workflows/check.yml`: replace the `javascript` job with `cargo fmt --check` + `cargo clippy -- -D warnings` (allow you to fix findings) on ubuntu is not possible for windows-only crates — run them on `windows-latest` alongside `cargo test --locked`. `npm run check` becomes obsolete once `src/` JS is retired.
- `cargo` may only exist in CI in some environments — CI is the compile authority; keep changes compile-safe.

## 8. Manual regression checklist (every item must behave exactly as today)

1. Launch game from launcher/bar → bar hides, game runs; tile shows running ring.
2. Game exits → playtime saved (visible on tiles, minutes under 1h), auto-kill of MSI/RTSS ~60s after exit (including instances T-BAR didn't start), badge shows frozen time for 60s then vanishes (even if the bar was closed at exit and reopened within the grace — §2.2).
3. Open bar during game → game suspends; close → resumes. Quit refused while a game runs (exact message).
4. Force Kill saves playtime; switch-game finalizes the old session first.
5. Crash/kill T-BAR while a game is suspended → next start resumes it from the suspend journal (`.bad` quarantine on corruption).
6. OSD pill toggle (async, guarded), Exit Tools, single-instance second launch, tray menu all three items.
7. Edit modal: metadata edit during a finished session preserves the newly recorded playtime; explicit playtime edit applies; unchanged round-trip is a no-op.
8. Gamepad navigation + keyboard (arrows/Enter/Esc/Space) + sound cues on move/select/close/kill.
9. Startup with zero windows: tray only, no window flashes, memory at idle budget.

## 9. Milestones (each must leave the app runnable; open a PR per milestone)

1. **Spike**: headless Tauri (windows: []) + tray + a blank native launcher window that opens/closes; measure idle RSS; prove zero WebView2.
2. **Launcher**: grid, tiles, sort, status strip, launch/kill actions, event bus wiring.
3. **Modal + settings**: full edit semantics, dialogs, playtime flags.
4. **Island bar**: transparent window, positioning, tiles, pills, confirm card, badge with pause restore, suspend/resume.
5. **Animations + sounds + gamepad**: parity pass against CSS/JS timings and `playCue`.
6. **Memory/perf gate + test port + CI update + README** (document architecture and measured numbers).

## 10. Constraints

- Do not change backend behavior; only the two additions in §2 are permitted (plus trivial `pub` visibility changes).
- Do not add features, change copy, or "improve" the visual design — parity is the goal.
- Do not introduce WinUI/.NET/egui/webviews; do not keep `wry`-created windows "just in case".
- Windows 10 and 11, x64 only. Keep the package identity, single-instance, and tray semantics.
- Report measured memory numbers and any deviations from parity in the final PR description.
