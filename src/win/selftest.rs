//! `T-BAR.exe --selftest` : exercises the Windows-only Milestone-2 code on the real machine and
//! shows a report. It uses a throw-away folder in %TEMP% and a throw-away Task Scheduler entry
//! (`T-BAR-selftest`), so your real library and your real auto-start setting are never touched.

use std::fs;
use std::path::{Path, PathBuf};

use windows::core::{w, HSTRING};
use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONINFORMATION, MB_OK};

use tbar::model::{Game, Library};
use tbar::storage::{LoadSource, Storage};
use tbar::{autostart, ui_logic};

use super::icons::{self, IconSource};

struct Report {
    lines: Vec<String>,
    failures: u32,
}

impl Report {
    fn ok(&mut self, msg: impl AsRef<str>) {
        self.lines.push(format!("[ OK ]  {}", msg.as_ref()));
    }
    fn fail(&mut self, msg: impl AsRef<str>) {
        self.failures += 1;
        self.lines.push(format!("[FAIL]  {}", msg.as_ref()));
    }
    fn info(&mut self, msg: impl AsRef<str>) {
        self.lines.push(format!("        {}", msg.as_ref()));
    }
    fn check(&mut self, cond: bool, what: &str) {
        if cond {
            self.ok(what)
        } else {
            self.fail(what)
        }
    }
}

pub fn run() {
    let out_dir = std::env::temp_dir().join("tbar-selftest");
    let _ = fs::remove_dir_all(&out_dir);
    let mut r = Report { lines: Vec::new(), failures: 0 };

    if let Err(e) = fs::create_dir_all(&out_dir) {
        r.fail(format!("cannot create {}: {e}", out_dir.display()));
    } else {
        storage_checks(&mut r, &out_dir);
        icon_checks(&mut r, &out_dir);
        autostart_checks(&mut r);
        format_checks(&mut r);
    }

    r.lines.push(String::new());
    r.lines.push(if r.failures == 0 {
        "ALL CHECKS PASSED".to_string()
    } else {
        format!("{} CHECK(S) FAILED - please send me this report", r.failures)
    });
    r.lines.push(format!("Report + icons saved in: {}", out_dir.display()));
    let text = r.lines.join("\n");
    let _ = fs::write(out_dir.join("report.txt"), &text);

    unsafe {
        MessageBoxW(None, &HSTRING::from(text), w!("T-BAR Milestone 2 self-test"), MB_OK | MB_ICONINFORMATION);
    }
}

fn storage_checks(r: &mut Report, root: &Path) {
    // 1. fresh -> save -> reload
    let s = Storage::new(root.join("data"));
    match s.load_or_migrate(None) {
        Ok(l) => r.check(l.source == LoadSource::Fresh, "fresh storage creates games.json"),
        Err(e) => return r.fail(format!("fresh load: {e}")),
    }
    let mut lib = Library::default();
    let mut g = Game::new("Test Game", r"C:\Windows\System32\notepad.exe");
    g.playtime_seconds = 5400;
    lib.games.push(g);
    match s.save(&lib).and_then(|_| s.load_or_migrate(None)) {
        Ok(l) => r.check(l.library == lib && !s.tmp_path().exists(), "atomic save + reload round-trips, no .tmp left"),
        Err(e) => r.fail(format!("save/reload: {e}")),
    }

    // 2. invalid file must be an error and untouched
    let bad = Storage::new(root.join("bad"));
    let _ = fs::create_dir_all(bad.dir());
    let _ = fs::write(bad.games_path(), "{ broken");
    let refused = bad.load_or_migrate(None).is_err() && fs::read_to_string(bad.games_path()).map(|t| t == "{ broken").unwrap_or(false);
    r.check(refused, "damaged games.json is reported and NOT overwritten");

    // 3. migration, including relative + absolute Windows paths
    let legacy = root.join("legacy");
    let icons = legacy.join("icons_cache");
    let _ = fs::create_dir_all(&icons);
    let _ = fs::write(icons.join("one.png"), b"ONE");
    let json = format!(
        r#"[{{"id":"1","name":"Old","exe_path":"C:\\x.exe","logo_path":{},"playtime_seconds":3600}}]"#,
        serde_json::to_string(&icons.join("one.png").to_string_lossy()).unwrap_or_else(|_| "\"\"".to_string())
    );
    let _ = fs::write(legacy.join("games.json"), &json);
    let m = Storage::new(root.join("migrated"));
    match m.load_or_migrate(Some(&legacy)) {
        Ok(l) => {
            let copied = l.library.games.first().and_then(|g| g.logo_path.clone()).map(PathBuf::from).map(|p| p.is_file() && p.starts_with(m.icons_dir())).unwrap_or(false);
            r.check(matches!(l.source, LoadSource::Migrated { games: 1, icons_copied: 1, icons_missing: 0 }), "legacy library is migrated");
            r.check(copied, "legacy icon was copied into icons_cache");
            r.check(fs::read_to_string(legacy.join("games.json")).map(|t| t == json).unwrap_or(false) && icons.join("one.png").is_file(), "legacy originals untouched");
        }
        Err(e) => r.fail(format!("migration: {e}")),
    }

    // 4. what the real app would use
    match Storage::from_local_app_data() {
        Ok(real) => r.info(format!("Real data folder: {}", real.dir().display())),
        Err(e) => r.fail(e.to_string()),
    }
}

fn icon_checks(r: &mut Report, root: &Path) {
    let sysroot = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let mut targets = vec![PathBuf::from(&sysroot).join(r"System32\notepad.exe"), PathBuf::from(&sysroot).join("explorer.exe")];
    // Also try the user's own tools if they exist (nice real-world samples).
    let def = tbar::model::Settings::default();
    for p in [def.afterburner_path, def.rtss_path] {
        let p = PathBuf::from(p);
        if p.is_file() {
            targets.push(p);
        }
    }
    for (i, exe) in targets.iter().enumerate() {
        let name = exe.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        match icons::extract_png(exe) {
            Ok((png, src)) => {
                let dims = png_dims(&png);
                let src_name = if src == IconSource::Shell { "shell 256px" } else { "FALLBACK (shell failed)" };
                r.check(dims == Some((256, 256)), &format!("{name}: {} bytes PNG, {dims:?}, via {src_name}", png.len()));
                let _ = fs::write(root.join(format!("icon_{i}_{name}.png")), &png);
            }
            Err(e) => r.fail(format!("{name}: {e}")),
        }
    }
    // Fallback path alone.
    if let Some(first) = targets.first() {
        match icons::extract_fallback_png(first) {
            Ok(png) => {
                r.check(png_dims(&png) == Some((256, 256)), "ExtractAssociatedIcon fallback works");
                let _ = fs::write(root.join("icon_fallback_notepad.png"), &png);
            }
            Err(e) => r.fail(format!("fallback: {e}")),
        }
    }
    // Missing file must fail cleanly (no crash).
    r.check(icons::extract_png(Path::new(r"C:\definitely\not\here.exe")).is_err(), "missing exe is a clean error");

    // Cache helper end-to-end
    let s = Storage::new(root.join("cache_test"));
    match s.ensure_cached_icon("g1", &targets[0], |p| icons::extract_png(p).map(|x| x.0)) {
        Ok(p) => r.check(p.is_file(), "icon cached under icons_cache\\<id>.png"),
        Err(e) => r.fail(format!("cache: {e}")),
    }
}

fn autostart_checks(r: &mut Report) {
    let task = "T-BAR-selftest";
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("T-BAR.exe"));
    let _ = autostart::disable_named(task);
    r.check(!autostart::is_enabled_named(task), "test task absent before start");
    match autostart::enable_named(task, &exe) {
        Ok(()) => r.check(autostart::is_enabled_named(task), "Task Scheduler task created (ONLOGON, HIGHEST)"),
        Err(e) => r.fail(e),
    }
    match autostart::disable_named(task) {
        Ok(()) => r.check(!autostart::is_enabled_named(task), "Task Scheduler task deleted"),
        Err(e) => r.fail(e),
    }
    r.check(autostart::disable_named(task).is_ok(), "deleting a missing task is not an error");
    r.info(format!("Your real auto-start task \"T-BAR\" is currently: {}", if autostart::is_enabled() { "ON" } else { "off" }));
}

fn format_checks(r: &mut Report) {
    let samples = [0u64, 12 * 60, 45 * 60, 3599, 3600, 9000, (14.3 * 3600.0) as u64 + 5];
    let shown: Vec<String> = samples.iter().map(|&s| ui_logic::format_hours(s)).collect();
    let expect = ["0m", "12m", "45m", "59m", "1.0h", "2.5h", "14.3h"];
    r.check(shown == expect, &format!("playtime format: {}", shown.join("  ")));
}

fn png_dims(png: &[u8]) -> Option<(u32, u32)> {
    if png.len() < 24 || &png[1..4] != b"PNG" {
        return None;
    }
    let w = u32::from_be_bytes(png[16..20].try_into().ok()?);
    let h = u32::from_be_bytes(png[20..24].try_into().ok()?);
    Some((w, h))
}
