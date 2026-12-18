use std::os::windows::process::CommandExt;
use std::process::Command;
use std::thread;
use std::time::Duration;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const PROCESS_SUSPEND_RESUME: u32 = 0x0800;

#[cfg(target_os = "windows")]
use std::ffi::c_void;
#[cfg(target_os = "windows")]
use windows_sys::Win32::Foundation::{CloseHandle, HWND, INVALID_HANDLE_VALUE};
#[cfg(target_os = "windows")]
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
#[cfg(target_os = "windows")]
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
#[cfg(target_os = "windows")]
use windows_sys::Win32::System::Threading::OpenProcess;
#[cfg(target_os = "windows")]
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
    VK_CONTROL,
};
#[cfg(target_os = "windows")]
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowLongPtrW, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, GWL_EXSTYLE, HWND_TOPMOST, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE,
    SW_SHOW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};

#[cfg(target_os = "windows")]
pub fn get_foreground_hwnd() -> isize {
    unsafe { GetForegroundWindow() as isize }
}

#[cfg(target_os = "windows")]
pub fn restore_foreground_hwnd(hwnd_val: isize) {
    if hwnd_val == 0 {
        return;
    }
    unsafe {
        let hwnd = hwnd_val as HWND;
        let _ = SetForegroundWindow(hwnd);
    }
}

#[cfg(target_os = "windows")]
pub fn show_bar_and_focus(hwnd_val: isize) {
    if hwnd_val == 0 {
        return;
    }
    unsafe {
        let hwnd = hwnd_val as HWND;
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let new_style = ex_style | (WS_EX_TOOLWINDOW as isize) | (WS_EX_TOPMOST as isize);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_style);

        ShowWindow(hwnd, SW_SHOW);
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
        );
        let _ = SetForegroundWindow(hwnd);
    }
}

#[cfg(target_os = "windows")]
pub fn hide_bar_hard(hwnd_val: isize) {
    if hwnd_val == 0 {
        return;
    }
    unsafe {
        ShowWindow(hwnd_val as HWND, SW_HIDE);
    }
}

#[cfg(target_os = "windows")]
type NtProcessFn = unsafe extern "system" fn(*mut c_void) -> i32;

#[cfg(target_os = "windows")]
fn call_nt_process_fn(pid: u32, fn_name: &[u8]) -> bool {
    unsafe {
        let ntdll_w: Vec<u16> = "ntdll.dll".encode_utf16().chain(std::iter::once(0)).collect();
        let hmod = LoadLibraryW(ntdll_w.as_ptr());
        if hmod.is_null() {
            return false;
        }
        let Some(proc) = GetProcAddress(hmod, fn_name.as_ptr()) else {
            return false;
        };
        let func: NtProcessFn = std::mem::transmute(proc as *const c_void);

        let handle = OpenProcess(PROCESS_SUSPEND_RESUME, 0, pid);
        if handle.is_null() {
            return false;
        }
        let status = func(handle);
        CloseHandle(handle);
        status == 0
    }
}

#[cfg(target_os = "windows")]
pub fn suspend_process(pid: u32) -> bool {
    call_nt_process_fn(pid, b"NtSuspendProcess\0")
}

#[cfg(target_os = "windows")]
pub fn resume_process(pid: u32) -> bool {
    call_nt_process_fn(pid, b"NtResumeProcess\0")
}

#[cfg(target_os = "windows")]
pub fn find_process_id_by_name(target_name: &str) -> Option<u32> {
    let target_lower = target_name.to_lowercase();
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;

        if Process32FirstW(snapshot, &mut entry) != 0 {
            loop {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..len]).to_lowercase();
                if name == target_lower {
                    let pid = entry.th32ProcessID;
                    CloseHandle(snapshot);
                    return Some(pid);
                }
                if Process32NextW(snapshot, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snapshot);
    }
    None
}

/// Returns (msi_afterburner_running, rtss_running)
pub fn get_overlay_tools_status() -> (bool, bool) {
    #[cfg(target_os = "windows")]
    {
        let msi = find_process_id_by_name("MSIAfterburner.exe").is_some();
        let rtss = find_process_id_by_name("RTSS.exe").is_some();
        return (msi, rtss);
    }
    #[cfg(not(target_os = "windows"))]
    (false, false)
}

fn start_process_shell(path: &std::path::Path, args: Option<&str>) -> Result<(), String> {
    let work_dir = path.parent().unwrap_or_else(|| std::path::Path::new("."));
    let script = if args.is_some() {
        "Start-Process -FilePath $env:APP_EXE -WorkingDirectory $env:APP_DIR -ArgumentList $env:APP_ARGS"
    } else {
        "Start-Process -FilePath $env:APP_EXE -WorkingDirectory $env:APP_DIR"
    };

    let mut cmd = Command::new("powershell");
    cmd.args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", script])
        .env("APP_EXE", path.to_string_lossy().as_ref())
        .env("APP_DIR", work_dir.to_string_lossy().as_ref())
        .creation_flags(CREATE_NO_WINDOW);

    if let Some(a) = args {
        cmd.env("APP_ARGS", a);
    }

    let status = cmd.status().map_err(|e| format!("Failed to start app: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("Windows could not start {}", path.display()))
    }
}

#[cfg(target_os = "windows")]
pub fn ensure_afterburner_running(afterburner_path: String) {
    if afterburner_path.trim().is_empty() {
        return;
    }
    if find_process_id_by_name("MSIAfterburner.exe").is_some() {
        return;
    }
    let path = std::path::PathBuf::from(&afterburner_path);
    if !path.exists() {
        return;
    }

    thread::spawn(move || {
        let _ = start_process_shell(&path, Some("-m"));
    });
}

pub fn close_afterburner_and_rtss() {
    for exe in ["RTSS.exe", "MSIAfterburner.exe"] {
        let _ = Command::new("taskkill")
            .args(["/IM", exe, "/T", "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }
}

#[cfg(target_os = "windows")]
pub fn send_ctrl_q() -> Result<(), String> {
    let vk_q: u16 = b'Q' as u16;
    send_single_key(VK_CONTROL, 0)?;
    thread::sleep(Duration::from_millis(20));
    send_single_key(vk_q, 0)?;
    thread::sleep(Duration::from_millis(45));
    send_single_key(vk_q, KEYEVENTF_KEYUP)?;
    thread::sleep(Duration::from_millis(20));
    send_single_key(VK_CONTROL, KEYEVENTF_KEYUP)?;
    Ok(())
}

#[cfg(target_os = "windows")]
fn send_single_key(vk: u16, flags: u32) -> Result<(), String> {
    unsafe {
        let scan = MapVirtualKeyW(vk as u32, 0) as u16;
        let input = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: scan,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        let sent = SendInput(1, &input, std::mem::size_of::<INPUT>() as i32);
        if sent == 0 {
            return Err("SendInput blocked".to_string());
        }
    }
    Ok(())
}
