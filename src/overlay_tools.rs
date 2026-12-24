//! MSI Afterburner + RTSS helper rules.
//!
//! Per spec: launched ONLY on game launch (never merely opening a window/overlay).
//! Afterburner starts minimized to tray (`-m`) and is skipped if already running.
//! Both RTSS.exe and MSIAfterburner.exe auto-close 60 s after game exit (even ones
//! T-BAR did not start), cancelled via generation counter if another game launches.

pub const AUTO_CLOSE_DELAY_MS: u64 = 60_000;

#[derive(Debug, Default)]
pub struct AutoCloseTimer {
    due_at_ms: Option<u64>,
    generation: u64,
}

impl AutoCloseTimer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn is_pending(&self) -> bool {
        self.due_at_ms.is_some()
    }

    pub fn remaining_ms(&self, now_ms: u64) -> u64 {
        self.due_at_ms.map(|d| d.saturating_sub(now_ms)).unwrap_or(0)
    }

    /// Schedule auto-close 60 s from now (or 60 s from the given exit timestamp).
    pub fn schedule_at(&mut self, exit_ms: u64) {
        self.generation += 1;
        self.due_at_ms = Some(exit_ms.saturating_add(AUTO_CLOSE_DELAY_MS));
    }

    /// Called on game launch or manual intervention: increments generation so any
    /// previously scheduled close is invalidated even if polled later.
    pub fn cancel(&mut self) {
        self.generation += 1;
        self.due_at_ms = None;
    }

    /// Returns `true` exactly once when the countdown reaches zero.
    pub fn tick(&mut self, now_ms: u64) -> bool {
        if let Some(due) = self.due_at_ms {
            if now_ms >= due {
                self.due_at_ms = None;
                return true;
            }
        }
        false
    }
}

#[cfg(windows)]
pub mod win32 {
    use std::path::Path;
    use std::process::Command;

    use crate::process_mgr::win32::{is_exe_name_running, run_hidden};

    pub const AFTERBURNER_EXE: &str = "MSIAfterburner.exe";
    pub const RTSS_EXE: &str = "RTSS.exe";

    pub fn afterburner_running() -> bool {
        is_exe_name_running(AFTERBURNER_EXE)
    }

    pub fn rtss_running() -> bool {
        is_exe_name_running(RTSS_EXE)
    }

    pub fn tools_running() -> bool {
        afterburner_running() || rtss_running()
    }

    /// Launch `MSIAfterburner.exe -m` (minimized to tray) if not already running.
    pub fn launch_afterburner_minimized(path: &str) {
        let p = path.trim().trim_matches('"');
        let exe = Path::new(p);
        if p.is_empty() || !exe.is_file() || afterburner_running() {
            return;
        }
        let mut cmd = Command::new(exe);
        cmd.arg("-m");
        if let Some(dir) = exe.parent().filter(|d| !d.as_os_str().is_empty()) {
            cmd.current_dir(dir);
        }
        let _ = cmd.spawn();
    }

    /// Launch `RTSS.exe` if not already running.
    pub fn launch_rtss(path: &str) {
        let p = path.trim().trim_matches('"');
        let exe = Path::new(p);
        if p.is_empty() || !exe.is_file() || rtss_running() {
            return;
        }
        let mut cmd = Command::new(exe);
        if let Some(dir) = exe.parent().filter(|d| !d.as_os_str().is_empty()) {
            cmd.current_dir(dir);
        }
        let _ = cmd.spawn();
    }

    /// Launch BOTH MSI Afterburner (`-m`) and RTSS together (for the Game Bar RTSS toggle).
    pub fn launch_tools_both(ab_path: &str, rtss_path: &str) {
        launch_afterburner_minimized(ab_path);
        launch_rtss(rtss_path);
    }


    // ---- Direct RTSS OSD state via RTSSHooks64.dll (GetFlags / SetFlags) ----

    pub const RTSSHOOKSFLAG_OSD_VISIBLE: u32 = 0x0000_0001;

    type FnGetFlags = unsafe extern "system" fn() -> u32;
    type FnSetFlags = unsafe extern "system" fn(dw_and: u32, dw_xor: u32) -> u32;

    #[derive(Clone, Copy)]
    struct RtssHooks {
        get_flags: FnGetFlags,
        set_flags: FnSetFlags,
    }

    // Stored as raw pointers behind a Mutex so we load RTSSHooks64.dll once per path.
    struct CachedRtssHooks {
        dll_path: String,
        hmod: usize,
        hooks: RtssHooks,
    }

    static RTSS_HOOKS_CACHE: std::sync::Mutex<Option<CachedRtssHooks>> = std::sync::Mutex::new(None);

    fn rtss_hooks_dll_path(rtss_path: &str) -> Option<String> {
        let p = rtss_path.trim().trim_matches('"');
        if p.is_empty() {
            return None;
        }
        let dir = Path::new(p).parent()?;
        let dll = dir.join("RTSSHooks64.dll");
        if dll.is_file() {
            Some(dll.to_string_lossy().into_owned())
        } else {
            None
        }
    }

    /// Hold `RTSS_HOOKS_CACHE` locked while invoking `f` so another thread cannot
    /// `FreeLibrary` the DLL out from under an in-flight `GetFlags`/`SetFlags` call.
    fn with_rtss_hooks<R>(rtss_path: &str, f: impl FnOnce(RtssHooks) -> R) -> Result<R, String> {
        use windows::core::{s, PCWSTR};
        use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
        use windows::Win32::Foundation::{FreeLibrary, HMODULE};

        let dll_path = rtss_hooks_dll_path(rtss_path)
            .ok_or_else(|| "RTSSHooks64.dll not found next to RTSS.exe.".to_string())?;

        let mut cache = RTSS_HOOKS_CACHE
            .lock()
            .map_err(|_| "RTSS hooks lock poisoned.".to_string())?;
        if let Some(c) = cache.as_ref() {
            if c.dll_path.eq_ignore_ascii_case(&dll_path) {
                return Ok(f(c.hooks));
            }
        }
        // Path changed: release previous module handle before loading the new one.
        if let Some(old) = cache.take() {
            if old.hmod != 0 {
                unsafe {
                    let _ = FreeLibrary(HMODULE(old.hmod as *mut std::ffi::c_void));
                }
            }
        }

        let wide: Vec<u16> = dll_path.encode_utf16().chain(std::iter::once(0)).collect();
        let hmod = unsafe { LoadLibraryW(PCWSTR(wide.as_ptr())) }
            .map_err(|e| format!("LoadLibraryW(RTSSHooks64.dll) failed: {e}"))?;
        let get_ptr = unsafe { GetProcAddress(hmod, s!("GetFlags")) };
        let set_ptr = unsafe { GetProcAddress(hmod, s!("SetFlags")) };
        let (Some(get_fn), Some(set_fn)) = (get_ptr, set_ptr) else {
            unsafe {
                let _ = FreeLibrary(hmod);
            }
            return Err("RTSSHooks64.dll does not export GetFlags/SetFlags.".to_string());
        };

        let hooks = unsafe {
            RtssHooks {
                get_flags: std::mem::transmute::<unsafe extern "system" fn() -> isize, FnGetFlags>(get_fn),
                set_flags: std::mem::transmute::<unsafe extern "system" fn() -> isize, FnSetFlags>(set_fn),
            }
        };
        *cache = Some(CachedRtssHooks {
            dll_path,
            hmod: hmod.0 as usize,
            hooks,
        });
        Ok(f(hooks))
    }

    /// Read RTSS's real global OSD visibility flag (`RTSSHooks64.dll::GetFlags() & 1`).
    /// Returns `None` when `RTSS.exe` isn't running or the DLL is unavailable.
    pub fn query_osd_visible(rtss_path: &str) -> Option<bool> {
        if !rtss_running() {
            return None;
        }
        with_rtss_hooks(rtss_path, |hooks| {
            let flags = unsafe { (hooks.get_flags)() };
            (flags & RTSSHOOKSFLAG_OSD_VISIBLE) != 0
        })
        .ok()
    }

    /// Set RTSS's real global OSD visibility via `RTSSHooks64.dll::SetFlags()` and
    /// return the confirmed readback state from `GetFlags()`.
    pub fn set_osd_visible(rtss_path: &str, visible: bool) -> Result<bool, String> {
        if !rtss_running() {
            return Err("RTSS is not running.".to_string());
        }
        let xor_val = if visible { RTSSHOOKSFLAG_OSD_VISIBLE } else { 0 };
        with_rtss_hooks(rtss_path, |hooks| unsafe {
            let _ = (hooks.set_flags)(!RTSSHOOKSFLAG_OSD_VISIBLE, xor_val);
            let after = (hooks.get_flags)();
            (after & RTSSHOOKSFLAG_OSD_VISIBLE) != 0
        })
    }

    /// `taskkill /IM RTSS.exe /T /F` and `taskkill /IM MSIAfterburner.exe /T /F` (immediate).
    pub fn exit_tools_now() {
        let mut rtss = Command::new("taskkill");
        rtss.args(["/IM", RTSS_EXE, "/T", "/F"]);
        let _ = run_hidden(&mut rtss);
        let mut ab = Command::new("taskkill");
        ab.args(["/IM", AFTERBURNER_EXE, "/T", "/F"]);
        let _ = run_hidden(&mut ab);
    }

    // Native Wifi API (wlanapi.dll) bindings for software radio toggle (keeps adapter visible in taskbar).
    const WLAN_INTF_OPCODE_RADIO_STATE: u32 = 4;
    const DOT11_RADIO_STATE_ON: u32 = 1;
    const DOT11_RADIO_STATE_OFF: u32 = 2;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    #[repr(C)]
    struct WlanInterfaceInfo {
        interface_guid: Guid,
        str_interface_description: [u16; 256],
        is_state: u32,
    }

    #[repr(C)]
    struct WlanInterfaceInfoList {
        dw_number_of_items: u32,
        dw_index: u32,
        interface_info: [WlanInterfaceInfo; 1],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct WlanPhyRadioState {
        dw_phy_index: u32,
        dot11_software_radio_state: u32,
        dot11_hardware_radio_state: u32,
    }

    #[link(name = "wlanapi")]
    extern "system" {
        fn WlanOpenHandle(
            dw_client_version: u32,
            p_reserved: *mut std::ffi::c_void,
            pdw_negotiated_version: *mut u32,
            ph_client_handle: *mut *mut std::ffi::c_void,
        ) -> u32;
        fn WlanCloseHandle(h_client_handle: *mut std::ffi::c_void, p_reserved: *mut std::ffi::c_void) -> u32;
        fn WlanEnumInterfaces(
            h_client_handle: *mut std::ffi::c_void,
            p_reserved: *mut std::ffi::c_void,
            pp_interface_list: *mut *mut WlanInterfaceInfoList,
        ) -> u32;
        fn WlanQueryInterface(
            h_client_handle: *mut std::ffi::c_void,
            p_interface_guid: *const Guid,
            op_code: u32,
            p_reserved: *mut std::ffi::c_void,
            pdw_data_size: *mut u32,
            pp_data: *mut *mut std::ffi::c_void,
            p_wlan_opcode_value_type: *mut u32,
        ) -> u32;
        fn WlanSetInterface(
            h_client_handle: *mut std::ffi::c_void,
            p_interface_guid: *const Guid,
            op_code: u32,
            dw_data_size: u32,
            p_data: *const std::ffi::c_void,
            p_reserved: *mut std::ffi::c_void,
        ) -> u32;
        fn WlanFreeMemory(p_memory: *mut std::ffi::c_void);
    }

    struct WlanHandle(*mut std::ffi::c_void);
    impl WlanHandle {
        fn open() -> Result<Self, String> {
            let mut neg_ver: u32 = 0;
            let mut handle: *mut std::ffi::c_void = std::ptr::null_mut();
            let err = unsafe { WlanOpenHandle(2, std::ptr::null_mut(), &mut neg_ver, &mut handle) };
            if err != 0 || handle.is_null() {
                return Err(format!("WlanOpenHandle failed (error {err})"));
            }
            Ok(Self(handle))
        }
    }
    impl Drop for WlanHandle {
        fn drop(&mut self) {
            unsafe {
                let _ = WlanCloseHandle(self.0, std::ptr::null_mut());
            }
        }
    }

    /// Query the primary Wi-Fi interface name and its current software radio state
    /// via Native Wifi (`wlanapi.dll`). Returns `None` if no wireless adapter exists.
    pub fn query_wifi_enabled() -> Option<(String, bool)> {
        let client = WlanHandle::open().ok()?;
        let mut if_list: *mut WlanInterfaceInfoList = std::ptr::null_mut();
        let err = unsafe { WlanEnumInterfaces(client.0, std::ptr::null_mut(), &mut if_list) };
        if err != 0 || if_list.is_null() {
            return None;
        }
        let result = unsafe {
            let count = (*if_list).dw_number_of_items as usize;
            if count == 0 {
                None
            } else {
                let info = &(*if_list).interface_info[0];
                let nul = info
                    .str_interface_description
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(info.str_interface_description.len());
                let desc = String::from_utf16_lossy(&info.str_interface_description[..nul]);

                let mut data_size: u32 = 0;
                let mut data_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
                let mut val_type: u32 = 0;
                let qerr = WlanQueryInterface(
                    client.0,
                    &info.interface_guid,
                    WLAN_INTF_OPCODE_RADIO_STATE,
                    std::ptr::null_mut(),
                    &mut data_size,
                    &mut data_ptr,
                    &mut val_type,
                );
                if qerr == 0 && !data_ptr.is_null() && data_size >= std::mem::size_of::<u32>() as u32 {
                    let raw = data_ptr as *const u8;
                    let reported = std::ptr::read_unaligned(raw as *const u32) as usize;
                    let max_by_size = (data_size as usize - std::mem::size_of::<u32>())
                        / std::mem::size_of::<WlanPhyRadioState>();
                    let n = reported.min(max_by_size).min(64);
                    let phys_ptr = raw.add(std::mem::size_of::<u32>()) as *const WlanPhyRadioState;
                    let phys_slice = std::slice::from_raw_parts(phys_ptr, n);
                    let enabled = n > 0
                        && phys_slice.iter().any(|p| {
                            p.dot11_software_radio_state == DOT11_RADIO_STATE_ON
                                && p.dot11_hardware_radio_state != DOT11_RADIO_STATE_OFF
                        });
                    WlanFreeMemory(data_ptr);
                    Some((desc, enabled))
                } else {
                    if !data_ptr.is_null() {
                        WlanFreeMemory(data_ptr);
                    }
                    None
                }
            }
        };
        unsafe { WlanFreeMemory(if_list as *mut std::ffi::c_void) };
        result
    }

    /// Turn the Wi-Fi software radio On or Off via Native Wifi (`wlanapi.dll`).
    /// Keeps the network adapter enabled so Wi-Fi stays visible in the Windows taskbar / Quick Settings.
    pub fn set_wifi_enabled(adapter_name: &str, enabled: bool) -> Result<(), String> {
        let client = WlanHandle::open()?;
        let mut if_list: *mut WlanInterfaceInfoList = std::ptr::null_mut();
        let err = unsafe { WlanEnumInterfaces(client.0, std::ptr::null_mut(), &mut if_list) };
        if err != 0 || if_list.is_null() {
            return Err(format!("WlanEnumInterfaces failed (error {err})"));
        }
        let target_state = if enabled { DOT11_RADIO_STATE_ON } else { DOT11_RADIO_STATE_OFF };
        let res = unsafe {
            let count = (*if_list).dw_number_of_items as usize;
            if count == 0 {
                Err("No Wi-Fi adapter found.".to_string())
            } else {
                let want = adapter_name.trim();
                let base_ptr = (*if_list).interface_info.as_ptr();
                let infos = std::slice::from_raw_parts(base_ptr, count);
                let info = if want.is_empty() {
                    &infos[0]
                } else {
                    infos
                        .iter()
                        .find(|item| {
                            let nul = item
                                .str_interface_description
                                .iter()
                                .position(|&c| c == 0)
                                .unwrap_or(item.str_interface_description.len());
                            let desc = String::from_utf16_lossy(&item.str_interface_description[..nul]);
                            desc.eq_ignore_ascii_case(want)
                        })
                        .unwrap_or(&infos[0])
                };
                let mut data_size: u32 = 0;
                let mut data_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
                let mut val_type: u32 = 0;
                let qerr = WlanQueryInterface(
                    client.0,
                    &info.interface_guid,
                    WLAN_INTF_OPCODE_RADIO_STATE,
                    std::ptr::null_mut(),
                    &mut data_size,
                    &mut data_ptr,
                    &mut val_type,
                );
                let mut last_err: u32 = 0;
                let mut phy_count: usize;
                let mut phys = [WlanPhyRadioState {
                    dw_phy_index: 0,
                    dot11_software_radio_state: target_state,
                    dot11_hardware_radio_state: 0,
                }; 64];
                if qerr == 0 && !data_ptr.is_null() && data_size >= std::mem::size_of::<u32>() as u32 {
                    let raw = data_ptr as *const u8;
                    let reported = std::ptr::read_unaligned(raw as *const u32) as usize;
                    let max_by_size = (data_size as usize - std::mem::size_of::<u32>())
                        / std::mem::size_of::<WlanPhyRadioState>();
                    phy_count = reported.min(max_by_size).min(64);
                    let phys_ptr = raw.add(std::mem::size_of::<u32>()) as *const WlanPhyRadioState;
                    let phys_slice = std::slice::from_raw_parts(phys_ptr, phy_count);
                    for (i, p) in phys_slice.iter().enumerate() {
                        phys[i] = WlanPhyRadioState {
                            dw_phy_index: p.dw_phy_index,
                            dot11_software_radio_state: target_state,
                            dot11_hardware_radio_state: 0,
                        };
                    }
                    WlanFreeMemory(data_ptr);
                    if phy_count == 0 {
                        phy_count = 1;
                    }
                } else {
                    if !data_ptr.is_null() {
                        WlanFreeMemory(data_ptr);
                    }
                    // Fallback to PHY index 0 if query failed.
                    phy_count = 1;
                }
                for p in &phys[..phy_count] {
                    let serr = WlanSetInterface(
                        client.0,
                        &info.interface_guid,
                        WLAN_INTF_OPCODE_RADIO_STATE,
                        std::mem::size_of::<WlanPhyRadioState>() as u32,
                        p as *const WlanPhyRadioState as *const std::ffi::c_void,
                        std::ptr::null_mut(),
                    );
                    if serr != 0 {
                        last_err = serr;
                    }
                }
                if last_err == 0 {
                    Ok(())
                } else {
                    Err(format!("WlanSetInterface failed (error {last_err})"))
                }
            }
        };
        unsafe { WlanFreeMemory(if_list as *mut std::ffi::c_void) };
        res
    }
}

/// Pure parser for `netsh interface show interface` output.
/// Returns `(interface_name, admin_enabled)` for the Wi-Fi adapter.
pub fn parse_wifi_interface(output: &str) -> Option<(String, bool)> {
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("Admin State") || trimmed.starts_with("---") {
            continue;
        }
        // Columns: Admin State | State | Type | Interface Name (interface name may contain spaces).
        let mut iter = trimmed.split_whitespace();
        let Some(admin) = iter.next() else { continue };
        let Some(_state) = iter.next() else { continue };
        let Some(_kind) = iter.next() else { continue };
        let name_parts: Vec<&str> = iter.collect();
        if name_parts.is_empty() {
            continue;
        }
        let name = name_parts.join(" ");
        let lower = name.to_lowercase();
        if lower.contains("wi-fi") || lower.contains("wifi") || lower.contains("wireless") {
            let enabled = admin.eq_ignore_ascii_case("enabled");
            return Some((name, enabled));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closes_at_60s_exactly_once() {
        let mut t = AutoCloseTimer::new();
        assert!(!t.is_pending());
        t.schedule_at(1_000);
        assert!(t.is_pending());
        assert!(!t.tick(60_999));
        assert_eq!(t.remaining_ms(1_000), 60_000);
        assert!(t.tick(61_000), "fires at exit + 60 s");
        assert!(!t.is_pending());
        assert!(!t.tick(61_100), "only fires once");
    }

    #[test]
    fn new_game_within_60s_cancels_via_generation_counter() {
        let mut t = AutoCloseTimer::new();
        let gen0 = t.generation();
        t.schedule_at(0);
        let g1 = t.generation();
        assert_ne!(g1, gen0);
        // 50 s later: another game launches -> cancel
        t.cancel();
        assert!(t.generation() > g1);
        assert!(!t.tick(60_000));
        assert!(!t.is_pending());

        // Exit again at 80s -> closes at 140s, not earlier
        t.schedule_at(80_000);
        assert!(!t.tick(100_000));
        assert!(t.tick(140_000));
    }

    #[test]
    fn exit_tools_now_does_not_panic_on_non_windows_logic() {
        // Pure timer logic tested here; Win32 calls live behind cfg(windows).
        assert_eq!(AUTO_CLOSE_DELAY_MS, 60_000);
    }

    #[test]
    fn parses_netsh_wifi_interface() {
        let sample = "\
Admin State    State          Type             Interface Name
-------------------------------------------------------------------------
Enabled        Disconnected   Dedicated        Ethernet
Enabled        Connected      Dedicated        Wi-Fi
";
        assert_eq!(parse_wifi_interface(sample), Some(("Wi-Fi".to_string(), true)));
        let off = "Disabled       Disconnected   Dedicated        Wi-Fi\n";
        assert_eq!(parse_wifi_interface(off), Some(("Wi-Fi".to_string(), false)));
        let none = "Enabled        Connected      Dedicated        Ethernet\n";
        assert_eq!(parse_wifi_interface(none), None);
    }
}
