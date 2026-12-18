use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
#[cfg(target_os = "windows")]
use std::thread;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessIdentity {
    pub pid: u32,
    creation_time: u64,
}

#[cfg(target_os = "windows")]
use std::ffi::c_void;
#[cfg(target_os = "windows")]
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_INVALID_PARAMETER, FILETIME, HANDLE, HWND,
    INVALID_HANDLE_VALUE, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
#[cfg(target_os = "windows")]
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
#[cfg(target_os = "windows")]
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
#[cfg(target_os = "windows")]
use windows_sys::Win32::System::Threading::{
    AttachThreadInput, GetCurrentThreadId, GetProcessTimes, OpenProcess,
    QueryFullProcessImageNameW, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE,
};
#[cfg(target_os = "windows")]
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
    VK_CONTROL,
};
#[cfg(target_os = "windows")]
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, GetForegroundWindow, GetWindowLongPtrW, GetWindowThreadProcessId,
    MessageBoxW, SetFocus, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    GWL_EXSTYLE, HWND_TOPMOST, MB_ICONERROR, MB_OK, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW,
    SW_HIDE, SW_SHOW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(target_os = "windows")]
const PROCESS_SUSPEND_RESUME: u32 = 0x0800;

pub(crate) fn hidden_command<S: AsRef<OsStr>>(program: S) -> Command {
    let command = Command::new(program);
    #[cfg(target_os = "windows")]
    let command = {
        use std::os::windows::process::CommandExt;
        let mut command = command;
        command.creation_flags(CREATE_NO_WINDOW);
        command
    };
    command
}

pub(crate) fn output_details(output: &Output) -> String {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    format!("{stdout} {stderr}")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(target_os = "windows")]
fn creation_time(handle: HANDLE) -> Result<u64, String> {
    // GetProcessTimes has four output parameters, not one required output
    // followed by optional null pointers. Provide valid storage for all of them.
    let mut created: FILETIME = unsafe { std::mem::zeroed() };
    let mut exited: FILETIME = unsafe { std::mem::zeroed() };
    let mut kernel: FILETIME = unsafe { std::mem::zeroed() };
    let mut user: FILETIME = unsafe { std::mem::zeroed() };
    let ok = unsafe { GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) };
    if ok == 0 {
        return Err(format!(
            "Could not read the process start time (Windows error {}).",
            unsafe { GetLastError() }
        ));
    }
    Ok(((created.dwHighDateTime as u64) << 32) | created.dwLowDateTime as u64)
}

/// A PID is reusable, so the creation time is part of every tracked identity.
pub fn identify_process(pid: u32) -> Result<Option<ProcessIdentity>, String> {
    #[cfg(target_os = "windows")]
    {
        let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if raw.is_null() {
            let error = unsafe { GetLastError() };
            if error == ERROR_INVALID_PARAMETER {
                return Ok(None);
            }
            return Err(format!(
                "Could not open process {pid} (Windows error {error})."
            ));
        }
        let handle = Handle(raw);
        return Ok(Some(ProcessIdentity {
            pid,
            creation_time: creation_time(handle.0)?,
        }));
    }
    #[cfg(not(target_os = "windows"))]
    {
        Ok(Some(ProcessIdentity {
            pid,
            creation_time: 0,
        }))
    }
}

/// Parses the quoting and backslash rules used by the Windows C runtime.
pub fn parse_args(input: &str) -> Result<Vec<String>, String> {
    if input.contains('\0') {
        return Err("Launch arguments cannot contain a null character.".to_string());
    }
    let chars: Vec<char> = input
        .trim_matches(|c| c == ' ' || c == '\t')
        .chars()
        .collect();
    let mut args = Vec::new();
    let mut current = String::new();
    let mut index = 0;
    let mut in_quotes = false;
    let mut started = false;

    while index < chars.len() {
        if chars[index] == '\\' {
            let start = index;
            while index < chars.len() && chars[index] == '\\' {
                index += 1;
            }
            let backslashes = index - start;

            if index < chars.len() && chars[index] == '"' {
                for _ in 0..backslashes / 2 {
                    current.push('\\');
                }
                started = true;
                if backslashes % 2 == 1 {
                    current.push('"');
                    index += 1;
                } else if in_quotes && index + 1 < chars.len() && chars[index + 1] == '"' {
                    current.push('"');
                    index += 2;
                } else {
                    in_quotes = !in_quotes;
                    index += 1;
                }
            } else {
                for _ in 0..backslashes {
                    current.push('\\');
                }
                started = true;
            }
            continue;
        }

        match chars[index] {
            '"' => {
                started = true;
                if in_quotes && index + 1 < chars.len() && chars[index + 1] == '"' {
                    current.push('"');
                    index += 2;
                } else {
                    in_quotes = !in_quotes;
                    index += 1;
                }
            }
            ' ' | '\t' if !in_quotes => {
                if started {
                    args.push(std::mem::take(&mut current));
                    started = false;
                }
                index += 1;
            }
            c => {
                current.push(c);
                started = true;
                index += 1;
            }
        }
    }

    if in_quotes {
        return Err("Launch arguments contain an unclosed quote.".to_string());
    }
    if started {
        args.push(current);
    }
    Ok(args)
}

#[cfg(target_os = "windows")]
#[derive(Debug)]
struct Handle(HANDLE);

#[cfg(target_os = "windows")]
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

// A Win32 handle has unique ownership here and may be waited on or closed from any thread.
#[cfg(target_os = "windows")]
unsafe impl Send for Handle {}

#[derive(Debug)]
pub struct ProcessWaitHandle {
    #[cfg(target_os = "windows")]
    handle: Handle,
}

impl ProcessWaitHandle {
    pub fn open(identity: ProcessIdentity) -> Result<Option<Self>, String> {
        #[cfg(target_os = "windows")]
        {
            let raw = unsafe {
                OpenProcess(
                    PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
                    0,
                    identity.pid,
                )
            };
            if raw.is_null() {
                let error = unsafe { GetLastError() };
                if error == ERROR_INVALID_PARAMETER {
                    return Ok(None);
                }
                return Err(format!(
                    "Could not open process {} (Windows error {error}).",
                    identity.pid
                ));
            }
            let handle = Handle(raw);
            if creation_time(handle.0)? != identity.creation_time {
                return Ok(None);
            }
            Ok(Some(Self { handle }))
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = identity;
            Ok(None)
        }
    }

    /// Returns true when the process exited and false when the timeout elapsed.
    pub fn wait(&self, timeout: Duration) -> Result<bool, String> {
        #[cfg(target_os = "windows")]
        {
            let millis = timeout.as_millis().min(u32::MAX as u128) as u32;
            let result = unsafe { WaitForSingleObject(self.handle.0, millis) };
            match result {
                WAIT_OBJECT_0 => Ok(true),
                WAIT_TIMEOUT => Ok(false),
                WAIT_FAILED => Err(format!(
                    "Waiting for a process failed (Windows error {}).",
                    unsafe { GetLastError() }
                )),
                other => Err(format!("Unexpected process wait result: {other}.")),
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = timeout;
            Ok(true)
        }
    }
}

#[cfg(target_os = "windows")]
fn with_processes(
    mut visitor: impl FnMut(&PROCESSENTRY32W) -> Result<bool, String>,
) -> Result<(), String> {
    let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if raw.is_null() || raw == INVALID_HANDLE_VALUE {
        return Err(format!(
            "Could not snapshot processes (Windows error {}).",
            unsafe { GetLastError() }
        ));
    }
    let snapshot = Handle(raw);
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;

    if unsafe { Process32FirstW(snapshot.0, &mut entry) } == 0 {
        return Ok(());
    }
    loop {
        if !visitor(&entry)? {
            break;
        }
        if unsafe { Process32NextW(snapshot.0, &mut entry) } == 0 {
            break;
        }
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn process_name(entry: &PROCESSENTRY32W) -> String {
    let len = entry
        .szExeFile
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(entry.szExeFile.len());
    String::from_utf16_lossy(&entry.szExeFile[..len])
}

pub fn find_process_by_name(target_name: &str) -> Result<Option<ProcessIdentity>, String> {
    if is_protected_process_name(target_name) {
        return Err(format!(
            "\"{target_name}\" is a system process and is never used as an overlay tool."
        ));
    }
    #[cfg(target_os = "windows")]
    {
        let target = target_name.to_lowercase();
        let mut found = None;
        with_processes(|entry| {
            if process_name(entry).to_lowercase() == target {
                if let Some(identity) = identify_process(entry.th32ProcessID)? {
                    found = Some(identity);
                    return Ok(false);
                }
            }
            Ok(true)
        })?;
        Ok(found)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = target_name;
        Ok(None)
    }
}

/// Process names that T-BAR must never look up by name. Overlay tools are
/// found and, when T-BAR started them, closed again — a misconfigured tool name
/// pointing at a shell or system process would otherwise be killed by mistake.
fn is_protected_process_name(name: &str) -> bool {
    const PROTECTED: &[&str] = &[
        "system",
        "system idle process",
        "registry",
        "smss.exe",
        "csrss.exe",
        "wininit.exe",
        "winlogon.exe",
        "services.exe",
        "lsass.exe",
        "svchost.exe",
        "dwm.exe",
        "explorer.exe",
        "taskhostw.exe",
        "sihost.exe",
        "ctfmon.exe",
        "conhost.exe",
        "ps5-launcher.exe",
        "t-bar.exe",
    ];
    let normalized = name.trim().to_lowercase();
    PROTECTED.iter().any(|blocked| *blocked == normalized)
}

/// Normalises an already-resolved absolute path. Windows returns canonical
/// paths from the process API and canonicalize() is idempotent, so this avoids
/// a filesystem round-trip on every comparison in the scan loops.
#[cfg(target_os = "windows")]
fn resolved_path_key(path: &Path) -> String {
    let text = path.to_string_lossy();
    text.strip_prefix("\\\\?\\").unwrap_or(&text).to_lowercase()
}

#[cfg(target_os = "windows")]
fn path_key(path: &Path) -> String {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    resolved_path_key(&resolved)
}

/// Platform-neutral path identity used for cache bookkeeping. Unlike `path_key`
/// it performs no filesystem access, so it works for paths that no longer exist.
pub(crate) fn normalized_path_key(path: &Path) -> String {
    #[cfg(target_os = "windows")]
    {
        resolved_path_key(path)
    }
    #[cfg(not(target_os = "windows"))]
    {
        path.to_string_lossy().into_owned()
    }
}

#[cfg(target_os = "windows")]
fn process_details(pid: u32) -> Result<Option<(PathBuf, u64)>, String> {
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if raw.is_null() {
        let error = unsafe { GetLastError() };
        if error == ERROR_INVALID_PARAMETER {
            return Ok(None);
        }
        return Err(format!(
            "Could not query process {pid} (Windows error {error})."
        ));
    }
    let handle = Handle(raw);
    let started = creation_time(handle.0)?;
    let mut buffer = vec![0u16; 32_768];
    let mut size = buffer.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(handle.0, 0, buffer.as_mut_ptr(), &mut size) };
    if ok == 0 {
        return Err(format!(
            "Could not read the executable path for process {pid} (Windows error {}).",
            unsafe { GetLastError() }
        ));
    }
    buffer.truncate(size as usize);
    Ok(Some((
        PathBuf::from(String::from_utf16_lossy(&buffer)),
        started,
    )))
}

pub fn process_matches(identity: ProcessIdentity, path: &Path) -> Result<bool, String> {
    #[cfg(target_os = "windows")]
    {
        let Some((actual, started)) = process_details(identity.pid)? else {
            return Ok(false);
        };
        Ok(started == identity.creation_time && resolved_path_key(&actual) == path_key(path))
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (identity, path);
        Ok(false)
    }
}

/// Finds a process by canonical executable path, using the filename only as a fast prefilter.
pub fn find_process_by_path(path: &Path) -> Result<Option<ProcessIdentity>, String> {
    #[cfg(target_os = "windows")]
    {
        let resolved = std::fs::canonicalize(path)
            .map_err(|e| format!("Could not resolve {}: {e}", path.display()))?;
        let target_key = resolved_path_key(&resolved);
        let Some(target_name) = resolved.file_name().and_then(|n| n.to_str()) else {
            return Ok(None);
        };
        let target_name = target_name.to_lowercase();
        let mut found = None;

        with_processes(|entry| {
            if process_name(entry).to_lowercase() != target_name {
                return Ok(true);
            }
            let pid = entry.th32ProcessID;
            let Some((actual, started)) = process_details(pid)? else {
                return Ok(true);
            };
            if resolved_path_key(&actual) == target_key {
                found = Some(ProcessIdentity {
                    pid,
                    creation_time: started,
                });
                return Ok(false);
            }
            Ok(true)
        })?;
        Ok(found)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = path;
        Ok(None)
    }
}

/// Finds the first running process matching any of `paths` with a single
/// process snapshot. Returns the index of the matched path.
pub fn find_process_among_paths(
    paths: &[PathBuf],
) -> Result<Option<(usize, ProcessIdentity)>, String> {
    #[cfg(target_os = "windows")]
    {
        use std::collections::HashMap;

        let mut by_name: HashMap<String, Vec<(usize, String)>> = HashMap::new();
        for (index, path) in paths.iter().enumerate() {
            let Ok(resolved) = std::fs::canonicalize(path) else {
                continue;
            };
            let Some(name) = resolved.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            by_name
                .entry(name.to_lowercase())
                .or_default()
                .push((index, resolved_path_key(&resolved)));
        }
        if by_name.is_empty() {
            return Ok(None);
        }

        let mut found = None;
        with_processes(|entry| {
            let name = process_name(entry).to_lowercase();
            let Some(candidates) = by_name.get(&name) else {
                return Ok(true);
            };
            let pid = entry.th32ProcessID;
            let Some((actual, started)) = process_details(pid)? else {
                return Ok(true);
            };
            let actual_key = resolved_path_key(&actual);
            if let Some((index, _)) = candidates.iter().find(|(_, key)| key == &actual_key) {
                found = Some((
                    *index,
                    ProcessIdentity {
                        pid,
                        creation_time: started,
                    },
                ));
                return Ok(false);
            }
            Ok(true)
        })?;
        Ok(found)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = paths;
        Ok(None)
    }
}

/// Starts a tool directly and returns its start identity and canonical path.
pub fn spawn_tool(path: &Path, args: &[&str]) -> Result<(ProcessIdentity, PathBuf), String> {
    #[cfg(target_os = "windows")]
    {
        let canonical = std::fs::canonicalize(path)
            .map_err(|e| format!("Could not resolve {}: {e}", path.display()))?;
        let work_dir = canonical.parent().unwrap_or_else(|| Path::new("."));
        let mut child = hidden_command(&canonical)
            .current_dir(work_dir)
            .args(args)
            .spawn()
            .map_err(|e| format!("Could not start {}: {e}", canonical.display()))?;
        let pid = child.id();
        let identity = match identify_process(pid) {
            Ok(Some(identity)) => identity,
            Ok(None) => {
                let _ = child.wait();
                return Err(format!("{} exited during startup.", canonical.display()));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("Could not identify the started tool: {e}"));
            }
        };
        // Dropping a Windows Child closes our handle; it does not terminate the tool.
        Ok((identity, canonical))
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (path, args);
        Err("Overlay tools are only supported on Windows.".to_string())
    }
}

/// Kills a process tree and verifies the original process handle was signaled.
pub fn kill_process_tree(identity: ProcessIdentity, timeout: Duration) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        let pid = identity.pid;
        let Some(wait_handle) = ProcessWaitHandle::open(identity)? else {
            // The original exited, or its PID was reused; never signal the replacement.
            return Ok(());
        };
        let output = hidden_command("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .output()
            .map_err(|e| format!("Could not run taskkill for PID {pid}: {e}"))?;

        if !output.status.success() {
            if matches!(wait_handle.wait(Duration::ZERO), Ok(true)) {
                return Ok(());
            }
            let details = output_details(&output);
            return Err(format!(
                "taskkill failed for PID {pid}: {}",
                if details.is_empty() {
                    "No error details were provided.".to_string()
                } else {
                    details
                }
            ));
        }

        if wait_handle.wait(timeout)? {
            Ok(())
        } else {
            Err(format!("Process {pid} did not exit within {timeout:?}."))
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (identity, timeout);
        Err("Force kill is only supported on Windows.".to_string())
    }
}

#[cfg(target_os = "windows")]
type NtProcessFn = unsafe extern "system" fn(HANDLE) -> i32;

#[cfg(target_os = "windows")]
fn call_nt_process_fn(
    identity: ProcessIdentity,
    fn_name: &[u8],
    operation: &str,
) -> Result<bool, String> {
    let pid = identity.pid;
    let module_name: Vec<u16> = "ntdll.dll".encode_utf16().chain(Some(0)).collect();
    let module = unsafe { GetModuleHandleW(module_name.as_ptr()) };
    if module.is_null() {
        return Err("ntdll.dll is not loaded.".to_string());
    }
    let procedure = unsafe { GetProcAddress(module, fn_name.as_ptr()) }
        .ok_or_else(|| format!("Could not locate {operation}."))?;
    let function: NtProcessFn = unsafe { std::mem::transmute(procedure as *const c_void) };

    let raw = unsafe {
        OpenProcess(
            PROCESS_SUSPEND_RESUME | PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            pid,
        )
    };
    if raw.is_null() {
        let error = unsafe { GetLastError() };
        if error == ERROR_INVALID_PARAMETER {
            return Ok(false);
        }
        return Err(format!(
            "Could not open process {pid} (Windows error {error})."
        ));
    }
    let handle = Handle(raw);
    if creation_time(handle.0)? != identity.creation_time {
        return Ok(false);
    }
    let status = unsafe { function(handle.0) };
    if status == 0 {
        Ok(true)
    } else {
        Err(format!(
            "{operation} failed for PID {pid} (NTSTATUS 0x{:08x}).",
            status as u32
        ))
    }
}

/// Returns Ok(false) when the process no longer exists.
pub fn suspend_process(identity: ProcessIdentity) -> Result<bool, String> {
    #[cfg(target_os = "windows")]
    {
        call_nt_process_fn(identity, b"NtSuspendProcess\0", "Suspend")
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = identity;
        Ok(false)
    }
}

/// Returns Ok(false) when the process no longer exists.
pub fn resume_process(identity: ProcessIdentity) -> Result<bool, String> {
    #[cfg(target_os = "windows")]
    {
        call_nt_process_fn(identity, b"NtResumeProcess\0", "Resume")
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = identity;
        Ok(false)
    }
}

/// Shows a modal error box. Release builds have no console, so this is the
/// only way a fatal error reaches the player.
pub fn show_error_box(title: &str, message: &str) {
    #[cfg(target_os = "windows")]
    {
        let text: Vec<u16> = message.encode_utf16().chain(Some(0)).collect();
        let title: Vec<u16> = title.encode_utf16().chain(Some(0)).collect();
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                text.as_ptr(),
                title.as_ptr(),
                MB_OK | MB_ICONERROR,
            );
        }
    }
    #[cfg(not(target_os = "windows"))]
    eprintln!("{title}: {message}");
}

pub fn show_startup_error(message: &str) {
    show_error_box("T-BAR could not start", message);
}

#[cfg(target_os = "windows")]
pub fn get_foreground_hwnd() -> isize {
    unsafe { GetForegroundWindow() as isize }
}

#[cfg(target_os = "windows")]
pub fn restore_foreground_hwnd(hwnd_val: isize) {
    if hwnd_val == 0 {
        return;
    }
    focus_window(hwnd_val as HWND);
}

/// Gives `hwnd` the foreground even when another process currently owns it.
/// Windows ignores `SetForegroundWindow` from a background thread unless the
/// caller shares input state with the foreground thread, so attach first.
#[cfg(target_os = "windows")]
fn focus_window(hwnd: HWND) {
    unsafe {
        let foreground = GetForegroundWindow();
        if foreground == hwnd {
            return;
        }
        let target_thread = GetWindowThreadProcessId(hwnd, std::ptr::null_mut());
        let current_thread = GetCurrentThreadId();
        let foreground_thread = if foreground.is_null() {
            0
        } else {
            GetWindowThreadProcessId(foreground, std::ptr::null_mut())
        };

        let attached_target = target_thread != 0
            && target_thread != current_thread
            && AttachThreadInput(current_thread, target_thread, 1) != 0;
        let attached_foreground = foreground_thread != 0
            && foreground_thread != current_thread
            && foreground_thread != target_thread
            && AttachThreadInput(current_thread, foreground_thread, 1) != 0;

        BringWindowToTop(hwnd);
        SetForegroundWindow(hwnd);
        SetFocus(hwnd);

        if attached_foreground {
            AttachThreadInput(current_thread, foreground_thread, 0);
        }
        if attached_target {
            AttachThreadInput(current_thread, target_thread, 0);
        }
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
        SetWindowLongPtrW(
            hwnd,
            GWL_EXSTYLE,
            ex_style | (WS_EX_TOOLWINDOW as isize) | (WS_EX_TOPMOST as isize),
        );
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
        focus_window(hwnd);
    }
}

#[cfg(target_os = "windows")]
pub fn hide_bar_hard(hwnd_val: isize) {
    if hwnd_val != 0 {
        unsafe {
            ShowWindow(hwnd_val as HWND, SW_HIDE);
        }
    }
}

#[cfg(target_os = "windows")]
fn send_single_key(vk: u16, flags: u32) -> Result<(), String> {
    unsafe {
        let scan = MapVirtualKeyW(vk as u32, 0) as u16;
        if scan == 0 {
            return Err(format!("Could not map virtual key {vk}."));
        }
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
        if SendInput(1, &input, std::mem::size_of::<INPUT>() as i32) == 0 {
            return Err(format!("SendInput failed for key {vk}."));
        }
    }
    Ok(())
}

#[cfg(target_os = "windows")]
pub fn send_ctrl_q() -> Result<(), String> {
    let vk_q = b'Q' as u16;
    send_single_key(VK_CONTROL, 0)?;
    let mut first_error = None;

    thread::sleep(Duration::from_millis(20));
    if let Err(e) = send_single_key(vk_q, 0) {
        first_error = Some(e);
    }
    thread::sleep(Duration::from_millis(45));
    if let Err(e) = send_single_key(vk_q, KEYEVENTF_KEYUP) {
        if first_error.is_none() {
            first_error = Some(e);
        }
    }
    thread::sleep(Duration::from_millis(20));
    if let Err(e) = send_single_key(VK_CONTROL, KEYEVENTF_KEYUP) {
        if first_error.is_none() {
            first_error = Some(e);
        }
    }

    match first_error {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

#[cfg(not(target_os = "windows"))]
pub fn send_ctrl_q() -> Result<(), String> {
    Err("OSD hotkeys are only supported on Windows.".to_string())
}

#[cfg(test)]
mod tests {
    use super::{is_protected_process_name, parse_args};

    #[test]
    fn system_processes_are_never_treated_as_overlay_tools() {
        for name in ["explorer.exe", "csrss.exe", "System", "LSASS.EXE", " smss.exe "] {
            assert!(is_protected_process_name(name), "{name} must be protected");
        }
        for name in ["MSIAfterburner.exe", "RTSS.exe", "Notepad.exe"] {
            assert!(!is_protected_process_name(name), "{name} must stay usable");
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn reads_current_process_creation_time() {
        let handle = unsafe { windows_sys::Win32::System::Threading::GetCurrentProcess() };
        let created = super::creation_time(handle).expect("GetProcessTimes should succeed");
        assert_ne!(created, 0);
    }

    #[test]
    fn parses_plain_and_quoted_arguments() {
        assert_eq!(
            parse_args(r#""C:\My Saves\slot 1.sav" --player "Player One""#).unwrap(),
            ["C:\\My Saves\\slot 1.sav", "--player", "Player One"]
        );
        assert_eq!(
            parse_args("  -fullscreen   -dx12  ").unwrap(),
            ["-fullscreen", "-dx12"]
        );
        assert!(parse_args("   ").unwrap().is_empty());
    }

    #[test]
    fn preserves_empty_escaped_and_trailing_backslash_arguments() {
        assert_eq!(
            parse_args(r#"--literal \"quoted\" --empty """#).unwrap(),
            ["--literal", "\"quoted\"", "--empty", ""]
        );
        assert_eq!(
            parse_args(r#""C:\Games\\" next"#).unwrap(),
            ["C:\\Games\\", "next"]
        );
    }

    #[test]
    fn follows_c_runtime_whitespace_and_escaped_quote_rules() {
        assert_eq!(parse_args("one\ttwo").unwrap(), ["one", "two"]);
        assert_eq!(parse_args("one\u{a0}two").unwrap(), ["one\u{a0}two"]);
        assert_eq!(parse_args(r#""a""b""#).unwrap(), [r#"a"b"#]);
    }

    #[test]
    fn rejects_unclosed_quotes_and_null_characters() {
        assert!(parse_args("--name \"unfinished").is_err());
        assert!(parse_args("bad\0arg").is_err());
    }
}
