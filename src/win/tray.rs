//! System tray icon + context menu.

use windows::core::w;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, LoadIconW, PostMessageW,
    SetForegroundWindow, TrackPopupMenu, HICON, IDI_APPLICATION, MF_SEPARATOR, MF_STRING,
    TPM_BOTTOMALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_NULL,
};

pub const CMD_OPEN: u32 = 1001;
pub const CMD_TOGGLE_BAR: u32 = 1002;
pub const CMD_QUIT: u32 = 1003;

const TRAY_ID: u32 = 1;

fn valid_icon(icon: HICON) -> HICON {
    if !icon.is_invalid() {
        icon
    } else {
        unsafe { LoadIconW(None, IDI_APPLICATION).unwrap_or_default() }
    }
}

fn data(hwnd: HWND, callback_msg: u32, icon: HICON) -> NOTIFYICONDATAW {
    let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ID;
    // Use standard NIF_MESSAGE | NIF_ICON | NIF_TIP without NIF_SHOWTIP so v0/v3
    // WM_LBUTTONUP / WM_RBUTTONUP lParam packing works consistently on Windows 10/11.
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = callback_msg;
    nid.hIcon = valid_icon(icon);
    for (i, c) in "T-BAR".encode_utf16().take(nid.szTip.len().saturating_sub(1)).enumerate() {
        nid.szTip[i] = c;
    }
    nid
}

/// Add (or modify if already present) the tray icon. Returns `true` on success.
pub fn add(hwnd: HWND, callback_msg: u32, icon: HICON) -> bool {
    let nid = data(hwnd, callback_msg, icon);
    unsafe {
        if Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
            return true;
        }
        // Fallback 1: icon already exists for (hwnd, uID).
        if Shell_NotifyIconW(NIM_MODIFY, &nid).as_bool() {
            return true;
        }
        // Fallback 2: clear any stale registration (e.g. from a crashed elevated run) and re-add.
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        Shell_NotifyIconW(NIM_ADD, &nid).as_bool()
    }
}

pub fn remove(hwnd: HWND) {
    let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ID;
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

/// Shows the tray menu at the cursor; returns the chosen command (0 = dismissed).
pub fn show_menu(hwnd: HWND) -> u32 {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return 0 };
        let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN as usize, w!("Open T-BAR"));
        let _ = AppendMenuW(menu, MF_STRING, CMD_TOGGLE_BAR as usize, w!("Show / Hide Bar"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(menu, MF_STRING, CMD_QUIT as usize, w!("Quit"));

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        // Required so the menu closes when the user clicks elsewhere.
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, pt.x, pt.y, Some(0), hwnd, None);
        let _ = PostMessageW(Some(hwnd), WM_NULL, Default::default(), Default::default());
        let _ = DestroyMenu(menu);
        cmd.0 as u32
    }
}
