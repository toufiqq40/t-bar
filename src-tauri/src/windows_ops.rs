use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
#[cfg(target_os = "windows")]
use std::thread;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProcessIdentity {
    pub pid: u32,
    pub creation_time: u64,
}

#[cfg(target_os = "windows")]
use std::ffi::c_void;
#[cfg(target_os = "windows")]
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, ERROR_NO_MORE_FILES,
    FILETIME, HANDLE, HWND, INVALID_HANDLE_VALUE, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
#[cfg(target_os = "windows")]
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
#[cfg(target_os = "windows")]
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
#[cfg(target_os = "windows")]
use windows_sys::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, QueryFullProcessImageNameW, WaitForSingleObject,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
};
#[cfg(target_os = "windows")]
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
    VK_CONTROL,
};
#[cfg(target_os = "windows")]
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowLongPtrW, MessageBoxW, SetForegroundWindow, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, GWL_EXSTYLE, HWND_TOPMOST, MB_ICONERROR, MB_OK, SWP_NOMOVE,
    SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, SW_SHOW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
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

/// One step of process enumeration: `Ok(true)` yielded an entry, `Ok(false)`
/// reached the normal end of the list, and `Err` means the scan could not be
/// trusted to be complete. A failed snapshot must never look like "no
/// matching process" to game detection or session tracking.
#[cfg(target_os = "windows")]
trait ProcessScan {
    fn first(&mut self, entry: &mut PROCESSENTRY32W) -> Result<bool, String>;
    fn next(&mut self, entry: &mut PROCESSENTRY32W) -> Result<bool, String>;
}

/// ERROR_NO_MORE_FILES is the documented end of ToolHelp enumeration; every
/// other failure code must surface as an error instead of an empty scan.
#[cfg(target_os = "windows")]
fn check_enumeration_end(error: u32, call: &str) -> Result<(), String> {
    if error == ERROR_NO_MORE_FILES {
        Ok(())
    } else {
        Err(format!(
            "Could not enumerate processes with {call} (Windows error {error})."
        ))
    }
}

#[cfg(target_os = "windows")]
struct ToolHelpScan {
    snapshot: Handle,
}

#[cfg(target_os = "windows")]
impl ToolHelpScan {
    fn open() -> Result<Self, String> {
        let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if raw.is_null() || raw == INVALID_HANDLE_VALUE {
            return Err(format!(
                "Could not snapshot processes (Windows error {}).",
                unsafe { GetLastError() }
            ));
        }
        Ok(Self {
            snapshot: Handle(raw),
        })
    }
}

#[cfg(target_os = "windows")]
impl ProcessScan for ToolHelpScan {
    fn first(&mut self, entry: &mut PROCESSENTRY32W) -> Result<bool, String> {
        if unsafe { Process32FirstW(self.snapshot.0, entry) } != 0 {
            return Ok(true);
        }
        // Read the failure code immediately so a stale last-error cannot
        // masquerade as the end of the list (or vice versa).
        check_enumeration_end(unsafe { GetLastError() }, "Process32FirstW")?;
        Ok(false)
    }

    fn next(&mut self, entry: &mut PROCESSENTRY32W) -> Result<bool, String> {
        if unsafe { Process32NextW(self.snapshot.0, entry) } != 0 {
            return Ok(true);
        }
        check_enumeration_end(unsafe { GetLastError() }, "Process32NextW")?;
        Ok(false)
    }
}

#[cfg(target_os = "windows")]
fn walk_processes(
    scan: &mut impl ProcessScan,
    mut visitor: impl FnMut(&PROCESSENTRY32W) -> Result<bool, String>,
) -> Result<(), String> {
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;

    if !scan.first(&mut entry)? {
        return Ok(());
    }
    loop {
        if !visitor(&entry)? {
            return Ok(());
        }
        if !scan.next(&mut entry)? {
            return Ok(());
        }
    }
}

#[cfg(target_os = "windows")]
fn with_processes(
    visitor: impl FnMut(&PROCESSENTRY32W) -> Result<bool, String>,
) -> Result<(), String> {
    let mut scan = ToolHelpScan::open()?;
    walk_processes(&mut scan, visitor)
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

/// Why a query against one process failed. Discovery (`find_process_by_path`,
/// `find_process_among_paths`) skips candidates it cannot verify so a single
/// protected name-collision cannot abort the whole search, while operations
/// against an already identified process still surface access failures.
#[cfg(target_os = "windows")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessQueryError {
    /// The process exited, or its PID was recycled, during enumeration.
    Gone,
    /// The process exists but refused the query — typically a protected
    /// process that merely shares a candidate's executable filename.
    Inaccessible(String),
    /// A failure that is not attributable to one candidate process.
    Fatal(String),
}

#[cfg(target_os = "windows")]
impl ProcessQueryError {
    /// Failures discovery may skip past; everything else aborts the scan.
    fn skip_in_discovery(&self) -> bool {
        matches!(self, Self::Gone | Self::Inaccessible(_))
    }
}

#[cfg(target_os = "windows")]
impl std::fmt::Display for ProcessQueryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Gone => write!(f, "The process is no longer running."),
            Self::Inaccessible(message) | Self::Fatal(message) => write!(f, "{message}"),
        }
    }
}

/// Classifies an OpenProcess failure. ERROR_INVALID_PARAMETER is how Windows
/// reports a dead or out-of-range PID; access denied on an unrelated
/// candidate must not abort a search for a different process.
#[cfg(target_os = "windows")]
fn classify_open_failure(pid: u32, error: u32) -> ProcessQueryError {
    match error {
        ERROR_INVALID_PARAMETER => ProcessQueryError::Gone,
        ERROR_ACCESS_DENIED => ProcessQueryError::Inaccessible(format!(
            "Could not query process {pid} (Windows error {error})."
        )),
        _ => ProcessQueryError::Fatal(format!(
            "Could not query process {pid} (Windows error {error})."
        )),
    }
}

#[cfg(target_os = "windows")]
fn process_details(pid: u32) -> Result<(PathBuf, u64), ProcessQueryError> {
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if raw.is_null() {
        return Err(classify_open_failure(pid, unsafe { GetLastError() }));
    }
    let handle = Handle(raw);
    // The handle was granted, so a timing failure is unexpected, not a
    // candidate-specific access problem.
    let started = creation_time(handle.0).map_err(ProcessQueryError::Fatal)?;
    let mut buffer = vec![0u16; 32_768];
    let mut size = buffer.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(handle.0, 0, buffer.as_mut_ptr(), &mut size) };
    if ok == 0 {
        let error = unsafe { GetLastError() };
        let message = format!(
            "Could not read the executable path for process {pid} (Windows error {error})."
        );
        return Err(if error == ERROR_ACCESS_DENIED {
            ProcessQueryError::Inaccessible(message)
        } else {
            ProcessQueryError::Fatal(message)
        });
    }
    buffer.truncate(size as usize);
    Ok((PathBuf::from(String::from_utf16_lossy(&buffer)), started))
}

pub fn process_matches(identity: ProcessIdentity, path: &Path) -> Result<bool, String> {
    #[cfg(target_os = "windows")]
    {
        // An identified process still reports genuine access failures: a
        // failed query must never look like "no match". Only a vanished
        // process reads as a non-match.
        let (actual, started) = match process_details(identity.pid) {
            Ok(details) => details,
            Err(ProcessQueryError::Gone) => return Ok(false),
            Err(error) => return Err(error.to_string()),
        };
        Ok(started == identity.creation_time && resolved_path_key(&actual) == path_key(path))
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (identity, path);
        Ok(false)
    }
}

/// Scans one snapshot for a process whose executable path matches any key
/// selected for its filename. Per-candidate query failures are skipped so one
/// inaccessible name-collision cannot abort the search before the real
/// process is reached; genuine failures still propagate. Returns the matched
/// key index together with the process identity.
#[cfg(target_os = "windows")]
fn find_matching_process<'a>(
    scan: &mut impl ProcessScan,
    select_keys: impl Fn(&str) -> Option<&'a [(usize, String)]>,
    mut details: impl FnMut(u32) -> Result<(PathBuf, u64), ProcessQueryError>,
) -> Result<Option<(usize, ProcessIdentity)>, String> {
    let mut found = None;
    walk_processes(scan, |entry| {
        let name = process_name(entry).to_lowercase();
        let Some(keys) = select_keys(&name) else {
            return Ok(true);
        };
        let pid = entry.th32ProcessID;
        let (actual, started) = match details(pid) {
            Ok(details) => details,
            // A vanished or protected name-collision cannot be verified as
            // the target; skip it instead of aborting the whole search.
            Err(error) if error.skip_in_discovery() => return Ok(true),
            Err(error) => return Err(error.to_string()),
        };
        let actual_key = resolved_path_key(&actual);
        if let Some((index, _)) = keys.iter().find(|(_, key)| key == &actual_key) {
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
        let single = [(0usize, target_key)];
        let mut scan = ToolHelpScan::open()?;
        let matched = find_matching_process(
            &mut scan,
            |name| (name == target_name.as_str()).then_some(&single[..]),
            process_details,
        )?;
        Ok(matched.map(|(_, identity)| identity))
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

        let mut scan = ToolHelpScan::open()?;
        find_matching_process(
            &mut scan,
            |name| by_name.get(name).map(|candidates| candidates.as_slice()),
            process_details,
        )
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

pub fn show_startup_error(message: &str) {
    #[cfg(target_os = "windows")]
    {
        let text: Vec<u16> = message.encode_utf16().chain(Some(0)).collect();
        let title: Vec<u16> = "T-BAR could not start"
            .encode_utf16()
            .chain(Some(0))
            .collect();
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
    eprintln!("T-BAR could not start: {message}");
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
    unsafe {
        SetForegroundWindow(hwnd_val as HWND);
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
        SetForegroundWindow(hwnd);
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

/// Serializes entire Ctrl+Q sequences so two rapid toggles cannot
/// interleave their key-down and key-up events.
#[cfg(target_os = "windows")]
static CTRL_Q_SEQUENCE: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(target_os = "windows")]
pub fn send_ctrl_q() -> Result<(), String> {
    let _sequence = CTRL_Q_SEQUENCE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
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
    use super::parse_args;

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

/// Scripts the ToolHelp enumeration calls so failure paths can be tested
/// without owning a real (and never-broken) process snapshot.
#[cfg(all(test, target_os = "windows"))]
mod enumeration_tests {
    use super::*;
    use windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED;

    #[derive(Clone)]
    enum ScanStep {
        Entry { pid: u32, exe: &'static str },
        End,
        Fail(String),
    }

    impl ScanStep {
        /// An entry whose executable name does not matter to the test.
        fn entry(pid: u32) -> Self {
            Self::Entry { pid, exe: "" }
        }

        fn named(pid: u32, exe: &'static str) -> Self {
            Self::Entry { pid, exe }
        }
    }

    struct FakeScan {
        steps: Vec<ScanStep>,
        index: usize,
        calls: usize,
    }

    impl FakeScan {
        fn new(steps: Vec<ScanStep>) -> Self {
            Self {
                steps,
                index: 0,
                calls: 0,
            }
        }

        fn advance(&mut self, entry: &mut PROCESSENTRY32W) -> Result<bool, String> {
            self.calls += 1;
            let step = self.steps.get(self.index).cloned();
            self.index += 1;
            match step {
                Some(ScanStep::Entry { pid, exe }) => {
                    entry.th32ProcessID = pid;
                    // The entry is reused across steps: write the name and a
                    // NUL; anything past the terminator is ignored.
                    let mut wide: Vec<u16> = exe.encode_utf16().collect();
                    wide.push(0);
                    for (slot, code) in entry.szExeFile.iter_mut().zip(wide) {
                        *slot = code;
                    }
                    Ok(true)
                }
                Some(ScanStep::End) => Ok(false),
                Some(ScanStep::Fail(message)) => Err(message),
                // An exhausted script behaves like the end of the list.
                None => Ok(false),
            }
        }
    }

    impl ProcessScan for FakeScan {
        fn first(&mut self, entry: &mut PROCESSENTRY32W) -> Result<bool, String> {
            self.advance(entry)
        }

        fn next(&mut self, entry: &mut PROCESSENTRY32W) -> Result<bool, String> {
            self.advance(entry)
        }
    }

    #[test]
    fn only_no_more_files_counts_as_a_clean_end_of_enumeration() {
        assert_eq!(
            check_enumeration_end(ERROR_NO_MORE_FILES, "Process32FirstW"),
            Ok(())
        );
        let error = check_enumeration_end(ERROR_ACCESS_DENIED, "Process32FirstW").unwrap_err();
        assert!(error.contains("Process32FirstW"), "{error}");
        assert!(error.contains("Windows error 5"), "{error}");
    }

    #[test]
    fn a_failed_first_call_is_an_error_instead_of_an_empty_looking_scan() {
        let mut scan = FakeScan::new(vec![ScanStep::Fail(
            "Could not enumerate processes with Process32FirstW (Windows error 5).".into(),
        )]);
        let error = walk_processes(&mut scan, |_| Ok(true)).unwrap_err();
        assert!(error.contains("Process32FirstW"), "{error}");
    }

    #[test]
    fn a_mid_scan_failure_is_an_error_instead_of_a_partial_success() {
        let mut scan = FakeScan::new(vec![
            ScanStep::entry(11),
            ScanStep::Fail(
                "Could not enumerate processes with Process32NextW (Windows error 5).".into(),
            ),
        ]);
        let mut seen = Vec::new();
        let result = walk_processes(&mut scan, |entry| {
            seen.push(entry.th32ProcessID);
            Ok(true)
        });
        assert!(result.is_err());
        assert_eq!(seen, vec![11]);
    }

    #[test]
    fn a_clean_end_after_visiting_entries_completes_normally() {
        let mut scan = FakeScan::new(vec![ScanStep::entry(3), ScanStep::entry(4), ScanStep::End]);
        let mut seen = Vec::new();
        walk_processes(&mut scan, |entry| {
            seen.push(entry.th32ProcessID);
            Ok(true)
        })
        .expect("the documented end of the list must not be an error");
        assert_eq!(seen, vec![3, 4]);
    }

    #[test]
    fn an_empty_process_list_is_a_clean_result() {
        let mut scan = FakeScan::new(vec![ScanStep::End]);
        walk_processes(&mut scan, |_: &PROCESSENTRY32W| -> Result<bool, String> {
            panic!("an empty scan must not invoke the visitor");
        })
        .expect("an empty list is not a scan failure");
    }

    #[test]
    fn the_visitor_can_stop_the_scan_early() {
        let mut scan = FakeScan::new(vec![
            ScanStep::entry(1),
            ScanStep::entry(2),
            ScanStep::entry(3),
        ]);
        let mut seen = Vec::new();
        walk_processes(&mut scan, |entry| {
            seen.push(entry.th32ProcessID);
            Ok(entry.th32ProcessID != 2)
        })
        .expect("stopping early is a clean result");
        assert_eq!(seen, vec![1, 2]);
        assert_eq!(scan.calls, 2, "the third entry must never be requested");
    }

    #[test]
    fn live_enumeration_reports_processes_without_false_failures() {
        let mut seen = 0usize;
        with_processes(|_| {
            seen += 1;
            Ok(true)
        })
        .expect("a live ToolHelp scan must distinguish the end of the list from a failure");
        assert!(seen > 0, "the process list must not appear empty on Windows");
    }

    #[test]
    fn open_process_failures_classify_by_error_code() {
        assert_eq!(
            classify_open_failure(4242, ERROR_INVALID_PARAMETER),
            ProcessQueryError::Gone
        );
        let denied = classify_open_failure(4242, ERROR_ACCESS_DENIED);
        assert!(matches!(denied, ProcessQueryError::Inaccessible(_)));
        assert!(denied.to_string().contains("4242"), "{denied}");
        assert!(denied.to_string().contains("Windows error 5"), "{denied}");
        let other = classify_open_failure(4242, 14);
        assert!(matches!(other, ProcessQueryError::Fatal(_)));
    }

    #[test]
    fn only_cannot_verify_failures_are_skipped_during_discovery() {
        assert!(ProcessQueryError::Gone.skip_in_discovery());
        assert!(ProcessQueryError::Inaccessible("denied".into()).skip_in_discovery());
        assert!(!ProcessQueryError::Fatal("boom".into()).skip_in_discovery());
    }

    /// Regression: a protected process sharing the game's filename must not
    /// abort the search before the real game process is reached.
    #[test]
    fn inaccessible_and_vanished_candidates_do_not_abort_the_path_search() {
        let keys = [(0usize, "c:\\games\\real-game.exe".to_string())];
        let mut scan = FakeScan::new(vec![
            ScanStep::named(111, "real-game.exe"),
            ScanStep::named(222, "real-game.exe"),
            ScanStep::named(333, "real-game.exe"),
        ]);
        let details = |pid: u32| -> Result<(PathBuf, u64), ProcessQueryError> {
            match pid {
                111 => Err(ProcessQueryError::Inaccessible(
                    "Could not query process 111 (Windows error 5).".into(),
                )),
                222 => Err(ProcessQueryError::Gone),
                _ => Ok((PathBuf::from(r"C:\Games\Real-Game.exe"), 99)),
            }
        };
        let matched = find_matching_process(
            &mut scan,
            |name| (name == "real-game.exe").then_some(&keys[..]),
            details,
        )
        .expect("candidates that cannot be verified must not abort the search");
        let (index, identity) = matched.expect("the last candidate should match");
        assert_eq!(index, 0);
        assert_eq!(identity.pid, 333);
        assert_eq!(identity.creation_time, 99);
    }

    #[test]
    fn a_fatal_query_failure_still_aborts_the_search() {
        let keys = [(0usize, "c:\\games\\game.exe".to_string())];
        let mut scan = FakeScan::new(vec![ScanStep::named(111, "game.exe")]);
        let error = find_matching_process(
            &mut scan,
            |name| (name == "game.exe").then_some(&keys[..]),
            |_| -> Result<(PathBuf, u64), ProcessQueryError> {
                Err(ProcessQueryError::Fatal("system failure".into()))
            },
        )
        .unwrap_err();
        assert!(error.contains("system failure"), "{error}");
    }

    #[test]
    fn the_matched_key_index_is_reported_for_multi_path_searches() {
        let keys = [
            (3usize, "c:\\games\\a.exe".to_string()),
            (7usize, "c:\\games\\b.exe".to_string()),
        ];
        let mut scan = FakeScan::new(vec![ScanStep::named(55, "b.exe")]);
        let matched = find_matching_process(
            &mut scan,
            |name| (name == "a.exe" || name == "b.exe").then_some(&keys[..]),
            |_| -> Result<(PathBuf, u64), ProcessQueryError> {
                Ok((PathBuf::from(r"C:\Games\B.exe"), 5))
            },
        )
        .unwrap()
        .expect("the candidate should match its library index");
        assert_eq!(matched.0, 7);
        assert_eq!(matched.1.pid, 55);
        assert_eq!(matched.1.creation_time, 5);
    }

    /// Discovery may skip failures, but identified-process operations keep
    /// reporting them: full-path and creation-time checks stay strict.
    #[test]
    fn identified_process_operations_keep_strict_matching_semantics() {
        let exe = std::env::current_exe().unwrap();
        let identity = identify_process(std::process::id()).unwrap().unwrap();
        assert!(
            process_matches(identity, &exe).expect("our own process must be queryable"),
            "a live process must still match its own executable path"
        );

        let wrong_time = ProcessIdentity {
            pid: std::process::id(),
            creation_time: 1,
        };
        assert!(
            !process_matches(wrong_time, &exe).unwrap(),
            "a wrong creation time must still fail the match"
        );

        let gone = ProcessIdentity {
            pid: u32::MAX,
            creation_time: 0,
        };
        assert!(
            !process_matches(gone, &exe).unwrap(),
            "a vanished process reads as no-match, not an error"
        );
        assert_eq!(process_details(u32::MAX).unwrap_err(), ProcessQueryError::Gone);
    }
}
