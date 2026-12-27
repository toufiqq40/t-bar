//! Data model that is saved to `games.json`.
//!
//! Loading is deliberately *lenient*: numbers may arrive as strings or floats, empty strings
//! mean "not set", unknown fields are ignored and camelCase aliases are accepted. This keeps
//! old portable `games.json` files readable during migration.

use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

pub const DEFAULT_AFTERBURNER_PATH: &str = r"C:\Users\toufiq\Desktop\softwares\MSI Afterburner\MSIAfterburner.exe";
pub const DEFAULT_RTSS_PATH: &str = r"C:\Users\toufiq\Desktop\softwares\RivaTuner Statistics Server\RTSS.exe";
pub const FORMAT_VERSION: u32 = 1;

/// Unique-enough id for a new game, e.g. `g18f3a2c01b5d0007`.
pub fn new_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("g{:x}{:03x}", nanos, n & 0xfff)
}

// ---- lenient deserializers -------------------------------------------------

fn value_to_u64(v: &Value) -> Option<u64> {
    let from_f64 = |f: f64| if f.is_finite() && f >= 0.0 && f < u64::MAX as f64 { Some(f as u64) } else { None };
    match v {
        Value::Number(n) => n.as_u64().or_else(|| n.as_f64().and_then(from_f64)),
        Value::String(s) => {
            let t = s.trim();
            t.parse::<u64>().ok().or_else(|| t.parse::<f64>().ok().and_then(from_f64))
        }
        _ => None,
    }
}

fn de_u64<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    Ok(value_to_u64(&Value::deserialize(d)?).unwrap_or(0))
}

fn de_opt_u64<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u64>, D::Error> {
    Ok(value_to_u64(&Value::deserialize(d)?).filter(|&n| n > 0))
}

fn de_string<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::String(s) => s,
        _ => String::new(),
    })
}

fn de_opt_string<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::String(s) if !s.trim().is_empty() => Some(s),
        _ => None,
    })
}

fn de_bool<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::Bool(b) => b,
        Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(false),
        Value::String(s) => matches!(s.trim().to_ascii_lowercase().as_str(), "true" | "1" | "yes" | "on"),
        _ => false,
    })
}

// ---- Game ------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Game {
    #[serde(default = "new_id", deserialize_with = "de_id")]
    pub id: String,
    #[serde(default, deserialize_with = "de_string")]
    pub name: String,
    /// Game Executable (what T-BAR launches).
    #[serde(default, deserialize_with = "de_string", alias = "exePath")]
    pub exe_path: String,
    #[serde(default, deserialize_with = "de_opt_string", alias = "logoPath", skip_serializing_if = "Option::is_none")]
    pub logo_path: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string", skip_serializing_if = "Option::is_none")]
    pub args: Option<String>,
    #[serde(default, deserialize_with = "de_opt_string", alias = "workingDir", skip_serializing_if = "Option::is_none")]
    pub working_dir: Option<String>,
    /// "Actual Game Executable" for launchers / bootstraps.
    #[serde(default, deserialize_with = "de_opt_string", alias = "trackedExePath", skip_serializing_if = "Option::is_none")]
    pub tracked_exe_path: Option<String>,
    /// Exact playtime in seconds.
    #[serde(default, deserialize_with = "de_u64", alias = "playtimeSeconds")]
    pub playtime_seconds: u64,
    /// Unix time in milliseconds of the last session start.
    #[serde(default, deserialize_with = "de_opt_u64", alias = "lastPlayed", skip_serializing_if = "Option::is_none")]
    pub last_played: Option<u64>,
}

fn de_id<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::String(s) if !s.trim().is_empty() => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        _ => new_id(),
    })
}

impl Game {
    pub fn new(name: impl Into<String>, exe_path: impl Into<String>) -> Self {
        Self {
            id: new_id(),
            name: name.into(),
            exe_path: exe_path.into(),
            logo_path: None,
            args: None,
            working_dir: None,
            tracked_exe_path: None,
            playtime_seconds: 0,
            last_played: None,
        }
    }
}

// ---- Settings --------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    #[serde(deserialize_with = "de_bool")]
    pub auto_start: bool,
    #[serde(deserialize_with = "de_bool")]
    pub clock_24h: bool,
    #[serde(deserialize_with = "de_string")]
    pub afterburner_path: String,
    #[serde(deserialize_with = "de_string")]
    pub rtss_path: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            auto_start: false,
            clock_24h: false,
            afterburner_path: DEFAULT_AFTERBURNER_PATH.to_string(),
            rtss_path: DEFAULT_RTSS_PATH.to_string(),
        }
    }
}

impl Settings {
    pub fn normalize(&mut self) {
        self.afterburner_path = self.afterburner_path.trim().to_string();
        self.rtss_path = self.rtss_path.trim().to_string();
    }
}

// ---- Library ---------------------------------------------------------------

/// Playtime history preserved when a game is removed or uninstalled.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedPlaytime {
    #[serde(default, deserialize_with = "de_u64")]
    pub playtime_seconds: u64,
    #[serde(default, deserialize_with = "de_opt_u64", skip_serializing_if = "Option::is_none")]
    pub last_played: Option<u64>,
}

/// Normalized lookup key for preserving playtime by executable path.
pub fn playtime_key(exe_path: &str) -> String {
    exe_path.trim().trim_matches('"').trim().replace('/', "\\").to_ascii_lowercase()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Library {
    pub version: u32,
    pub games: Vec<Game>,
    pub settings: Settings,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub saved_playtime: BTreeMap<String, SavedPlaytime>,
}

impl Default for Library {
    fn default() -> Self {
        Self {
            version: FORMAT_VERSION,
            games: Vec::new(),
            settings: Settings::default(),
            saved_playtime: BTreeMap::new(),
        }
    }
}

impl Library {
    /// Parse `games.json` text. Accepts either `{ "games": [...], "settings": {...} }`
    /// or a bare legacy `[ ... ]` array of games.
    pub fn parse(text: &str) -> Result<Library, String> {
        let text = text.trim_start_matches('\u{feff}');
        let value: Value = serde_json::from_str(text).map_err(|e| format!("not valid JSON: {e}"))?;
        let mut lib = match value {
            Value::Array(_) => Library { games: serde_json::from_value(value).map_err(|e| format!("bad game entry: {e}"))?, ..Library::default() },
            Value::Object(mut map) => {
                let games = match map.remove("games") {
                    Some(g @ Value::Array(_)) => serde_json::from_value(g).map_err(|e| format!("bad game entry: {e}"))?,
                    Some(Value::Null) | None => Vec::new(),
                    Some(_) => return Err("\"games\" must be a list".to_string()),
                };
                let settings = match map.remove("settings") {
                    Some(s @ Value::Object(_)) => serde_json::from_value(s).map_err(|e| format!("bad settings: {e}"))?,
                    Some(Value::Null) | None => Settings::default(),
                    Some(_) => return Err("\"settings\" must be an object".to_string()),
                };
                let saved_playtime = match map.remove("saved_playtime") {
                    Some(sp @ Value::Object(_)) => serde_json::from_value(sp).map_err(|e| format!("bad saved_playtime entry: {e}"))?,
                    Some(Value::Null) | None => BTreeMap::new(),
                    Some(_) => return Err("\"saved_playtime\" must be an object".to_string()),
                };
                Library { version: FORMAT_VERSION, games, settings, saved_playtime }
            }
            _ => return Err("expected a JSON object or list".to_string()),
        };
        lib.normalize();
        Ok(lib)
    }

    pub fn to_json(&self) -> String {
        if let Ok(s) = serde_json::to_string_pretty(self) {
            return s;
        }
        let mut safe = self.clone();
        safe.normalize();
        serde_json::to_string_pretty(&safe).unwrap_or_else(|_| "{}".to_string())
    }

    /// Guarantee non-empty, unique ids and sane settings.
    pub fn normalize(&mut self) {
        self.version = FORMAT_VERSION;
        let mut seen = HashSet::new();
        for g in &mut self.games {
            let trimmed = g.id.trim();
            if trimmed.len() != g.id.len() {
                g.id = trimmed.to_string();
            }
            while g.id.is_empty() || !seen.insert(g.id.clone()) {
                g.id = new_id();
            }
        }
        self.settings.normalize();
    }

    pub fn find(&self, id: &str) -> Option<&Game> {
        self.games.iter().find(|g| g.id == id)
    }

    pub fn find_mut(&mut self, id: &str) -> Option<&mut Game> {
        self.games.iter_mut().find(|g| g.id == id)
    }

    pub fn remove(&mut self, id: &str) -> Option<Game> {
        let i = self.games.iter().position(|g| g.id == id)?;
        let g = self.games.remove(i);
        if g.playtime_seconds > 0 || g.last_played.is_some() {
            let key = playtime_key(&g.exe_path);
            if !key.is_empty() {
                let entry = self.saved_playtime.entry(key).or_default();
                entry.playtime_seconds = entry.playtime_seconds.max(g.playtime_seconds);
                entry.last_played = entry.last_played.max(g.last_played);
            }
        }
        Some(g)
    }

    /// Replace the game with the same id, or append it (restoring saved playtime for the same exe path).
    pub fn upsert(&mut self, mut game: Game) {
        match self.find_mut(&game.id) {
            Some(slot) => *slot = game,
            None => {
                if game.playtime_seconds == 0 {
                    let key = playtime_key(&game.exe_path);
                    if let Some(sp) = self.saved_playtime.get(&key) {
                        game.playtime_seconds = sp.playtime_seconds;
                        if game.last_played.is_none() {
                            game.last_played = sp.last_played;
                        }
                    }
                }
                self.games.push(game);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique() {
        let ids: HashSet<String> = (0..2000).map(|_| new_id()).collect();
        assert_eq!(ids.len(), 2000);
    }

    #[test]
    fn default_settings_match_spec() {
        let s = Settings::default();
        assert!(!s.auto_start && !s.clock_24h);
        assert!(s.afterburner_path.ends_with("MSIAfterburner.exe"));
        assert!(s.rtss_path.ends_with("RTSS.exe"));
    }

    #[test]
    fn roundtrip_keeps_everything() {
        let mut lib = Library::default();
        let mut g = Game::new("Doom", r"C:\Games\Doom\doom.exe");
        g.logo_path = Some(r"C:\x\logo.png".into());
        g.args = Some("-windowed".into());
        g.working_dir = Some(r"C:\Games\Doom".into());
        g.tracked_exe_path = Some(r"C:\Games\Doom\bin\doom_real.exe".into());
        g.playtime_seconds = 5400;
        g.last_played = Some(1_700_000_000_000);
        lib.games.push(g);
        let back = Library::parse(&lib.to_json()).unwrap();
        assert_eq!(back, lib);
    }

    #[test]
    fn optional_fields_are_omitted_when_none() {
        let mut lib = Library::default();
        lib.games.push(Game::new("A", "a.exe"));
        let json = lib.to_json();
        assert!(!json.contains("logo_path"));
        assert!(!json.contains("tracked_exe_path"));
        assert!(!json.contains("last_played"));
        assert!(json.contains("playtime_seconds"));
    }

    #[test]
    fn legacy_bare_array_with_loose_types() {
        let text = r#"[
            {"id": 7, "name": "Old", "exePath": "C:\\g\\old.exe", "logoPath": "", "args": "  ",
             "playtimeSeconds": "3600", "lastPlayed": 1699999999999.0, "extra": [1,2,3]},
            {"name": "NoId", "exe_path": "b.exe", "playtime_seconds": null, "last_played": null}
        ]"#;
        let lib = Library::parse(text).unwrap();
        assert_eq!(lib.games.len(), 2);
        let g = &lib.games[0];
        assert_eq!(g.id, "7");
        assert_eq!(g.exe_path, r"C:\g\old.exe");
        assert_eq!(g.logo_path, None);
        assert_eq!(g.args, None);
        assert_eq!(g.playtime_seconds, 3600);
        assert_eq!(g.last_played, Some(1_699_999_999_999));
        assert!(!lib.games[1].id.is_empty());
        assert_eq!(lib.games[1].playtime_seconds, 0);
        assert_eq!(lib.settings, Settings::default());
    }

    #[test]
    fn bom_and_missing_sections() {
        let lib = Library::parse("\u{feff}{\"games\":[{\"name\":\"X\",\"exe_path\":\"x.exe\"}]}").unwrap();
        assert_eq!(lib.games.len(), 1);
        let empty = Library::parse("{}").unwrap();
        assert!(empty.games.is_empty());
    }

    #[test]
    fn partial_settings_get_defaults() {
        let lib = Library::parse(r#"{"games":[],"settings":{"clock_24h":true,"ui_muted":true,"ui_volume":7}}"#).unwrap();
        assert!(lib.settings.clock_24h);
        assert!(lib.settings.afterburner_path.ends_with("MSIAfterburner.exe"));
    }

    #[test]
    fn rejects_garbage() {
        assert!(Library::parse("").is_err());
        assert!(Library::parse("{ not json").is_err());
        assert!(Library::parse("42").is_err());
        assert!(Library::parse(r#"{"games": 5}"#).is_err());
    }

    #[test]
    fn duplicate_ids_are_repaired() {
        let lib = Library::parse(r#"[{"id":"a","name":"1"},{"id":"a","name":"2"},{"id":"","name":"3"}]"#).unwrap();
        let ids: HashSet<_> = lib.games.iter().map(|g| g.id.clone()).collect();
        assert_eq!(ids.len(), 3);
        assert_eq!(lib.games[0].id, "a");
    }

    #[test]
    fn library_helpers() {
        let mut lib = Library::default();
        let g = Game::new("A", "a.exe");
        let id = g.id.clone();
        lib.upsert(g);
        let mut g2 = lib.find(&id).unwrap().clone();
        g2.name = "B".into();
        lib.upsert(g2);
        assert_eq!(lib.games.len(), 1);
        assert_eq!(lib.find(&id).unwrap().name, "B");
        assert!(lib.remove(&id).is_some());
        assert!(lib.remove(&id).is_none());
    }

    #[test]
    fn remove_preserves_playtime_and_readd_restores_it() {
        let mut lib = Library::default();
        let mut g = Game::new("Demo", r"C:\Games\Demo\demo.exe");
        g.playtime_seconds = 3600;
        g.last_played = Some(1_700_000_000_000);
        let id = g.id.clone();
        lib.upsert(g);

        assert!(lib.remove(&id).is_some());
        assert!(lib.games.is_empty());

        let parsed = Library::parse(&lib.to_json()).unwrap();
        let mut readded = Game::new("Demo", "c:/games/demo/demo.exe");
        readded.playtime_seconds = 0;
        let mut lib2 = parsed;
        let new_id = readded.id.clone();
        lib2.upsert(readded);
        let restored = lib2.find(&new_id).unwrap();
        assert_eq!(restored.playtime_seconds, 3600);
        assert_eq!(restored.last_played, Some(1_700_000_000_000));
    }
}
