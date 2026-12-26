//! Suspend Journal (`suspend_journal.json` in the per-user data folder).
//!
//! * Written **before** `NtSuspendProcess`, cleared **after** a successful resume.
//! * Records PID **plus** process creation time and exe path, so a recycled PID belonging to
//!   a *different* program is never resumed.
//! * On startup, any leftover entry is auto-resumed (if the process still exists and its identity matches).
//! * A corrupt journal is renamed to `suspend_journal.json.bad` (never deleted) and ignored.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::storage::write_atomic_public;

pub const JOURNAL_FILE: &str = "suspend_journal.json";
pub const JOURNAL_TMP: &str = "suspend_journal.json.tmp";
pub const JOURNAL_BAD: &str = "suspend_journal.json.bad";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalEntry {
    pub pid: u32,
    /// Process creation time as FILETIME (u64 ticks) — unique identity for a process instance.
    pub creation_time: u64,
    pub exe_path: String,
    pub suspended_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryOutcome {
    Resumed(JournalEntry),
    ProcessGone(JournalEntry),
    IdentityMismatch(JournalEntry),
    ResumeFailed(JournalEntry, String),
    QuarantinedCorrupt(PathBuf),
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

pub fn journal_path(data_dir: &Path) -> PathBuf {
    data_dir.join(JOURNAL_FILE)
}

pub fn bad_path(data_dir: &Path) -> PathBuf {
    data_dir.join(JOURNAL_BAD)
}

pub fn write_entry(data_dir: &Path, entry: &JournalEntry) -> Result<(), String> {
    static J_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = J_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = data_dir.join(format!("{JOURNAL_TMP}.{}.{seq}", std::process::id()));
    let bytes = serde_json::to_vec_pretty(entry).map_err(|e| e.to_string())?;
    write_atomic_public(&journal_path(data_dir), &tmp, &bytes).map_err(|e| e.to_string())
}

pub fn clear(data_dir: &Path) -> Result<(), String> {
    let p = journal_path(data_dir);
    match fs::remove_file(&p) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("could not clear {}: {e}", p.display())),
    }
}

pub fn read(data_dir: &Path) -> Result<Option<JournalEntry>, String> {
    let p = journal_path(data_dir);
    let text = match fs::read_to_string(&p) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("could not read {}: {e}", p.display())),
    };
    match serde_json::from_str::<JournalEntry>(&text) {
        Ok(e) if e.pid != 0 && e.creation_time != 0 => Ok(Some(e)),
        _ => Err(format!("{} is corrupt", p.display())),
    }
}

/// Startup recovery. Runs before anything else touches processes.
/// `info(pid)` returns `Some((creation_time, exe_path))` for a live process.
/// `resume(pid)` resumes and returns success/error.
pub fn recover_at_startup<F, R>(data_dir: &Path, mut info: F, mut resume: R) -> Vec<RecoveryOutcome>
where
    F: FnMut(u32) -> Option<(u64, String)>,
    R: FnMut(u32) -> Result<(), String>,
{
    let entry = match read(data_dir) {
        Ok(Some(e)) => e,
        Ok(None) => return Vec::new(),
        Err(read_err) => {
            let mut bad = bad_path(data_dir);
            if bad.exists() {
                bad = data_dir.join(format!("suspend_journal.{}.bad", now_ms()));
            }
            match fs::rename(journal_path(data_dir), &bad) {
                Ok(()) => return vec![RecoveryOutcome::QuarantinedCorrupt(bad)],
                Err(rename_err) => {
                    return vec![RecoveryOutcome::ResumeFailed(
                        JournalEntry {
                            pid: 0,
                            creation_time: 0,
                            exe_path: journal_path(data_dir).to_string_lossy().to_string(),
                            suspended_at_ms: now_ms(),
                        },
                        format!("{read_err}; could not quarantine: {rename_err}"),
                    )];
                }
            }
        }
    };
    let outcome = match info(entry.pid) {
        None => {
            let _ = clear(data_dir);
            RecoveryOutcome::ProcessGone(entry)
        }
        Some((creation, path)) if creation == entry.creation_time && same_exe(&path, &entry.exe_path) => match resume(entry.pid) {
            Ok(()) => {
                let _ = clear(data_dir);
                RecoveryOutcome::Resumed(entry.clone())
            }
            Err(e) => RecoveryOutcome::ResumeFailed(entry.clone(), e),
        },
        Some(_) => {
            let _ = clear(data_dir);
            RecoveryOutcome::IdentityMismatch(entry)
        }
    };
    vec![outcome]
}

pub fn same_exe(a: &str, b: &str) -> bool {
    let norm = |s: &str| s.trim().trim_matches('"').trim().replace('/', "\\");
    norm(a).eq_ignore_ascii_case(&norm(b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    fn entry() -> JournalEntry {
        JournalEntry { pid: 4242, creation_time: 987_654, exe_path: r"C:\Games\Foo\game.exe".into(), suspended_at_ms: 1000 }
    }

    #[test]
    fn write_read_clear() {
        let t = TempDir::new("journal");
        assert_eq!(read(t.path()).unwrap(), None);
        write_entry(t.path(), &entry()).unwrap();
        assert_eq!(read(t.path()).unwrap(), Some(entry()));
        clear(t.path()).unwrap();
        assert_eq!(read(t.path()).unwrap(), None);
        clear(t.path()).unwrap(); // clearing twice is fine
    }

    #[test]
    fn corrupt_journal_quarantined_as_bad() {
        let t = TempDir::new("jbad");
        let p = journal_path(t.path());
        fs::write(&p, "{ not json!!").unwrap();
        let out = recover_at_startup(t.path(), |_| None, |_| panic!("must not resume"));
        assert_eq!(out, vec![RecoveryOutcome::QuarantinedCorrupt(bad_path(t.path()))]);
        assert!(!p.exists());
        assert_eq!(fs::read_to_string(bad_path(t.path())).unwrap(), "{ not json!!");

        // Impossible values are also corrupt
        fs::write(&p, r#"{"pid":0,"creation_time":1,"exe_path":"x","suspended_at_ms":1}"#).unwrap();
        let out = recover_at_startup(t.path(), |_| None, |_| panic!());
        assert!(matches!(out[0], RecoveryOutcome::QuarantinedCorrupt(_)));
    }

    #[test]
    fn leftover_process_with_matching_identity_is_resumed() {
        let t = TempDir::new("jres");
        write_entry(t.path(), &entry()).unwrap();
        let mut resumed_pid = 0;
        let out = recover_at_startup(
            t.path(),
            |pid| {
                assert_eq!(pid, 4242);
                Some((987_654, r"c:\games\foo\GAME.EXE".into()))
            },
            |pid| {
                resumed_pid = pid;
                Ok(())
            },
        );
        assert_eq!(resumed_pid, 4242);
        assert!(matches!(out[0], RecoveryOutcome::Resumed(_)));
        assert_eq!(read(t.path()).unwrap(), None, "journal cleared after resume");
    }

    #[test]
    fn recycled_pid_with_different_process_is_not_touched() {
        let t = TempDir::new("jrecycle");
        write_entry(t.path(), &entry()).unwrap();
        let out = recover_at_startup(t.path(), |_| Some((123, r"C:\Windows\notepad.exe".into())), |_| panic!("must not resume another program"));
        assert!(matches!(out[0], RecoveryOutcome::IdentityMismatch(_)));
        assert_eq!(read(t.path()).unwrap(), None);
    }

    #[test]
    fn gone_process_clears_journal() {
        let t = TempDir::new("jgone");
        write_entry(t.path(), &entry()).unwrap();
        let out = recover_at_startup(t.path(), |_| None, |_| panic!());
        assert!(matches!(out[0], RecoveryOutcome::ProcessGone(_)));
        assert_eq!(read(t.path()).unwrap(), None);
    }

    #[test]
    fn failed_resume_is_reported_not_swallowed() {
        let t = TempDir::new("jfail");
        write_entry(t.path(), &entry()).unwrap();
        let out = recover_at_startup(t.path(), |_| Some((987_654, entry().exe_path)), |_| Err("access denied".into()));
        assert!(matches!(&out[0], RecoveryOutcome::ResumeFailed(_, m) if m == "access denied"));
    }
}
