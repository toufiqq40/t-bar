# Native UI migration — milestone 1 spike

The Tauri app now starts with an empty `app.windows` list. On Windows, its
`setup` hook creates a standard 980×680 Win32 launcher HWND on Tauri's main
thread. The tray menu, single-instance plugin, managed Rust state, and Tauri
event loop remain in place. Closing the native window hides it; tray activation
and a second application launch show it again. No WebView is created by this
spike.

This is deliberately only the host spike. The launcher is blank, the overlay
bar is not ported, and existing frontend sources/tests remain untouched as the
parity reference. Existing bar-specific Tauri WebView lookups now find no
window; do not treat game/overlay UI behavior as migrated. The existing UI must
not be considered feature-complete until later milestones implement the native
screens and wire their actions/events.

## Validation status

- JavaScript reference suite: `npm run check` (53 tests passing).
- Native Windows build/runtime, Task Manager WebView2 check, and working-set
  measurements require a Windows runner/device. They were not measurable in
the current Linux sandbox (which has no local `cargo` executable).
- CI is the compiler authority for this milestone; verify the Windows backend
  workflow before considering the native host validated.
