//! Minimal Win32 launcher host for the native-UI migration spike.
//!
//! The window is intentionally blank in this milestone: this verifies that a
//! standard native HWND can be created and driven on Tauri's main thread while
//! Tauri remains responsible for its tray and single-instance event loop.

use std::sync::atomic::{AtomicIsize, Ordering};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::UpdateWindow;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetSystemMetrics, RegisterClassW, SetForegroundWindow,
    ShowWindow, WNDCLASSW, WS_CLIPCHILDREN, WS_OVERLAPPEDWINDOW, SM_CXSCREEN, SM_CYSCREEN,
    SW_HIDE, SW_SHOW, WM_CLOSE, WM_DESTROY,
};

const CLASS_NAME: [u16; 18] = [
    84, 66, 97, 114, 78, 97, 116, 105, 118, 101, 87, 105, 110, 100, 111, 119, 0, 0,
];
static LAUNCHER: AtomicIsize = AtomicIsize::new(0);

unsafe extern "system" fn window_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match message {
        // Match the existing launcher behavior: closing hides it, rather than
        // terminating the tray application.
        WM_CLOSE => {
            ShowWindow(hwnd, SW_HIDE);
            0
        }
        WM_DESTROY => 0,
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

/// Create the native launcher on the Tauri setup thread. Returns an error if
/// Win32 cannot register or create the window; startup must not silently fall
/// back to creating a WebView.
pub fn create() -> Result<(), String> {
    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        if instance.is_null() {
            return Err("Could not obtain the application module handle".into());
        }
        let class = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(window_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: instance,
            hIcon: std::ptr::null_mut(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: (windows_sys::Win32::Graphics::Gdi::COLOR_WINDOW + 1) as _,
            lpszMenuName: std::ptr::null(),
            lpszClassName: CLASS_NAME.as_ptr(),
        };
        if RegisterClassW(&class) == 0 {
            return Err("Could not register the native launcher window class".into());
        }
        let width = 980;
        let height = 680;
        let x = (GetSystemMetrics(SM_CXSCREEN) - width) / 2;
        let y = (GetSystemMetrics(SM_CYSCREEN) - height) / 2;
        let hwnd = CreateWindowExW(
            0,
            CLASS_NAME.as_ptr(),
            CLASS_NAME_TITLE.as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            x.max(0),
            y.max(0),
            width,
            height,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return Err("Could not create the native launcher window".into());
        }
        LAUNCHER.store(hwnd as isize, Ordering::Release);
        Ok(())
    }
}

const CLASS_NAME_TITLE: [u16; 7] = [84, 45, 66, 65, 82, 0, 0];

pub fn show() {
    let hwnd = LAUNCHER.load(Ordering::Acquire) as HWND;
    if !hwnd.is_null() {
        unsafe {
            ShowWindow(hwnd, SW_SHOW);
            SetForegroundWindow(hwnd);
            SetFocus(hwnd);
            UpdateWindow(hwnd);
        }
    }
}

pub fn hide() {
    let hwnd = LAUNCHER.load(Ordering::Acquire) as HWND;
    if !hwnd.is_null() {
        unsafe { ShowWindow(hwnd, SW_HIDE) };
    }
}

