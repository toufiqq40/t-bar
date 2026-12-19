//! Write-ahead journal of processes T-BAR has frozen with NtSuspendProcess.
//!
//! The journal lives beside `games.json` (`suspended.json`) and is updated
//! around every suspend/resume so that a crash can never leave a game
//! frozen forever: startup recovery resumes anything still journaled.
//!
//! Ordering discipline:
//! - `add` **before** calling `suspend_process`;
//! - remove the entry if the suspend fails or reports the process gone;
//! - remove the entry only **after** a resume succeeds or the process is
//!   confirmed exited.
//!
//! A hard kill (Task Manager) runs no code at all — that case is covered
//! only by the startup recovery in `run()`. Soft failures (panic on the
//! main thread, normal exit) call `recover_from_journal()` too.

use crate::windows_ops::{self, ProcessIdentity, ProcessWaitHandle};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

const JOURNAL_FILE: &str = "suspended.json";
const CORRUPT_BACKUP: &str = "suspended.json.bad";

/// Full journal path for the library at `data_path` (the games.json file).
pub fn path_for(data_path: &Path) -> PathBuf {
    data_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(JOURNAL_FILE)
}

/// Records the journal location for this process (called once from `run()`
/// right after `AppState::new`), so recovery from a panic hook or the exit
/// path never has to touch shared in-memory state.
pub fn set_path(data_path: &Path) {
    let _ = JOURNAL_PATH.set(path_for(data_path));
}

static JOURNAL_PATH: OnceLock<PathBuf> = OnceLock::new();
/// Prevents a panic inside recovery (invoked from the panic hook) from
/// re-entering recovery recursively.
static RECOVERING: AtomicBool = AtomicBool::new(false);

/// Adds `identity` to the journal. Call this **before** `suspend_process`
/// so a crash between the two still records the freeze.
pub fn add(data_path: &Path, identity: ProcessIdentity) -> Result<(), String> {
    let path = path_for(data_path);
    let mut entries = load(&path)?;
    if !entries.contains(&identity) {
        entries.push(identity);
    }
    save(&path, &entries)
}

/// Removes `identity` from the journal. Call this only **after** a
/// successful resume or once the process is confirmed exited.
pub fn remove(data_path: &Path, identity: ProcessIdentity) -> Result<(), String> {
    let path = path_for(data_path);
    let mut entries = load(&path)?;
    if !entries.contains(&identity) {
        // Nothing journaled (including a missing file): stay a no-op.
        return Ok(());
    }
    entries.retain(|entry| *entry != identity);
    if entries.is_empty() {
        delete(&path)
    } else {
        save(&path, &entries)
    }
}

/// Loads the journal. A missing file means "nothing to recover". A corrupt
/// file never fails the caller: it is copied to `suspended.json.bad` and
/// treated as empty.
pub fn load(path: &Path) -> Result<Vec<ProcessIdentity>, String> {
    let raw = match fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("Could not read {}: {e}", path.display())),
    };
    match serde_json::from_str::<Vec<ProcessIdentity>>(&raw) {
        Ok(entries) => Ok(entries),
        Err(e) => {
            // Keep a copy for inspection and continue with an empty journal.
            let _ = fs::rename(path, path.with_extension("json.bad"));
            eprintln!(
                "Ignoring corrupt suspend journal {}: {e} (kept as {})",
                path.display(),
                CORRUPT_BACKUP
            );
            Ok(Vec::new())
        }
    }
}

/// Atomically replaces the journal (temp file, fsync, rename), mirroring
/// `save_data_atomic` in `state.rs`.
fn save(path: &Path, entries: &[ProcessIdentity]) -> Result<(), String> {
    let json = serde_json::to_string_pretty(entries).map_err(|e| e.to_string())?;
    let tmp_path = path.with_extension("json.tmp");
    let write_result = (|| -> std::io::Result<()> {
        let mut temp = fs::File::create(&tmp_path)?;
        temp.write_all(json.as_bytes())?;
        temp.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "Write temp failed for {}: {e}",
            tmp_path.display()
        ));
    }
    if let Err(e) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "Could not replace {} (the previous file was preserved): {e}",
            path.display()
        ));
    }
    Ok(())
}

fn delete(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("Could not remove {}: {e}", path.display())),
    }
}

/// Outcome of one recovery pass.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct RecoveryReport {
    pub resumed: usize,
    pub dropped: usize,
    pub errors: Vec<String>,
}

/// Best-effort unfreeze driven purely by the journal **on disk**: it never
/// locks shared in-memory state, so it is safe from a panic hook or the
/// exit path where mutexes may be held or poisoned. A missing journal
/// means "nothing to recover".
pub fn recover_from_journal() -> RecoveryReport {
    let Some(path) = JOURNAL_PATH.get() else {
        return RecoveryReport::default();
    };
    if RECOVERING.swap(true, Ordering::SeqCst) {
        // Recovery re-entered itself (a panic inside the panic hook).
        return RecoveryReport::default();
    }
    // Reset even if `recover_at` unwinds, so a later pass still runs.
    struct RecoverGuard;
    impl Drop for RecoverGuard {
        fn drop(&mut self) {
            RECOVERING.store(false, Ordering::SeqCst);
        }
    }
    let _guard = RecoverGuard;
    recover_at(path)
}

/// The recovery pass over an explicit journal path (also used by tests).
fn recover_at(path: &Path) -> RecoveryReport {
    let mut report = RecoveryReport::default();
    let entries = match load(path) {
        Ok(entries) => entries,
        Err(e) => {
            report.errors.push(e);
            return report;
        }
    };
    if entries.is_empty() {
        return report;
    }
    let mut keep = Vec::new();
    for identity in entries {
        // A missing handle means the process exited or the PID was reused:
        // never resume a process whose identity does not match.
        match ProcessWaitHandle::open(identity) {
            Ok(None) => report.dropped += 1,
            Ok(Some(_)) => match windows_ops::resume_process(identity) {
                Ok(true) => report.resumed += 1,
                // The process exited between the open and the resume.
                Ok(false) => report.dropped += 1,
                Err(e) => {
                    report
                        .errors
                        .push(format!("Could not resume PID {}: {e}", identity.pid));
                    keep.push(identity);
                }
            },
            Err(e) => {
                report
                    .errors
                    .push(format!("Could not verify PID {}: {e}", identity.pid));
                keep.push(identity);
            }
        }
    }
    // Entries that could not be recovered stay journaled for the next try.
    let persist = if keep.is_empty() {
        delete(path)
    } else {
        save(path, &keep)
    };
    if let Err(e) = persist {
        report.errors.push(e);
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "tbar-suspend-journal-{}-{tag}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch dir");
        dir.join("games.json")
    }

    fn fake(pid: u32) -> ProcessIdentity {
        ProcessIdentity {
            pid,
            creation_time: 12_345,
        }
    }

    #[test]
    fn add_remove_and_round_trip() {
        let data_path = scratch("roundtrip");
        let journal = path_for(&data_path);
        let a = fake(101);
        let b = fake(202);

        add(&data_path, a).unwrap();
        add(&data_path, a).unwrap(); // duplicate adds stay a single entry
        add(&data_path, b).unwrap();
        assert_eq!(load(&journal).unwrap(), vec![a, b]);

        remove(&data_path, a).unwrap();
        assert_eq!(load(&journal).unwrap(), vec![b]);
        remove(&data_path, b).unwrap();
        assert!(!journal.exists(), "an empty journal is deleted");
        let _ = fs::remove_dir_all(journal.parent().unwrap());
    }

    #[test]
    fn removing_an_unjournaled_identity_is_a_noop() {
        let data_path = scratch("noop");
        remove(&data_path, fake(7)).unwrap();
        assert!(!path_for(&data_path).exists());
        let _ = fs::remove_dir_all(data_path.parent().unwrap());
    }

    #[test]
    fn a_missing_journal_loads_as_empty() {
        let data_path = scratch("missing");
        assert!(load(&path_for(&data_path)).unwrap().is_empty());
        let _ = fs::remove_dir_all(data_path.parent().unwrap());
    }

    #[test]
    fn a_corrupt_journal_is_quarantined_and_ignored() {
        let data_path = scratch("corrupt");
        let journal = path_for(&data_path);
        fs::write(&journal, "{ this is not json").unwrap();

        assert!(
            load(&journal).unwrap().is_empty(),
            "a corrupt journal must not fail the caller"
        );
        let backup = journal.with_extension("json.bad");
        assert_eq!(
            fs::read_to_string(&backup).unwrap(),
            "{ this is not json",
            "the corrupt bytes must be kept for inspection"
        );
        assert!(!journal.exists());
        let _ = fs::remove_dir_all(journal.parent().unwrap());
    }

    #[test]
    fn recovery_drops_an_identity_that_no_longer_matches() {
        let data_path = scratch("mismatch");
        let journal = path_for(&data_path);
        // u32::MAX is never a valid Windows PID: the identity cannot match
        // a live process, so recovery must drop it without resuming.
        add(&data_path, fake(u32::MAX)).unwrap();

        let report = recover_at(&journal);
        assert_eq!(report.resumed, 0);
        assert_eq!(report.dropped, 1);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(!journal.exists(), "the recovered entry must be gone");
        let _ = fs::remove_dir_all(journal.parent().unwrap());
    }

    /// Real-process test: a journaled live process is resumed and the
    /// journal is cleared. Resuming an already-running process is a no-op.
    #[cfg(target_os = "windows")]
    #[test]
    fn recovery_resumes_a_live_journaled_process() {
        let data_path = scratch("live");
        let journal = path_for(&data_path);
        let identity = crate::windows_ops::identify_process(std::process::id())
            .unwrap()
            .expect("the test process must be identifiable");
        add(&data_path, identity).unwrap();

        let report = recover_at(&journal);
        assert_eq!(report.resumed, 1, "{:?}", report.errors);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(!journal.exists(), "the journal must be empty afterward");
        let _ = fs::remove_dir_all(journal.parent().unwrap());
    }
}
