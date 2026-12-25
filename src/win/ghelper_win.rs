//! Windows helpers for automatic G-Helper AC mode switching:
//! * AC/battery detection (`GetSystemPowerStatus`)
//! * Current mode read from `%APPDATA%\GHelper\config.json`
//! * CPU temperature read from ASUS ACPI driver (`\\.\ATKACPI`, `DSTS` `0x00120094`)
//!   with MSI Afterburner `MAHMSharedMemory` as a zero-spawn fallback
//! * Mode switching via `Ctrl+Shift+Alt+F16/F17/F18` hotkeys (`SendInput` virtual keys)

use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use windows::core::w;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, VIRTUAL_KEY, VK_CONTROL,
    VK_MENU, VK_SHIFT,
};

use tbar::ghelper::{self, GHelperMode};
use tbar::overlay_state::InFlight;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SystemPowerStatus {
    ac_line_status: u8,
    battery_flag: u8,
    battery_life_percent: u8,
    system_status_flag: u8,
    battery_life_time: u32,
    battery_full_life_time: u32,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetSystemPowerStatus(lp_system_power_status: *mut SystemPowerStatus) -> i32;
    fn CreateFileW(
        lp_file_name: *const u16,
        dw_desired_access: u32,
        dw_share_mode: u32,
        lp_security_attributes: *const std::ffi::c_void,
        dw_creation_disposition: u32,
        dw_flags_and_attributes: u32,
        h_template_file: isize,
    ) -> isize;
    fn DeviceIoControl(
        h_device: isize,
        dw_io_control_code: u32,
        lp_in_buffer: *const u8,
        n_in_buffer_size: u32,
        lp_out_buffer: *mut u8,
        n_out_buffer_size: u32,
        lp_bytes_returned: *mut u32,
        lp_overlapped: *mut std::ffi::c_void,
    ) -> i32;
    fn OpenFileMappingW(dw_desired_access: u32, b_inherit_handle: i32, lp_name: *const u16) -> isize;
    fn MapViewOfFile(
        h_file_mapping_object: isize,
        dw_desired_access: u32,
        dw_file_offset_high: u32,
        dw_file_offset_low: u32,
        dw_number_of_bytes_to_map: usize,
    ) -> *const u8;
    fn UnmapViewOfFile(lp_base_address: *const u8) -> i32;
    fn CloseHandle(h_object: isize) -> i32;
}

const INVALID_HANDLE_VALUE: isize = -1;
const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const FILE_SHARE_READ: u32 = 0x0000_0001;
const FILE_SHARE_WRITE: u32 = 0x0000_0002;
const OPEN_EXISTING: u32 = 3;
const FILE_ATTRIBUTE_NORMAL: u32 = 0x0000_0080;

// ASUS ATKACPI control constants (matches G-Helper AsusACPI.cs).
const IOCTL_ATK_CONTROL: u32 = 0x0022_240C;
const ATK_METHOD_DSTS: u32 = 0x5354_5344; // "DSTS"
const ATK_TEMP_CPU: u32 = 0x0012_0094;
const ATK_VALID_FLAG: u32 = 0x0001_0000; // 65536

const FILE_MAP_READ: u32 = 0x0004;
const MAHM_SIGNATURE: u32 = 0x4D41_484D; // 'MAHM'
const MONITORING_SOURCE_ID_CPU_TEMPERATURE: u32 = 0x0000_0080;

/// Returns `Some(true)` on AC power, `Some(false)` on battery, `None` if unknown.
pub fn is_on_ac() -> Option<bool> {
    let mut sps = SystemPowerStatus::default();
    let ok = unsafe { GetSystemPowerStatus(&mut sps) };
    if ok == 0 {
        return None;
    }
    match sps.ac_line_status {
        1 => Some(true),
        0 => Some(false),
        _ => None,
    }
}

/// Read G-Helper's current configured mode from `%APPDATA%\GHelper\config.json`.
pub fn read_current_mode() -> Option<GHelperMode> {
    let appdata = std::env::var_os("APPDATA")?;
    let path = PathBuf::from(appdata).join("GHelper").join("config.json");
    let text = std::fs::read_to_string(path).ok()?;
    ghelper::parse_mode_from_config_json(&text)
}

/// Primary CPU temperature read via ASUS ACPI (`\\.\ATKACPI`, `DSTS` method, device ID `0x00120094`).
/// Returns `None` on any error or invalid reading so a failed read is never treated as `< 50 °C`.
fn read_cpu_temp_atkacpi() -> Option<f32> {
    unsafe {
        let dev = w!(r"\\.\ATKACPI");
        let h = CreateFileW(
            dev.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            0,
        );
        if h == INVALID_HANDLE_VALUE || h == 0 {
            return None;
        }

        let mut in_buf = [0u8; 16];
        in_buf[0..4].copy_from_slice(&ATK_METHOD_DSTS.to_le_bytes());
        in_buf[4..8].copy_from_slice(&8u32.to_le_bytes());
        in_buf[8..12].copy_from_slice(&ATK_TEMP_CPU.to_le_bytes());
        in_buf[12..16].copy_from_slice(&0u32.to_le_bytes());

        let mut out_buf = [0u8; 16];
        let mut bytes_returned: u32 = 0;
        let ok = DeviceIoControl(
            h,
            IOCTL_ATK_CONTROL,
            in_buf.as_ptr(),
            in_buf.len() as u32,
            out_buf.as_mut_ptr(),
            out_buf.len() as u32,
            &mut bytes_returned,
            std::ptr::null_mut(),
        );
        let _ = CloseHandle(h);

        if ok == 0 || bytes_returned < 4 {
            return None;
        }
        let raw = u32::from_le_bytes([out_buf[0], out_buf[1], out_buf[2], out_buf[3]]);
        if raw < ATK_VALID_FLAG {
            return None;
        }
        let temp_c = (raw - ATK_VALID_FLAG) as f32;
        if temp_c.is_finite() && (1.0..=125.0).contains(&temp_c) {
            Some(temp_c)
        } else {
            None
        }
    }
}

/// Fallback CPU temperature read from MSI Afterburner shared memory (`MAHMSharedMemory`).
fn read_cpu_temp_afterburner() -> Option<f32> {
    unsafe {
        let name = w!("MAHMSharedMemory");
        let hmap = OpenFileMappingW(FILE_MAP_READ, 0, name.as_ptr());
        if hmap == 0 {
            return None;
        }
        let view = MapViewOfFile(hmap, FILE_MAP_READ, 0, 0, 0);
        if view.is_null() {
            let _ = CloseHandle(hmap);
            return None;
        }

        let mut found: Option<f32> = None;
        let sig = u32::from_le_bytes(std::slice::from_raw_parts(view, 4).try_into().unwrap_or([0; 4]));
        if sig == MAHM_SIGNATURE {
            let header_size = std::ptr::read_unaligned(view.add(8) as *const u32) as usize;
            let num_entries = std::ptr::read_unaligned(view.add(12) as *const u32) as usize;
            let entry_size = std::ptr::read_unaligned(view.add(16) as *const u32) as usize;

            if header_size >= 20 && entry_size >= 1324 && num_entries <= 1024 {
                let mut name_match: Option<f32> = None;
                for i in 0..num_entries {
                    let e = view.add(header_size + i * entry_size);
                    let data = std::ptr::read_unaligned(e.add(1300) as *const f32);
                    if !data.is_finite() || data <= 0.0 || data >= 150.0 {
                        continue;
                    }
                    let src_id = std::ptr::read_unaligned(e.add(1320) as *const u32);
                    if src_id == MONITORING_SOURCE_ID_CPU_TEMPERATURE {
                        found = Some(data);
                        break;
                    }
                    if name_match.is_none() {
                        let raw_name = std::slice::from_raw_parts(e, 260);
                        let end = raw_name.iter().position(|&b| b == 0).unwrap_or(260);
                        if let Ok(s) = std::str::from_utf8(&raw_name[..end]) {
                            if s.trim().eq_ignore_ascii_case("CPU temperature") {
                                name_match = Some(data);
                            }
                        }
                    }
                }
                if found.is_none() {
                    found = name_match;
                }
            }
        }

        let _ = UnmapViewOfFile(view);
        let _ = CloseHandle(hmap);
        found
    }
}

/// Read CPU temperature in °C: primary `\\.\ATKACPI` (matches G-Helper, no Afterburner required),
/// fallback to MSI Afterburner shared memory (`MAHMSharedMemory`). Returns `None` on failure.
pub fn read_cpu_temp_c() -> Option<f32> {
    read_cpu_temp_atkacpi().or_else(read_cpu_temp_afterburner)
}

static HOTKEY_GUARD: InFlight = InFlight::new();

fn vk_input(vk: u16, key_up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: 0,
                dwFlags: if key_up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// Send G-Helper's mode hotkey (`Ctrl+Shift+Alt+F16/F17/F18`) on a background thread.
pub fn send_mode_hotkey_async(mode: GHelperMode) {
    let vk = mode.hotkey_vk();
    thread::spawn(move || {
        let Some(_guard) = HOTKEY_GUARD.try_acquire() else { return };
        let ctrl = VK_CONTROL.0;
        let shift = VK_SHIFT.0;
        let alt = VK_MENU.0;
        unsafe {
            let down = [vk_input(ctrl, false), vk_input(shift, false), vk_input(alt, false)];
            let _ = SendInput(&down, std::mem::size_of::<INPUT>() as i32);
            thread::sleep(Duration::from_millis(25));

            let key_down = [vk_input(vk, false)];
            let _ = SendInput(&key_down, std::mem::size_of::<INPUT>() as i32);
            thread::sleep(Duration::from_millis(50));

            let up = [vk_input(vk, true), vk_input(alt, true), vk_input(shift, true), vk_input(ctrl, true)];
            let _ = SendInput(&up, std::mem::size_of::<INPUT>() as i32);
        }
    });
}
