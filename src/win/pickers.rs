//! Native Windows file pickers via `IFileOpenDialog` (no third-party dialog crates).

use std::ffi::c_void;
use std::path::Path;

use windows::core::{Interface, PCWSTR};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, IFileDialog, IShellItem, SHCreateItemFromParsingName, FOS_FILEMUSTEXIST,
    FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, SIGDN_FILESYSPATH,
};
use windows::Win32::Foundation::HWND;

pub fn pick_exe(owner: HWND, title: &str, current_path: &str) -> Option<String> {
    let n1 = wide("Game programs (*.exe)");
    let s1 = wide("*.exe");
    let n2 = wide("All files");
    let s2 = wide("*.*");
    let specs = [
        COMDLG_FILTERSPEC { pszName: PCWSTR(n1.as_ptr()), pszSpec: PCWSTR(s1.as_ptr()) },
        COMDLG_FILTERSPEC { pszName: PCWSTR(n2.as_ptr()), pszSpec: PCWSTR(s2.as_ptr()) },
    ];
    run_dialog(owner, title, &specs, current_path, default_dir_from_exe(true))
}

pub fn pick_logo(owner: HWND, current_path: &str) -> Option<String> {
    let n1 = wide("Images & icons (*.png;*.jpg;*.ico)");
    let s1 = wide("*.png;*.jpg;*.jpeg;*.ico;*.bmp");
    let n2 = wide("All files");
    let s2 = wide("*.*");
    let specs = [
        COMDLG_FILTERSPEC { pszName: PCWSTR(n1.as_ptr()), pszSpec: PCWSTR(s1.as_ptr()) },
        COMDLG_FILTERSPEC { pszName: PCWSTR(n2.as_ptr()), pszSpec: PCWSTR(s2.as_ptr()) },
    ];
    run_dialog(owner, "Choose Custom Logo / Icon", &specs, current_path, default_dir_from_exe(false))
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn default_dir_from_exe(is_exe: bool) -> Option<String> {
    if !is_exe {
        return None;
    }
    std::env::var("SystemRoot").ok().map(|r| format!(r"{}\System32", r)).filter(|p| Path::new(p).is_dir())
}

fn run_dialog(owner: HWND, title: &str, specs: &[COMDLG_FILTERSPEC], current: &str, fallback_dir: Option<String>) -> Option<String> {
    unsafe {
        let dlg: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let fdlg: IFileDialog = dlg.cast().ok()?;
        let _ = fdlg.SetOptions(FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST | FOS_PATHMUSTEXIST);
        if !specs.is_empty() {
            let _ = fdlg.SetFileTypes(specs);
        }
        let t = wide(title);
        let _ = fdlg.SetTitle(PCWSTR(t.as_ptr()));

        // Open in the folder of the current text (if sensible), else System32 (for exes) / last folder.
        let start_dir = dir_for(current).or(fallback_dir);
        if let Some(dir) = start_dir {
            let dw = wide(&dir);
            let item_res: windows::core::Result<IShellItem> = SHCreateItemFromParsingName(PCWSTR(dw.as_ptr()), None);
            if let Ok(item) = item_res {
                let _ = fdlg.SetDefaultFolder(&item);
            }
        }

        // User pressing Cancel returns Err -> Ok(None) (no error popup).
        fdlg.Show(Some(owner)).ok()?;
        let item: IShellItem = fdlg.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        if pwstr.0.is_null() {
            return None;
        }
        let mut len = 0usize;
        while len < 32768 && *pwstr.0.add(len) != 0 {
            len += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(pwstr.0, len));
        CoTaskMemFree(Some(pwstr.0 as *const c_void));
        if s.is_empty() { None } else { Some(s) }
    }
}

fn dir_for(current: &str) -> Option<String> {
    let s = current.trim().trim_matches('"');
    if s.is_empty() {
        return None;
    }
    let p = Path::new(s);
    let dir = if p.is_dir() {
        p.to_path_buf()
    } else {
        p.parent().map(Path::to_path_buf)?
    };
    if dir.is_dir() {
        Some(dir.to_string_lossy().into_owned())
    } else {
        None
    }
}
