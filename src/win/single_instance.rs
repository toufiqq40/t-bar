//! Single-instance lock. A second launch asks the first one to open the Main Launcher.

use std::{thread, time::Duration};

use windows::core::w;
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, FindWindowW, PostMessageW, ASFW_ANY,
};

use super::window_main::{CLASS_NAME, WM_TBAR_SHOW};

pub struct Guard(HANDLE);

impl Drop for Guard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

pub enum Acquire {
    First(Guard),
    AlreadyRunning,
}

pub fn acquire() -> Acquire {
    unsafe {
        match CreateMutexW(None, true, w!("Local\\com.local.tbar.single-instance")) {
            Ok(h) => {
                if GetLastError() == ERROR_ALREADY_EXISTS {
                    let _ = CloseHandle(h);
                    Acquire::AlreadyRunning
                } else {
                    Acquire::First(Guard(h))
                }
            }
            // If we cannot even create the mutex, behave as the first instance.
            Err(_) => Acquire::First(Guard(HANDLE::default())),
        }
    }
}

/// Ask the running instance to show its Main Launcher window.
/// Retries for ~2 s in case the first instance is still starting up.
pub fn notify_existing() {
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        for _ in 0..40 {
            if let Ok(hwnd) = FindWindowW(CLASS_NAME, None) {
                if !hwnd.is_invalid() {
                    let _ = PostMessageW(Some(hwnd), WM_TBAR_SHOW, Default::default(), Default::default());
                    return;
                }
            }
            thread::sleep(Duration::from_millis(50));
        }
    }
}
