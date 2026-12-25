//! Game session tracking (launch, bootstrap handoff, exit detection, Force Kill).
//!
//! The state machine (`SessionTracker`) is pure Rust and unit-tested on any OS; the
//! actual Windows process calls live in `win32` at the bottom of this file.

use std::time::Duration;

/// Poll interval while a game session is active (200 ms, per spec).
pub const POLL_INTERVAL_MS: u32 = 200;
/// If a bootstrap exits and the tracked game never appears within 120 s -> failed handoff.
pub const HANDOFF_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionTick {
    Running,
    /// Bootstrap exited, waiting for the Actual Game Executable to appear.
    HandoffPending,
    /// The game ended normally.
    EndExited,
    /// Bootstrap exited, but the tracked game never started within 120 s.
    EndHandoffFailed,
}

#[derive(Debug)]
pub struct SessionTracker {
    pub game_id: String,
    pub child_pid: u32,
    pub tracked_pid: Option<u32>,
    start_t: Duration,
    paused_at: Option<Duration>,
    paused_total: Duration,
    has_tracked_exe: bool,
    handoff_done: bool,
    bootstrap_exit_t: Option<Duration>,
    last_miss_t: Option<Duration>,
}

impl SessionTracker {
    pub fn new(game_id: impl Into<String>, child_pid: u32, has_tracked_exe: bool, start_t: Duration) -> Self {
        Self {
            game_id: game_id.into(),
            child_pid,
            tracked_pid: None,
            start_t,
            paused_at: None,
            paused_total: Duration::ZERO,
            has_tracked_exe,
            handoff_done: false,
            bootstrap_exit_t: None,
            last_miss_t: None,
        }
    }

    pub fn is_paused(&self) -> bool {
        self.paused_at.is_some()
    }

    pub fn pause(&mut self, t: Duration) {
        if self.paused_at.is_none() {
            self.paused_at = Some(t);
        }
    }

    pub fn resume(&mut self, t: Duration) {
        if let Some(p) = self.paused_at.take() {
            self.paused_total = self.paused_total.saturating_add(t.saturating_sub(p));
        }
    }

    pub fn elapsed_secs(&self, t: Duration) -> u64 {
        let now = self.paused_at.unwrap_or(t);
        now.saturating_sub(self.start_t).saturating_sub(self.paused_total).as_secs()
    }

    /// True while bootstrap has exited and we are waiting for the tracked target .exe to appear.
    pub fn handoff_pending(&self) -> bool {
        self.has_tracked_exe && !self.handoff_done && self.bootstrap_exit_t.is_some()
    }

    /// PID to force-kill (the tracked game once handoff completed, else the launched process).
    pub fn target_pid(&self) -> u32 {
        self.tracked_pid.unwrap_or(self.child_pid)
    }

    pub fn tick(&mut self, t: Duration, child_alive: bool, tracked_pid: Option<u32>) -> SessionTick {
        if self.has_tracked_exe {
            if let Some(pid) = tracked_pid {
                self.tracked_pid = Some(pid);
                self.handoff_done = true;
                self.bootstrap_exit_t = None;
                self.last_miss_t = None;
                return SessionTick::Running;
            }
            if self.handoff_done {
                // Debounce transient snapshot misses before declaring the game exited.
                let miss_t = *self.last_miss_t.get_or_insert(t);
                if t.saturating_sub(miss_t) >= Duration::from_secs(2) {
                    return SessionTick::EndExited;
                }
                return SessionTick::Running;
            }
            if child_alive {
                self.bootstrap_exit_t = None;
                return SessionTick::Running;
            }
            // Bootstrap exited, target has not appeared yet.
            let exit_t = *self.bootstrap_exit_t.get_or_insert(t);
            if t.saturating_sub(exit_t) >= HANDOFF_TIMEOUT {
                return SessionTick::EndHandoffFailed;
            }
            SessionTick::HandoffPending
        } else if child_alive {
            SessionTick::Running
        } else {
            SessionTick::EndExited
        }
    }
}

#[cfg(windows)]
pub mod win32 {
    use std::os::windows::process::CommandExt;
    use std::path::Path;
    use std::process::Command;

    use windows::core::PWSTR;
    use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_TIMEOUT};
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, QueryFullProcessImageNameW, WaitForSingleObject,
        PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    };


    pub fn run_hidden(cmd: &mut Command) -> Result<bool, String> {
        // Hide any console window that helper tools (taskkill) might otherwise flash.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
        cmd.status().map(|s| s.success()).map_err(|e| e.to_string())
    }

    /// Is this PID still running?
    pub fn is_pid_alive(pid: u32) -> bool {
        if pid == 0 {
            return false;
        }
        unsafe {
            let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, false, pid) else {
                return false;
            };
            let mut code = 0u32;
            let ok = GetExitCodeProcess(h, &mut code);
            let alive = ok.is_ok() && code == 259 && WaitForSingleObject(h, 0) == WAIT_TIMEOUT;
            let _ = CloseHandle(h);
            alive
        }
    }

    /// Snapshot of running processes as (pid, exe name only).
    pub fn process_names() -> Vec<(u32, String)> {
        let mut out = Vec::new();
        unsafe {
            let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
            let mut entry = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
            if Process32FirstW(snap, &mut entry).is_ok() {
                loop {
                    let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
                    let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                    out.push((entry.th32ProcessID, name));
                    if Process32NextW(snap, &mut entry).is_err() {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snap);
        }
        out
    }

    fn utf16_eq_ascii_ignore_case(buf: &[u16], target: &str) -> bool {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let tb = target.as_bytes();
        if len != tb.len() {
            return false;
        }
        buf[..len].iter().zip(tb.iter()).all(|(&w, &b)| {
            if w > 127 {
                return false;
            }
            (w as u8).eq_ignore_ascii_case(&b)
        })
    }

    pub fn is_exe_name_running(exe_name: &str) -> bool {
        unsafe {
            let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return false };
            let mut entry = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
            let mut found = false;
            if Process32FirstW(snap, &mut entry).is_ok() {
                loop {
                    if utf16_eq_ascii_ignore_case(&entry.szExeFile, exe_name) {
                        found = true;
                        break;
                    }
                    if Process32NextW(snap, &mut entry).is_err() {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snap);
            found
        }
    }

    /// Check two executable names in a single process snapshot without per-process heap allocations.
    pub fn exe_pair_running(a: &str, b: &str) -> (bool, bool) {
        unsafe {
            let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return (false, false) };
            let mut entry = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
            let (mut found_a, mut found_b) = (false, false);
            if Process32FirstW(snap, &mut entry).is_ok() {
                loop {
                    if !found_a && utf16_eq_ascii_ignore_case(&entry.szExeFile, a) {
                        found_a = true;
                    }
                    if !found_b && utf16_eq_ascii_ignore_case(&entry.szExeFile, b) {
                        found_b = true;
                    }
                    if found_a && found_b {
                        break;
                    }
                    if Process32NextW(snap, &mut entry).is_err() {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snap);
            (found_a, found_b)
        }
    }

    fn query_image_name(h: HANDLE) -> Option<String> {
        let mut cap = 1024usize;
        let mut buf = vec![0u16; cap];
        loop {
            let mut len = buf.len() as u32;
            let ok = unsafe { QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len) };
            if ok.is_ok() {
                return Some(String::from_utf16_lossy(&buf[..len as usize]));
            }
            let err = unsafe { windows::Win32::Foundation::GetLastError() };
            if err == windows::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER && cap < 32768 {
                cap = (cap * 2).min(32768);
                buf.resize(cap, 0);
            } else {
                return None;
            }
        }
    }

    fn full_path_of_pid(pid: u32) -> Option<String> {
        unsafe {
            let h: HANDLE = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let out = query_image_name(h);
            let _ = CloseHandle(h);
            out
        }
    }

    /// Return `(pid, window_title)` for a live window handle.
    pub fn window_pid_and_title(hwnd: usize) -> Option<(u32, String)> {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{GetWindowTextW, GetWindowThreadProcessId};
        if hwnd == 0 {
            return None;
        }
        unsafe {
            let hw = HWND(hwnd as *mut _);
            let mut pid = 0u32;
            GetWindowThreadProcessId(hw, Some(&mut pid));
            if pid == 0 {
                return None;
            }
            let mut buf = [0u16; 256];
            let len = GetWindowTextW(hw, &mut buf);
            let title = if len > 0 {
                String::from_utf16_lossy(&buf[..len as usize])
            } else {
                String::new()
            };
            Some((pid, title))
        }
    }

    /// Creation time (FILETIME u64 ticks) and full exe path of a live process.
    pub fn process_identity(pid: u32) -> Option<(u64, String)> {
        use windows::Win32::Foundation::FILETIME;
        use windows::Win32::System::Threading::GetProcessTimes;
        if pid == 0 {
            return None;
        }
        unsafe {
            let h: HANDLE = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let (mut c, mut e, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
            let times_ok = GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u).is_ok();
            let path_opt = query_image_name(h);
            let _ = CloseHandle(h);
            if times_ok {
                if let Some(path) = path_opt {
                    let ct = ((c.dwHighDateTime as u64) << 32) | (c.dwLowDateTime as u64);
                    return Some((ct, path));
                }
            }
            None
        }
    }

    /// Find a running process whose FULL executable path matches `path` (case-insensitive).
    pub fn find_pid_by_full_path(path: &Path) -> Option<u32> {
        let target = crate::launch_plan::normalize_exe_path(&path.to_string_lossy());
        let fname_s = Path::new(&target)
            .file_name()
            .map(|f| f.to_string_lossy().into_owned());
        for (pid, name) in process_names() {
            // Cheap pre-filter by file name before opening the process.
            if let Some(ref want_name) = fname_s {
                if !name.eq_ignore_ascii_case(want_name) {
                    continue;
                }
            }
            if let Some(p) = full_path_of_pid(pid) {
                if crate::launch_plan::normalize_exe_path(&p) == target {
                    return Some(pid);
                }
            }
        }
        None
    }

    /// Take ONE process snapshot and return the first `(index, pid)` matching any target path.
    pub fn find_first_matching_pid(targets: &[std::path::PathBuf]) -> Option<(usize, u32)> {
        if targets.is_empty() {
            return None;
        }
        let prepared: Vec<(usize, String, Option<String>)> = targets
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let norm = crate::launch_plan::normalize_exe_path(&p.to_string_lossy());
                let fname = Path::new(&norm).file_name().map(|f| f.to_string_lossy().into_owned());
                (i, norm, fname)
            })
            .collect();
        let procs = process_names();
        for (idx, target, fname_s) in &prepared {
            for (pid, name) in &procs {
                if let Some(want_name) = fname_s {
                    if !name.eq_ignore_ascii_case(want_name) {
                        continue;
                    }
                }
                if let Some(p) = full_path_of_pid(*pid) {
                    if crate::launch_plan::normalize_exe_path(&p) == *target {
                        return Some((*idx, *pid));
                    }
                }
            }
        }
        None
    }

    /// Launch the game with its working directory and raw launch arguments. Returns child PID.
    pub fn spawn_game(plan: &crate::launch_plan::LaunchPlan) -> Result<u32, String> {
        let mut cmd = Command::new(&plan.exe);
        cmd.current_dir(&plan.working_dir);
        if !plan.args.is_empty() {
            cmd.raw_arg(&plan.args);
        }
        cmd.spawn().map(|c| c.id()).map_err(|e| format!("Could not start {}:\n{}", plan.exe.display(), e))
    }

    /// Force Kill: `taskkill /PID <pid> /T /F` (kills whole process tree, no window flash).
    pub fn force_kill(pid: u32) -> Result<(), String> {
        if pid == 0 || !is_pid_alive(pid) {
            return Ok(());
        }
        let mut cmd = Command::new("taskkill");
        cmd.args(["/PID", &pid.to_string(), "/T", "/F"]);
        match run_hidden(&mut cmd) {
            Ok(true) => Ok(()),
            Ok(false) if !is_pid_alive(pid) => Ok(()),
            Ok(false) => Err(format!("Could not force kill PID {pid} (taskkill exited with error).")),
            Err(_) if !is_pid_alive(pid) => Ok(()),
            Err(e) => Err(format!("Could not force kill PID {pid}: {e}")),
        }
    }

    /// Allow any newly spawned process (including child bootstrap games) to take foreground focus.
    pub fn allow_foreground_any() {
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(
                windows::Win32::UI::WindowsAndMessaging::ASFW_ANY,
            );
        }
    }

    /// Allow a newly spawned process to take foreground focus just like a manual launch.
    pub fn allow_foreground_for_pid(pid: u32) {
        if pid == 0 {
            return;
        }
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(pid);
        }
    }

    /// Collect `root_pid` plus all live descendant PIDs so wrapper/bootstrap launchers
    /// (e.g. Unreal Shipping exes) still have their real game window focused.
    fn pid_tree(root_pid: u32) -> Vec<u32> {
        let mut pids = vec![root_pid];
        let mut edges: Vec<(u32, u32)> = Vec::new();
        unsafe {
            let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return pids };
            let mut entry = PROCESSENTRY32W {
                dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            if Process32FirstW(snap, &mut entry).is_ok() {
                loop {
                    edges.push((entry.th32ProcessID, entry.th32ParentProcessID));
                    if Process32NextW(snap, &mut entry).is_err() {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snap);
        }
        let mut seen = std::collections::HashSet::with_capacity(edges.len().min(64) + 1);
        seen.insert(root_pid);
        let mut by_parent: std::collections::HashMap<u32, Vec<u32>> = std::collections::HashMap::new();
        for &(child, parent) in &edges {
            if child != 0 {
                by_parent.entry(parent).or_default().push(child);
            }
        }
        let mut i = 0;
        while i < pids.len() {
            let cur = pids[i];
            if let Some(children) = by_parent.get(&cur) {
                for &child in children {
                    if seen.insert(child) {
                        pids.push(child);
                    }
                }
            }
            i += 1;
        }
        pids
    }

    /// Bring a game's main visible window (or a descendant process's main window) to the foreground.
    /// Skips tool windows and tiny dummy/splash helper windows, picking the largest unowned window.
    /// Returns `true` if a matching top-level window was found and brought forward.
    pub fn focus_window_of_pid(pid: u32) -> bool {
        use windows::Win32::Foundation::{HWND, LPARAM, RECT};
        use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
        use windows::Win32::UI::WindowsAndMessaging::{
            BringWindowToTop, EnumWindows, GetForegroundWindow, GetWindow, GetWindowLongPtrW,
            GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
            SetForegroundWindow, ShowWindow, GWL_EXSTYLE, GW_OWNER, SW_RESTORE, SW_SHOW,
            WS_EX_TOOLWINDOW,
        };
        if pid == 0 {
            return false;
        }
        struct Search {
            pids: std::collections::HashSet<u32>,
            best: Option<(HWND, i64)>,
        }
        unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
            let data = &mut *(lparam.0 as *mut Search);
            let mut wpid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut wpid));
            if data.pids.contains(&wpid) && IsWindowVisible(hwnd).as_bool() {
                let unowned = GetWindow(hwnd, GW_OWNER).map(|o| o.is_invalid()).unwrap_or(true);
                let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
                let is_tool = (ex_style & WS_EX_TOOLWINDOW.0) != 0;
                if unowned && !is_tool {
                    let mut rc = RECT::default();
                    if GetWindowRect(hwnd, &mut rc).is_ok() {
                        let w = (rc.right - rc.left) as i64;
                        let h = (rc.bottom - rc.top) as i64;
                        // Ignore tiny 0x0 / helper / tray dummy windows.
                        if w >= 120 && h >= 80 {
                            let area = w * h;
                            if data.best.map(|(_, ba)| area > ba).unwrap_or(true) {
                                data.best = Some((hwnd, area));
                            }
                        }
                    }
                }
            }
            windows::core::BOOL(1)
        }
        let mut search = Search { pids: pid_tree(pid).into_iter().collect(), best: None };
        unsafe {
            let _ = EnumWindows(Some(cb), LPARAM(&mut search as *mut _ as isize));
            if let Some((hwnd, _)) = search.best {
                if IsIconic(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                } else {
                    let _ = ShowWindow(hwnd, SW_SHOW);
                }
                let fg = GetForegroundWindow();
                let fg_tid = if !fg.is_invalid() { GetWindowThreadProcessId(fg, None) } else { 0 };
                let my_tid = GetCurrentThreadId();
                let attached = fg_tid != 0 && fg_tid != my_tid && AttachThreadInput(my_tid, fg_tid, true).as_bool();
                let _ = BringWindowToTop(hwnd);
                let _ = SetForegroundWindow(hwnd);
                if attached {
                    let _ = AttachThreadInput(my_tid, fg_tid, false);
                }
                return true;
            }
        }
        false
    }

}

#[cfg(test)]
mod tests {
    use super::*;
    fn ms(v: u64) -> Duration {
        Duration::from_millis(v)
    }

    #[test]
    fn plain_game_ends_when_child_exits() {
        let mut s = SessionTracker::new("g", 123, false, ms(0));
        assert_eq!(s.tick(ms(1000), true, None), SessionTick::Running);
        assert_eq!(s.elapsed_secs(ms(5000)), 5);
        assert_eq!(s.tick(ms(5000), false, None), SessionTick::EndExited);
    }

    #[test]
    fn bootstrap_handoff_keeps_session_alive_and_switches_pid() {
        let mut s = SessionTracker::new("g", 100, true, ms(0));
        assert_eq!(s.tick(ms(1000), true, None), SessionTick::Running);
        // Bootstrap exits at 5s, target appears at 15s -> session stays alive meanwhile.
        assert_eq!(s.tick(ms(5000), false, None), SessionTick::HandoffPending);
        assert_eq!(s.tick(ms(60_000), false, None), SessionTick::HandoffPending);
        assert_eq!(s.tick(ms(15_000), false, Some(555)), SessionTick::Running);
        assert_eq!(s.target_pid(), 555);
        assert_eq!(s.elapsed_secs(ms(20_000)), 20);
        // Target exits -> debounced for 2 s before ending session.
        assert_eq!(s.tick(ms(30_000), false, None), SessionTick::Running);
        assert_eq!(s.tick(ms(31_500), false, None), SessionTick::Running);
        assert_eq!(s.tick(ms(32_000), false, None), SessionTick::EndExited);
    }

    #[test]
    fn handoff_fails_120s_after_bootstrap_exit_not_launch() {
        let mut s = SessionTracker::new("g", 100, true, ms(0));
        // Bootstrap runs 50 s before exiting.
        assert_eq!(s.tick(ms(50_000), true, None), SessionTick::Running);
        assert_eq!(s.tick(ms(50_000), false, None), SessionTick::HandoffPending);
        assert_eq!(s.tick(ms(169_000), false, None), SessionTick::HandoffPending);
        assert_eq!(s.tick(ms(170_000), false, None), SessionTick::EndHandoffFailed);
    }

    #[test]
    fn handoff_recovers_if_target_appears_before_timeout() {
        let mut s = SessionTracker::new("g", 1, true, ms(0));
        s.tick(ms(0), false, None);
        s.tick(ms(110_000), false, None);
        assert_eq!(s.tick(ms(115_000), false, Some(42)), SessionTick::Running);
        assert_eq!(s.target_pid(), 42);
        // Target restarts for 1 s -> if it keeps disappearing, it ends cleanly once confirmed running.
    }

    #[test]
    fn kill_target_is_child_unless_handed_off() {
        let mut s = SessionTracker::new("g", 77, true, ms(0));
        assert_eq!(s.target_pid(), 77);
        s.tick(ms(10), false, Some(99));
        assert_eq!(s.target_pid(), 99);
    }
}
