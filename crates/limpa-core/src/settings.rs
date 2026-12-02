use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::model::Group;

/// Far above any real settings file; a bigger one is not read into memory.
const MAX_SETTINGS_BYTES: u64 = 16 * 1024 * 1024;

/// Keeps a copy of a settings file that could not be read whole (`settings.json.unreadable-<unix secs>`), once per
/// distinct moment, so the user's original survives the next save.
fn backup_unreadable(path: &Path) {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let _ = fs::copy(path, path.with_extension(format!("json.unreadable-{secs}")));
}

/// Which modules a Sweep scan runs. All on by default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SmartCareScope {
    pub junk: bool,
    pub trash: bool,
    pub protection: bool,
    pub performance: bool,
    pub apps: bool,
    pub files: bool,
}

impl Default for SmartCareScope {
    fn default() -> Self {
        Self { junk: true, trash: true, protection: true, performance: true, apps: true, files: true }
    }
}

/// User preferences, persisted as JSON. Unknown or missing fields fall back to defaults so older files keep
/// loading after upgrades.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    /// Paths hidden from every scan (an ignored folder hides everything inside it).
    pub ignored: Vec<PathBuf>,
    pub smart_care: SmartCareScope,
    /// Show the menu bar extra.
    pub menu_bar: bool,
    /// Notify when the Trash grows past this many GB (None = off).
    pub notify_trash_gb: Option<u32>,
    /// Notify when free space drops below this many GB (None = off).
    pub notify_low_disk_gb: Option<u32>,
    /// Play sounds for the main actions (scan started/finished, cleanup done).
    pub sounds: bool,
    /// Default for user files, apps and leftovers: delete permanently instead of moving to the Trash. Each
    /// confirmation still lets the user choose.
    pub permanent_delete: bool,
    /// Unix seconds of the last finished Sweep run (None = never). Only `mark_smart_care` sets it.
    pub last_smart_care: Option<u64>,
    /// UI language: "en" (default), "pt" (Brazilian Portuguese) or "id" (Bahasa Indonesia).
    pub language: String,
    /// Files: a file counts as large from this many (decimal) megabytes, [`LARGE_FILE_MB_MIN`]–[`LARGE_FILE_MB_MAX`].
    pub large_file_mb: u32,
}

/// Bounds of [`Settings::large_file_mb`] (10 MB to 100 GB): below 10 MB the list would hold most of the home folder.
pub const LARGE_FILE_MB_MIN: u32 = 10;
pub const LARGE_FILE_MB_MAX: u32 = 100_000;
pub const LARGE_FILE_MB_DEFAULT: u32 = 500;

impl Default for Settings {
    fn default() -> Self {
        Self {
            ignored: Vec::new(),
            smart_care: SmartCareScope::default(),
            menu_bar: false,
            notify_trash_gb: None,
            notify_low_disk_gb: None,
            sounds: true,
            permanent_delete: false,
            last_smart_care: None,
            language: "en".into(),
            large_file_mb: LARGE_FILE_MB_DEFAULT,
        }
    }
}

impl Settings {
    /// ~/Library/Application Support/br.com.limpae/settings.json
    pub fn path_in(home: &Path) -> PathBuf {
        home.join("Library/Application Support/br.com.limpae/settings.json")
    }

    /// Loads from `path_in(home)`; on first run after the rebrand from Limpaemeo, carries the old preferences
    /// (ignore list included) over to the new location.
    pub fn load_migrating(home: &Path) -> Self {
        let path = Self::path_in(home);
        if fs::symlink_metadata(&path).is_err() {
            let old = home.join("Library/Application Support/br.com.limpaemeo/settings.json");
            if fs::symlink_metadata(&old).is_ok() {
                let s = Self::load(&old);
                if s.save(&path).is_ok() {
                    return s;
                }
            }
        }
        Self::load(&path)
    }

    /// Missing or unreadable settings are not an error: the app starts with defaults. A file that does not parse
    /// as a whole (a hand edit, a newer version's format) keeps every field that still does, so one bad value never
    /// silently empties the ignore list, and the original is copied aside before the next save replaces it.
    pub fn load(path: &Path) -> Self {
        if fs::metadata(path).is_ok_and(|m| m.len() > MAX_SETTINGS_BYTES) {
            backup_unreadable(path);
            return Self::default();
        }
        let Ok(bytes) = fs::read(path) else { return Self::default() };
        match serde_json::from_slice::<Self>(&bytes) {
            Ok(s) => s.sanitized(),
            Err(_) => {
                backup_unreadable(path);
                Self::salvage(&bytes).sanitized()
            }
        }
    }

    /// Field by field: each key of the stored object is kept when, on its own, it deserializes.
    fn salvage(bytes: &[u8]) -> Self {
        let Ok(serde_json::Value::Object(stored)) = serde_json::from_slice::<serde_json::Value>(bytes) else {
            return Self::default();
        };
        let Ok(serde_json::Value::Object(mut merged)) = serde_json::to_value(Self::default()) else {
            return Self::default();
        };
        for (k, v) in stored {
            let mut trial = merged.clone();
            trial.insert(k.clone(), v.clone());
            if serde_json::from_value::<Self>(serde_json::Value::Object(trial)).is_ok() {
                merged.insert(k, v);
            }
        }
        serde_json::from_value(serde_json::Value::Object(merged)).unwrap_or_default()
    }

    /// Values the UI could not have produced are reset: an unknown language becomes English.
    pub fn sanitized(mut self) -> Self {
        if !["en", "pt", "id"].contains(&self.language.as_str()) {
            self.language = "en".into();
        }
        self.large_file_mb = self.large_file_mb.clamp(LARGE_FILE_MB_MIN, LARGE_FILE_MB_MAX);
        self
    }

    /// Atomic write (temp file + rename) so a crash never leaves a truncated file. The temp file is created fresh
    /// (`O_EXCL`, never through a symlink planted at its predictable name) and readable by the user only.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        match fs::remove_file(&tmp) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let body = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        let mut f = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
        f.write_all(&body)?;
        f.sync_all()?;
        fs::rename(tmp, path)
    }

    /// The ignore list as removal checks need it: each entry as written and, when different, canonicalized, so
    /// a symlinked spelling still matches the resolved path of an item.
    pub fn excluded_for_removal(&self) -> Vec<PathBuf> {
        let mut out = Vec::with_capacity(self.ignored.len() * 2);
        for p in &self.ignored {
            out.push(p.clone());
            if let Ok(real) = std::fs::canonicalize(p)
                && &real != p
            {
                out.push(real);
            }
        }
        out
    }

    pub fn is_ignored(&self, path: &Path) -> bool {
        self.ignored.iter().any(|i| path.starts_with(i))
    }

    pub fn ignore(&mut self, path: PathBuf) {
        if !self.is_ignored(&path) {
            self.ignored.retain(|i| !i.starts_with(&path));
            self.ignored.push(path);
            self.ignored.sort();
        }
    }

    pub fn unignore(&mut self, path: &Path) -> bool {
        let before = self.ignored.len();
        self.ignored.retain(|i| i != path);
        self.ignored.len() != before
    }

    /// Drops ignored items, then groups left empty.
    pub fn filter(&self, groups: Vec<Group>) -> Vec<Group> {
        groups
            .into_iter()
            .map(|mut g| {
                g.items.retain(|i| !self.is_ignored(&i.path));
                g
            })
            .filter(|g| !g.items.is_empty())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Item, Policy};

    #[test]
    fn one_bad_value_keeps_the_rest_and_the_original() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("settings.json");
        fs::write(&p, br#"{"ignored":["/Users/x/Keep"],"sounds":"loud","language":"pt","menuBar":true}"#).unwrap();
        let s = Settings::load(&p);
        assert_eq!(s.ignored, [PathBuf::from("/Users/x/Keep")], "the ignore list survives a bad field");
        assert!(s.menu_bar && s.sounds, "good fields kept, the bad one falls back to its default");
        assert_eq!(s.language, "pt");
        let backups = fs::read_dir(t.path()).unwrap().filter_map(Result::ok);
        assert!(backups.into_iter().any(|e| e.file_name().to_string_lossy().contains("unreadable")));
        fs::write(&p, b"{not json").unwrap();
        assert_eq!(Settings::load(&p), Settings::default());
        fs::write(&p, br#"{"language":"xx"}"#).unwrap();
        assert_eq!(Settings::load(&p).language, "en");
    }

    #[test]
    fn large_file_size_is_kept_within_bounds() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("settings.json");
        assert_eq!(Settings::default().large_file_mb, LARGE_FILE_MB_DEFAULT);
        fs::write(&p, br#"{"largeFileMb":70}"#).unwrap();
        assert_eq!(Settings::load(&p).large_file_mb, 70);
        fs::write(&p, br#"{"largeFileMb":1}"#).unwrap();
        assert_eq!(Settings::load(&p).large_file_mb, LARGE_FILE_MB_MIN);
        fs::write(&p, br#"{"largeFileMb":4000000000}"#).unwrap();
        assert_eq!(Settings::load(&p).large_file_mb, LARGE_FILE_MB_MAX);
        // A value of the wrong type falls back to the default without touching the other fields.
        fs::write(&p, br#"{"largeFileMb":"big","language":"pt"}"#).unwrap();
        let s = Settings::load(&p);
        assert_eq!((s.large_file_mb, s.language.as_str()), (LARGE_FILE_MB_DEFAULT, "pt"));
    }

    #[test]
    fn save_never_writes_through_a_planted_temp_symlink() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("settings.json");
        let victim = t.path().join("victim");
        fs::write(&victim, b"keep").unwrap();
        std::os::unix::fs::symlink(&victim, p.with_extension("json.tmp")).unwrap();
        Settings::default().save(&p).unwrap();
        assert_eq!(fs::read(&victim).unwrap(), b"keep");
        assert_eq!(Settings::load(&p), Settings::default());
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn missing_or_corrupt_file_loads_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("s.json");
        assert_eq!(Settings::load(&p), Settings::default());
        fs::write(&p, b"{not json").unwrap();
        assert_eq!(Settings::load(&p), Settings::default());
        assert!(Settings::default().smart_care.junk);
    }

    #[test]
    fn roundtrip_and_partial_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = Settings::path_in(dir.path());
        let mut s = Settings::default();
        s.ignore(PathBuf::from("/a/b"));
        s.notify_trash_gb = Some(2);
        s.last_smart_care = Some(1_700_000_000);
        s.save(&p).unwrap();
        assert_eq!(Settings::load(&p), s);
        fs::write(&p, br#"{"menuBar": true}"#).unwrap();
        let partial = Settings::load(&p);
        assert!(partial.menu_bar && partial.smart_care.files && partial.sounds && partial.ignored.is_empty());
        assert_eq!(partial.last_smart_care, None);
        fs::write(&p, br#"{"lastSmartCare": 1700000000}"#).unwrap();
        assert_eq!(Settings::load(&p).last_smart_care, Some(1_700_000_000));
    }

    #[test]
    fn ignore_covers_descendants_and_collapses() {
        let mut s = Settings::default();
        s.ignore(PathBuf::from("/x/y/z"));
        s.ignore(PathBuf::from("/x/y"));
        assert_eq!(s.ignored, vec![PathBuf::from("/x/y")]);
        assert!(s.is_ignored(Path::new("/x/y/z/w")));
        assert!(!s.is_ignored(Path::new("/x/yy")));
        assert!(s.unignore(Path::new("/x/y")));
        assert!(!s.is_ignored(Path::new("/x/y/z")));
    }

    #[test]
    fn filter_drops_ignored_items_and_empty_groups() {
        let mut s = Settings::default();
        s.ignore(PathBuf::from("/c/a"));
        let item = |p: &str| Item {
            path: PathBuf::from(p),
            name: p.into(),
            size: 1,
            selected: true,
            note: None,
            modified: None,
            accessed: None,
            policy: Policy::MoveToTrash,
            ident: None,
        };
        let groups = vec![
            Group { id: "g1".into(), title: String::new(), description: String::new(), items: vec![item("/c/a")] },
            Group { id: "g2".into(), title: String::new(), description: String::new(), items: vec![item("/c/b")] },
        ];
        let out = s.filter(groups);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].id, "g2");
    }

    #[test]
    fn migrates_preferences_from_the_old_name_once() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("Library/Application Support/br.com.limpaemeo/settings.json");
        let mut s = Settings::default();
        s.ignore(PathBuf::from("/x"));
        s.save(&old).unwrap();
        let got = Settings::load_migrating(dir.path());
        assert_eq!(got.ignored, vec![PathBuf::from("/x")]);
        assert!(Settings::path_in(dir.path()).exists());
        // The new file wins from now on.
        let mut newer = got.clone();
        newer.sounds = false;
        newer.save(&Settings::path_in(dir.path())).unwrap();
        assert!(!Settings::load_migrating(dir.path()).sounds);
    }
}
