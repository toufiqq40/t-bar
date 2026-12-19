# Native UI migration — milestone 1 spike

The Tauri app starts with an empty `app.windows` list. On Windows, its `setup`
hook creates a standard 980×680 Win32 launcher HWND on Tauri's main thread.
The tray menu, single-instance plugin, managed Rust state, and Tauri event loop
remain in place. Closing the native window hides it; tray activation and a
second application launch show it again. No WebView is created by the native
launcher host.

The launcher currently renders a basic GDI game grid, sorts running/recent/high
playtime games first, displays playtime, and launches a game when its tile is
clicked. This is a functional migration slice, not visual parity: Direct2D /
DirectWrite styling, logos, running indicators, keyboard navigation, event-bus
refresh, add/edit flows, settings, and the overlay bar are still pending. The
existing `src/` frontend and tests remain the parity reference. Bar-specific
Tauri WebView lookups have no corresponding window yet; do not consider
bar/gameplay overlay behavior migrated.

## Validation status

- JavaScript reference suite: `npm run check` (53 tests passing).
- Windows CI runs `cargo test`, builds the optimized app, launches it tray-only,
  re-launches it to verify the native HWND is shown, closes it back to tray, and
  checks that `msedgewebview2.exe` never appears. It records and gates all three
  sampled working sets at 30 MB.
- A local native run and Task Manager verification still require a Windows
  device; the Linux sandbox has no local Rust toolchain or Windows desktop.
