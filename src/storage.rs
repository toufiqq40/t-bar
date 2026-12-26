//! Portable storage beside the executable: `<exe_dir>\games.json` + `icons_cache\`.
//!
//! Rules
//! * Writes are atomic: `games.json.tmp` is written + flushed, then renamed over `games.json`.
//! * An existing but unreadable / invalid `games.json` is an **error** – it is never replaced by an empty library.
//! * First run: if no portable `games.json` exists beside the executable, a legacy per-user library in
//!   `%LOCALAPPDATA%\com.local.tbar` is imported once. Its icons are *copied*; originals are never deleted.

use std::fmt;
use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use crate::model::Library;

pub const APP_DIR_NAME: &str = "com.local.tbar";
pub const GAMES_FILE: &str = "games.json";
pub const GAMES_TMP: &str = "games.json.tmp";
pub const ICONS_DIR: &str = "icons_cache";

#[derive(Debug)]
pub enum StorageError {
    NoDataDir,
    Io { path: PathBuf, source: std::io::Error },
    Invalid { path: PathBuf, message: String },
}

impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StorageError::NoDataDir => write!(f, "Could not find %LOCALAPPDATA% to store your games."),
            StorageError::Io { path, source } => write!(f, "Could not access {}: {}", path.display(), source),
            StorageError::Invalid { path, message } => write!(
                f,
                "Your game library file is damaged and was NOT changed:\n{}\n\n{}\n\nFix or rename the file, then restart T-BAR.",
                path.display(),
                message
            ),
        }
    }
}

impl std::error::Error for StorageError {}

fn io_err(path: &Path, source: std::io::Error) -> StorageError {
    StorageError::Io { path: path.to_path_buf(), source }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadSource {
    /// Normal start: portable `games.json` beside the executable was read.
    Existing,
    /// No portable file beside the exe; a legacy `%LOCALAPPDATA%` library was imported.
    Migrated { games: usize, icons_copied: usize, icons_missing: usize },
    /// Nothing existed anywhere: a new empty library was created.
    Fresh,
}

#[derive(Debug)]
pub struct Loaded {
    pub library: Library,
    pub source: LoadSource,
}

#[derive(Debug, Clone)]
pub struct Storage {
    dir: PathBuf,
}

impl Storage {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// Portable storage beside the running executable (e.g. `C:\T-BAR\games.json` + `icons_cache\`).
    pub fn from_exe_dir() -> Result<Self, StorageError> {
        let exe = std::env::current_exe().map_err(|_| StorageError::NoDataDir)?;
        let dir = exe.parent().ok_or(StorageError::NoDataDir)?;
        Ok(Self::new(dir))
    }

    /// `%LOCALAPPDATA%\com.local.tbar`
    pub fn from_local_app_data() -> Result<Self, StorageError> {
        let base = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()).ok_or(StorageError::NoDataDir)?;
        Ok(Self::new(PathBuf::from(base).join(APP_DIR_NAME)))
    }

    /// Ensure the `icons_cache\` folder exists beside `games.json`.
    pub fn ensure_icons_dir(&self) -> Result<(), StorageError> {
        let dir = self.icons_dir();
        fs::create_dir_all(&dir).map_err(|e| io_err(&dir, e))
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }
    pub fn games_path(&self) -> PathBuf {
        self.dir.join(GAMES_FILE)
    }
    pub fn tmp_path(&self) -> PathBuf {
        self.dir.join(GAMES_TMP)
    }
    /// True if any atomic-save temp file (`games.json.*.tmp` or legacy `games.json.tmp`) remains.
    #[cfg(test)]
    pub fn has_leftover_tmp(&self) -> bool {
        if self.tmp_path().exists() {
            return true;
        }
        fs::read_dir(&self.dir)
            .ok()
            .map(|entries| {
                entries.flatten().any(|e| {
                    let name = e.file_name();
                    let s = name.to_string_lossy();
                    s.starts_with("games.json.") && s.ends_with(".tmp")
                })
            })
            .unwrap_or(false)
    }
    pub fn icons_dir(&self) -> PathBuf {
        self.dir.join(ICONS_DIR)
    }

    // ---- load / migrate ----------------------------------------------------

    pub fn load_or_migrate(&self, legacy_dir: Option<&Path>) -> Result<Loaded, StorageError> {
        let games = self.games_path();
        match read_library(&games) {
            Ok(library) => return Ok(Loaded { library, source: LoadSource::Existing }),
            Err(StorageError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }

        if let Some(legacy) = legacy_dir {
            let legacy_file = legacy.join(GAMES_FILE);
            // Never "migrate" the file onto itself (running straight from the data folder).
            if legacy_file.is_file() && !same_path(&legacy_file, &games) {
                let mut library = read_library(&legacy_file)?;
                let (copied, missing) = self.copy_legacy_icons(&mut library, legacy)?;
                self.save(&library)?;
                let n = library.games.len();
                return Ok(Loaded { library, source: LoadSource::Migrated { games: n, icons_copied: copied, icons_missing: missing } });
            }
        }

        let library = Library::default();
        self.save(&library)?;
        Ok(Loaded { library, source: LoadSource::Fresh })
    }

    /// Copy icons referenced from the legacy `icons_cache` into ours and re-point `logo_path`.
    /// Logos stored elsewhere (a file the user picked) are left as they are.
    fn copy_legacy_icons(&self, lib: &mut Library, legacy_dir: &Path) -> Result<(usize, usize), StorageError> {
        let legacy_icons = legacy_dir.join(ICONS_DIR);
        let dest_dir = self.icons_dir();
        let (mut copied, mut missing) = (0, 0);
        for g in &mut lib.games {
            let Some(logo) = g.logo_path.clone() else { continue };
            let raw = PathBuf::from(&logo);
            let src = if raw.is_absolute() { raw } else { legacy_dir.join(raw) };
            if !path_is_within(&src, &legacy_icons) {
                continue;
            }
            if !src.is_file() {
                g.logo_path = None;
                missing += 1;
                continue;
            }
            fs::create_dir_all(&dest_dir).map_err(|e| io_err(&dest_dir, e))?;
            let file_name = src.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "icon.png".into());
            let mut dest = dest_dir.join(&file_name);
            if dest.exists() {
                dest = dest_dir.join(format!("{}_{}", sanitize_id(&g.id), file_name));
            }
            fs::copy(&src, &dest).map_err(|e| io_err(&dest, e))?;
            g.logo_path = Some(dest.to_string_lossy().into_owned());
            copied += 1;
        }
        Ok((copied, missing))
    }

    // ---- save ----------------------------------------------------------------

    /// Atomic save: write unique temp file, flush to disk, rename over `games.json`.
    pub fn save(&self, lib: &Library) -> Result<(), StorageError> {
        static SAVE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = SAVE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = self.dir.join(format!("games.json.{}.{seq}.tmp", std::process::id()));
        write_atomic(&self.games_path(), &tmp, lib.to_json().as_bytes())
    }

    // ---- icon cache ----------------------------------------------------------

    pub fn icon_path_for(&self, game_id: &str) -> PathBuf {
        self.icons_dir().join(format!("{}.png", sanitize_id(game_id)))
    }

    /// Return the cached icon for a game, extracting it first if needed.
    /// `extract` receives the exe path and must return PNG bytes.
    pub fn ensure_cached_icon<F>(&self, game_id: &str, exe: &Path, extract: F) -> Result<PathBuf, String>
    where
        F: FnOnce(&Path) -> Result<Vec<u8>, String>,
    {
        let dest = self.icon_path_for(game_id);
        if fs::metadata(&dest).map(|m| m.len() > 0).unwrap_or(false) {
            return Ok(dest);
        }
        let png = extract(exe)?;
        let dir = self.icons_dir();
        fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = dest.with_extension(format!("png.{seq}.tmp"));
        write_atomic(&dest, &tmp, &png).map_err(|e| e.to_string())?;
        Ok(dest)
    }

    pub fn remove_cached_icon(&self, game_id: &str) {
        let _ = fs::remove_file(self.icon_path_for(game_id));
    }
}

fn read_library(path: &Path) -> Result<Library, StorageError> {
    let bytes = fs::read(path).map_err(|e| io_err(path, e))?;
    let text = String::from_utf8(bytes).map_err(|_| StorageError::Invalid { path: path.to_path_buf(), message: "file is not valid UTF-8 text".into() })?;
    Library::parse(&text).map_err(|message| StorageError::Invalid { path: path.to_path_buf(), message })
}

pub fn write_atomic_public(dest: &Path, tmp: &Path, bytes: &[u8]) -> Result<(), StorageError> {
    write_atomic(dest, tmp, bytes)
}

fn write_atomic(dest: &Path, tmp: &Path, bytes: &[u8]) -> Result<(), StorageError> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| io_err(parent, e))?;
    }
    let result = (|| -> std::io::Result<()> {
        let mut f = fs::File::create(tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        let mut last_err = None;
        for attempt in 0..4 {
            match fs::rename(tmp, dest) {
                Ok(()) => return Ok(()),
                Err(e) => {
                    last_err = Some(e);
                    if attempt < 3 {
                        std::thread::sleep(std::time::Duration::from_millis(15 * (attempt + 1)));
                    }
                }
            }
        }
        Err(last_err.unwrap())
    })();
    if let Err(e) = result {
        let _ = fs::remove_file(tmp);
        return Err(io_err(dest, e));
    }
    Ok(())
}

/// File-name-safe version of a game id.
pub fn sanitize_id(id: &str) -> String {
    let s: String = id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    if s.is_empty() {
        "game".to_string()
    } else {
        s
    }
}

fn norm_components(p: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            _ => out.push(c.as_os_str().to_string_lossy().to_lowercase()),
        }
    }
    out
}

/// Case-insensitive "is `child` inside `parent`" on normalised components.
fn path_is_within(child: &Path, parent: &Path) -> bool {
    let (c, p) = (norm_components(child), norm_components(parent));
    c.len() > p.len() && c[..p.len()] == p[..]
}

fn same_path(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => norm_components(a) == norm_components(b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Game;
    use crate::testutil::TempDir;

    fn sample_lib() -> Library {
        let mut lib = Library::default();
        let mut g = Game::new("Doom", r"C:\Games\doom.exe");
        g.playtime_seconds = 7200;
        lib.games.push(g);
        lib
    }

    #[test]
    fn from_exe_dir_and_ensure_icons_dir() {
        let s = Storage::from_exe_dir().expect("exe dir should exist");
        assert!(s.games_path().ends_with(GAMES_FILE));
        assert!(s.icons_dir().ends_with(ICONS_DIR));
        let t = TempDir::new("iconsdir");
        let tmp = Storage::new(t.path().join("app"));
        assert!(!tmp.icons_dir().exists());
        tmp.ensure_icons_dir().unwrap();
        assert!(tmp.icons_dir().is_dir());
    }

    #[test]
    fn fresh_start_creates_empty_library() {
        let t = TempDir::new("fresh");
        let s = Storage::new(t.path().join("data"));
        let l = s.load_or_migrate(None).unwrap();
        assert_eq!(l.source, LoadSource::Fresh);
        assert!(l.library.games.is_empty());
        assert!(s.games_path().is_file());
    }

    #[test]
    fn save_then_load_roundtrip_leaves_no_tmp_file() {
        let t = TempDir::new("rt");
        let s = Storage::new(t.path());
        let lib = sample_lib();
        s.save(&lib).unwrap();
        assert!(!s.has_leftover_tmp(), "tmp file must be renamed away");
        let back = s.load_or_migrate(None).unwrap();
        assert_eq!(back.source, LoadSource::Existing);
        assert_eq!(back.library, lib);
    }

    #[test]
    fn save_overwrites_atomically_and_keeps_valid_json() {
        let t = TempDir::new("over");
        let s = Storage::new(t.path());
        let mut lib = sample_lib();
        s.save(&lib).unwrap();
        lib.games[0].playtime_seconds = 9999;
        s.save(&lib).unwrap();
        let back = s.load_or_migrate(None).unwrap().library;
        assert_eq!(back.games[0].playtime_seconds, 9999);
    }

    #[test]
    fn invalid_existing_file_is_an_error_and_untouched() {
        let t = TempDir::new("bad");
        let s = Storage::new(t.path());
        fs::write(s.games_path(), "{ this is not json").unwrap();
        let err = s.load_or_migrate(None).unwrap_err();
        assert!(matches!(err, StorageError::Invalid { .. }));
        assert_eq!(fs::read_to_string(s.games_path()).unwrap(), "{ this is not json");
        assert!(err.to_string().contains("NOT changed"));
    }

    #[test]
    fn empty_existing_file_is_an_error_too() {
        let t = TempDir::new("empty");
        let s = Storage::new(t.path());
        fs::write(s.games_path(), "").unwrap();
        assert!(s.load_or_migrate(None).is_err());
        assert_eq!(fs::read(s.games_path()).unwrap().len(), 0);
    }

    #[test]
    fn existing_file_wins_over_legacy() {
        let t = TempDir::new("prio");
        let s = Storage::new(t.path().join("data"));
        s.save(&sample_lib()).unwrap();
        let legacy = t.path().join("legacy");
        fs::create_dir_all(&legacy).unwrap();
        fs::write(legacy.join(GAMES_FILE), r#"[{"name":"Other","exe_path":"o.exe"}]"#).unwrap();
        let l = s.load_or_migrate(Some(&legacy)).unwrap();
        assert_eq!(l.source, LoadSource::Existing);
        assert_eq!(l.library.games[0].name, "Doom");
    }

    #[test]
    fn migration_copies_icons_and_never_touches_originals() {
        let t = TempDir::new("mig");
        let legacy = t.path().join("old");
        let icons = legacy.join(ICONS_DIR);
        fs::create_dir_all(&icons).unwrap();
        fs::write(icons.join("a.png"), b"PNG-A").unwrap();
        fs::write(icons.join("b.png"), b"PNG-B").unwrap();
        let custom = t.path().join("my_logo.png");
        fs::write(&custom, b"CUSTOM").unwrap();

        let legacy_json = format!(
            r#"[
              {{"id":"1","name":"A","exe_path":"a.exe","logo_path":{a},"playtime_seconds":100}},
              {{"id":"2","name":"B","exe_path":"b.exe","logo_path":"icons_cache/b.png"}},
              {{"id":"3","name":"C","exe_path":"c.exe","logo_path":{c}}},
              {{"id":"4","name":"D","exe_path":"d.exe","logo_path":{gone}}},
              {{"id":"5","name":"E","exe_path":"e.exe"}}
            ]"#,
            a = serde_json::to_string(&icons.join("a.png").to_string_lossy()).unwrap(),
            c = serde_json::to_string(&custom.to_string_lossy()).unwrap(),
            gone = serde_json::to_string(&icons.join("missing.png").to_string_lossy()).unwrap(),
        );
        let legacy_file = legacy.join(GAMES_FILE);
        fs::write(&legacy_file, &legacy_json).unwrap();

        let s = Storage::new(t.path().join("new"));
        let l = s.load_or_migrate(Some(&legacy)).unwrap();
        assert_eq!(l.source, LoadSource::Migrated { games: 5, icons_copied: 2, icons_missing: 1 });

        let g = &l.library.games;
        let a_path = PathBuf::from(g[0].logo_path.clone().unwrap());
        assert!(a_path.starts_with(s.icons_dir()));
        assert_eq!(fs::read(&a_path).unwrap(), b"PNG-A");
        let b_path = PathBuf::from(g[1].logo_path.clone().unwrap());
        assert!(b_path.starts_with(s.icons_dir()), "relative legacy path must be resolved and copied");
        assert_eq!(fs::read(&b_path).unwrap(), b"PNG-B");
        assert_eq!(g[2].logo_path.as_deref(), Some(custom.to_string_lossy().as_ref()), "custom logos stay put");
        assert_eq!(g[3].logo_path, None, "missing icon reference is dropped");
        assert_eq!(g[0].playtime_seconds, 100);

        // originals untouched
        assert_eq!(fs::read_to_string(&legacy_file).unwrap(), legacy_json);
        assert_eq!(fs::read(icons.join("a.png")).unwrap(), b"PNG-A");
        assert_eq!(fs::read(icons.join("b.png")).unwrap(), b"PNG-B");
        assert!(custom.is_file());

        // it was saved: second start reads the new per-user file
        let again = s.load_or_migrate(Some(&legacy)).unwrap();
        assert_eq!(again.source, LoadSource::Existing);
        assert_eq!(again.library, l.library);
    }

    #[test]
    fn invalid_legacy_file_is_an_error_and_nothing_is_written() {
        let t = TempDir::new("badlegacy");
        let legacy = t.path().join("old");
        fs::create_dir_all(&legacy).unwrap();
        fs::write(legacy.join(GAMES_FILE), "garbage").unwrap();
        let s = Storage::new(t.path().join("new"));
        assert!(s.load_or_migrate(Some(&legacy)).is_err());
        assert!(!s.games_path().exists());
        assert_eq!(fs::read_to_string(legacy.join(GAMES_FILE)).unwrap(), "garbage");
    }

    #[test]
    fn legacy_dir_equal_to_data_dir_is_not_migrated_onto_itself() {
        let t = TempDir::new("self");
        let s = Storage::new(t.path());
        let l = s.load_or_migrate(Some(t.path())).unwrap();
        assert_eq!(l.source, LoadSource::Fresh);
    }

    #[test]
    fn icon_cache_extracts_once() {
        let t = TempDir::new("icon");
        let s = Storage::new(t.path());
        let mut calls = 0;
        let p1 = s
            .ensure_cached_icon("g1", Path::new("x.exe"), |_| {
                calls += 1;
                Ok(vec![1, 2, 3])
            })
            .unwrap();
        assert_eq!(fs::read(&p1).unwrap(), vec![1, 2, 3]);
        let p2 = s.ensure_cached_icon("g1", Path::new("x.exe"), |_| panic!("must come from cache")).unwrap();
        assert_eq!(p1, p2);
        assert_eq!(calls, 1);
        assert!(!p1.with_extension("png.tmp").exists());
        s.remove_cached_icon("g1");
        assert!(!p1.exists());
    }

    #[test]
    fn icon_extraction_failure_is_reported_and_nothing_cached() {
        let t = TempDir::new("iconfail");
        let s = Storage::new(t.path());
        let r = s.ensure_cached_icon("g1", Path::new("x.exe"), |_| Err("nope".into()));
        assert_eq!(r.unwrap_err(), "nope");
        assert!(!s.icon_path_for("g1").exists());
    }

    #[test]
    fn id_sanitizing_and_path_helpers() {
        assert_eq!(sanitize_id("a/b:c"), "a_b_c");
        assert_eq!(sanitize_id(""), "game");
        assert!(path_is_within(Path::new("/A/Icons_Cache/x.png"), Path::new("/a/icons_cache")));
        assert!(!path_is_within(Path::new("/a/icons_cache"), Path::new("/a/icons_cache")));
        assert!(!path_is_within(Path::new("/a/other/x.png"), Path::new("/a/icons_cache")));
    }
}
