//! Native Win32 operations for Milestone 5 Overlay Bar:
//! * `NtSuspendProcess` / `NtResumeProcess` with `suspend_journal` crash recovery
//! * Foreground window save/restore
//! * Fixed `Ctrl + Q` OSD toggle via `SendInput` hardware scan codes (20/45/20 ms)
//! * Windows reduced-motion query (`SPI_GETCLIENTAREAANIMATION`)

use std::ffi::c_void;
use std::path::Path;
use std::thread;
use std::time::Duration;

use windows::core::w;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_SUSPEND_RESUME};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE,
    MAPVK_VK_TO_VSC, VK_CONTROL,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, IsWindow, SetForegroundWindow, SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
};

use tbar::overlay_state::InFlight;
use tbar::process_mgr::win32::process_identity;
use tbar::suspend_journal::{self, JournalEntry, RecoveryOutcome};

type NtFn = unsafe extern "system" fn(HANDLE) -> i32;

fn resolve_nt_proc(name: &[u8]) -> Result<NtFn, String> {
    unsafe {
        let h = GetModuleHandleW(w!("ntdll.dll")).map_err(|e| e.to_string())?;
        let p = GetProcAddress(h, windows::core::PCSTR(name.as_ptr()));
        match p {
            Some(f) => Ok(std::mem::transmute::<unsafe extern "system" fn() -> isize, NtFn>(f)),
            None => Err(format!("ntdll entry point {:?} missing", String::from_utf8_lossy(name))),
        }
    }
}

fn nt_suspend_fn() -> Result<NtFn, String> {
    static FN: std::sync::OnceLock<Result<NtFn, String>> = std::sync::OnceLock::new();
    FN.get_or_init(|| resolve_nt_proc(b"NtSuspendProcess\0")).clone()
}

fn nt_resume_fn() -> Result<NtFn, String> {
    static FN: std::sync::OnceLock<Result<NtFn, String>> = std::sync::OnceLock::new();
    FN.get_or_init(|| resolve_nt_proc(b"NtResumeProcess\0")).clone()
}

pub fn suspend_pid(pid: u32) -> Result<(), String> {
    // Resolve before OpenProcess so a missing entry point cannot leak the handle.
    let f = nt_suspend_fn()?;
    let h = unsafe { OpenProcess(PROCESS_SUSPEND_RESUME, false, pid) }
        .map_err(|e| format!("OpenProcess(SUSPEND_RESUME) failed for {pid}: {e}"))?;
    let status = unsafe { f(h) };
    unsafe {
        let _ = CloseHandle(h);
    }
    if status >= 0 {
        Ok(())
    } else {
        Err(format!("NtSuspendProcess failed (NTSTATUS 0x{:08x})", status as u32))
    }
}

pub fn resume_pid(pid: u32) -> Result<(), String> {
    let f = nt_resume_fn()?;
    let h = unsafe { OpenProcess(PROCESS_SUSPEND_RESUME, false, pid) }
        .map_err(|e| format!("OpenProcess(SUSPEND_RESUME) failed for {pid}: {e}"))?;
    let status = unsafe { f(h) };
    unsafe {
        let _ = CloseHandle(h);
    }
    if status >= 0 {
        Ok(())
    } else {
        Err(format!("NtResumeProcess failed (NTSTATUS 0x{:08x})", status as u32))
    }
}

/// Write `suspend_journal.json` FIRST, then call `NtSuspendProcess`.
/// If suspending fails, the journal is cleared so nothing is left stale.
pub fn suspend_with_journal(data_dir: &Path, pid: u32) -> Result<JournalEntry, String> {
    let (creation_time, exe_path) = process_identity(pid)
        .ok_or_else(|| format!("Cannot identify process {pid} (it may have exited)."))?;
    let entry = JournalEntry {
        pid,
        creation_time,
        exe_path,
        suspended_at_ms: suspend_journal::now_ms(),
    };
    suspend_journal::write_entry(data_dir, &entry)
        .map_err(|e| format!("Refusing to suspend without a recovery journal: {e}"))?;
    match suspend_pid(pid) {
        Ok(()) => Ok(entry),
        Err(e) => {
            let _ = suspend_journal::clear(data_dir);
            Err(e)
        }
    }
}

/// Verify the journal's PID, creation time, and executable path match before calling `NtResumeProcess`,
/// and clear `suspend_journal.json` only after the process is confirmed gone or resumed.
pub fn resume_with_journal(data_dir: &Path, pid: u32) -> Result<(), String> {
    let entry = match suspend_journal::read(data_dir)? {
        Some(e) => e,
        None => return Ok(()),
    };
    if entry.pid != pid {
        // Never query or clear a journal belonging to a different suspended PID.
        return Err(format!(
            "Refused to resume PID {pid}: suspend_journal.json tracks PID {}",
            entry.pid
        ));
    }
    let Some((creation, path)) = process_identity(pid) else {
        // Process already exited; clear the stale journal entry.
        let _ = suspend_journal::clear(data_dir);
        return Ok(());
    };
    if creation != entry.creation_time || !suspend_journal::same_exe(&path, &entry.exe_path) {
        // PID was recycled or does not match the suspended process; never resume an unrelated process.
        let _ = suspend_journal::clear(data_dir);
        return Err(format!(
            "Refused to resume PID {pid}: process identity no longer matches suspend_journal.json ({})",
            entry.exe_path
        ));
    }
    let r = resume_pid(pid);
    if r.is_ok() {
        let _ = suspend_journal::clear(data_dir);
    }
    r
}

/// Startup recovery: auto-resume any leftover process whose PID + creation_time + exe_path match.
pub fn recover_journal_at_startup(data_dir: &Path) -> Vec<RecoveryOutcome> {
    suspend_journal::recover_at_startup(
        data_dir,
        |pid| process_identity(pid),
        |pid| resume_pid(pid),
    )
}

pub fn foreground_window() -> usize {
    unsafe { GetForegroundWindow().0 as usize }
}

pub fn restore_foreground(hwnd_usize: usize) {
    if hwnd_usize == 0 {
        return;
    }
    unsafe {
        let h = HWND(hwnd_usize as *mut c_void);
        if IsWindow(Some(h)).as_bool() {
            let _ = SetForegroundWindow(h);
        }
    }
}

/// Respect Windows "Show animations in Windows" accessibility setting.
pub fn reduced_motion() -> bool {
    let mut enabled: i32 = 1;
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some(&mut enabled as *mut i32 as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    ok.is_ok() && enabled == 0
}

// ---- OSD hotkey: fixed Ctrl + Q --------------------------------------------

static OSD_GUARD: InFlight = InFlight::new();

fn key_input(scan: u16, key_up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: Default::default(),
                wScan: scan,
                dwFlags: if key_up { KEYEVENTF_SCANCODE | KEYEVENTF_KEYUP } else { KEYEVENTF_SCANCODE },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// Sends `Ctrl + Q` using hardware scan codes (`MapVirtualKeyW`) with real 20 / 45 / 20 ms delays.
/// Guarded by an in-flight latch so double-presses never double-toggle.
pub fn send_ctrl_q() -> Result<(), String> {
    let _guard = OSD_GUARD.try_acquire().ok_or_else(|| "OSD toggle already in progress.".to_string())?;
    let (ctrl_scan, q_scan) = unsafe {
        (
            MapVirtualKeyW(VK_CONTROL.0 as u32, MAPVK_VK_TO_VSC) as u16,
            MapVirtualKeyW(b'Q' as u32, MAPVK_VK_TO_VSC) as u16,
        )
    };
    if ctrl_scan == 0 || q_scan == 0 {
        return Err("Could not look up scan codes for Ctrl / Q.".into());
    }
    unsafe {
        let batch1 = [key_input(ctrl_scan, false)];
        if SendInput(&batch1, std::mem::size_of::<INPUT>() as i32) != 1 {
            return Err("Windows blocked SendInput for Ctrl.".into());
        }
        thread::sleep(Duration::from_millis(20));

        let batch2 = [key_input(q_scan, false)];
        let q_down_ok = SendInput(&batch2, std::mem::size_of::<INPUT>() as i32) == 1;
        if !q_down_ok {
            let release_ctrl = [key_input(ctrl_scan, true)];
            let _ = SendInput(&release_ctrl, std::mem::size_of::<INPUT>() as i32);
            return Err("Windows blocked SendInput for Q.".into());
        }
        thread::sleep(Duration::from_millis(45));

        let batch3 = [key_input(q_scan, true), key_input(ctrl_scan, true)];
        let sent_up = SendInput(&batch3, std::mem::size_of::<INPUT>() as i32);
        if sent_up != 2 {
            if sent_up == 0 {
                let _ = SendInput(&[key_input(q_scan, true)], std::mem::size_of::<INPUT>() as i32);
            }
            let _ = SendInput(&[key_input(ctrl_scan, true)], std::mem::size_of::<INPUT>() as i32);
            return Err("Windows blocked SendInput while releasing Ctrl+Q.".into());
        }
        thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}
