# Native UI migration — final behavior milestone in progress

The Tauri app starts with an empty `app.windows` list. On Windows, its `setup`
hook creates a standard 980×680 Win32 launcher HWND on Tauri's main thread.
The tray menu, single-instance plugin, managed Rust state, and Tauri event loop
remain in place. Closing the native window hides it; tray activation and a
second application launch show it again. No WebView is created by the native
launcher host.

The launcher renders a native game grid sorted by running/recent/high-playtime,
shows playtime and a running marker, and launches games from tiles. Keyboard
arrows/Enter/Space and XInput navigation/select/close are connected. A local
`UiEvent` sender registry mirrors library/session/error/overlay notifications
while preserving the original Tauri emits; the native window thread receives
posted repaint messages and refreshes the view. It also renders the date/time,
active session timer, and a double-click-confirmed Force Kill action.

The add/edit game and settings flows now use native modal windows with native
EDIT, BUTTON, and checkbox controls plus the dialog plugin's native file picker.
Playtime entry preserves the JavaScript round-trip/no-op and concurrent-playtime
save behavior, and the settings form writes through the existing backend
command logic. Browse callbacks are generation-guarded so a delayed picker
cannot write into a later modal.

Milestone 4 adds native GDI+ decoding and aspect-fit rendering for cached game
logos in the native tiles, with text initials retained as a fallback for empty,
missing, or invalid images. The image cache is bounded and evicts least-recently
used entries; metadata changes produce a new cache key. Tile image fitting has
platform-independent unit tests.

Milestone 5 introduces a native, topmost session HUD in place of the Tauri
WebView bar on Windows. It shows the active game's elapsed session and local
date/time, preserves the final session badge for the same one-minute grace
period as the reference UI, and closes on Escape, mouse click, or controller B.
The existing suspend/resume/focus lifecycle is reused, and local UI events
repaint the HUD without a WebView.

Milestone 6 ports the remaining HUD actions to native controls: previous/next
game switching with confirmation, OSD toggle, overlay-tool exit, and force-kill
confirmation. Mouse, keyboard, and gamepad navigation share the same action
handlers; process operations run away from the UI thread. Target selection is
kept consistent with the launcher's running/recent/high-playtime ordering.

The native behavior slice is complete. The launcher now also uses a dark
blue gradient wash, rounded tile surfaces, and subdued outlined action pills to
bring its GDI rendering closer to the frontend palette. Tile proportions and
logo/title/playtime/action placement are closer to the reference cards, and grid
columns now adapt consistently to the client width and keyboard navigation.
Game titles use the Windows Segoe UI face with single-line ellipsis clipping;
GDI COLORREF values are mapped to the reference CSS palette rather than treated
as CSS-order RGB. The native form Save and secondary buttons use palette-matched
colors; game/settings forms match the reference 520px modal width and picker
fields reserve space correctly for both the input and browse button. The HUD
uses rounded panel and action surfaces. This is a first visual-parity pass, not
a claim of full parity: the launcher and HUD still paint through GDI, forms use
standard Win32 controls, and exact typography/layout plus screenshot comparison
remain outstanding. Direct2D/DirectWrite rendering is not yet implemented. The
existing `src/` frontend and tests remain the parity reference.

## Validation status

- JavaScript reference suite: `npm run check` (53 tests passing).
- Windows CI runs `cargo test`, builds the optimized app, launches it tray-only,
  re-launches it to verify the native HWND is shown, closes it back to tray,
  opens/closes the native session HUD, and checks that `msedgewebview2.exe` never
  appears. It records and gates tray, launcher, close-to-tray, and HUD working
  sets at 30 MB.
- A local native run and Task Manager verification still require a Windows
  device; the Linux sandbox has no local Rust toolchain or Windows desktop.
