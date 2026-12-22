// T-BAR is a native Win32 GUI application (no console window attached).
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod win;

#[cfg(windows)]
fn main() {
    // Show a readable dialog if an unexpected panic ever happens (helpful for reporting bugs).
    std::panic::set_hook(Box::new(|info| {
        tbar::hidhide::win32::uncloak_sync();
        let msg = format!(
            "T-BAR ran into an unexpected error and has to close.\n\nPlease copy this text and send it to be fixed:\n\n{info}"
        );
        win::show_fatal(&msg);
    }));
    win::run();
}

#[cfg(not(windows))]
fn main() {
    eprintln!("T-BAR is a Windows 10/11 (x64) application.");
}
