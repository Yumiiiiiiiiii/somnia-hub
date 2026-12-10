//! App paths and JSON settings (atomic writes).
use crate::error::Result;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const OPENUPM_URL: &str = "https://package.openupm.com";

#[derive(Debug, Clone)]
pub struct AppPaths {
    pub data: PathBuf,
    pub cache: PathBuf,
    pub logs: PathBuf,
}

impl AppPaths {
    pub fn under(root: &Path) -> Self {
        Self { data: root.join("data"), cache: root.join("cache"), logs: root.join("logs") }
    }
    pub fn ensure(&self) -> Result<()> {
        for p in [&self.data, &self.cache, &self.logs] {
            std::fs::create_dir_all(p)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub language: String, // "auto" | "ja" | "en"
    pub theme: String,    // "system" | "light" | "dark"
    pub default_project_dir: Option<PathBuf>,
    pub backup_dir: Option<PathBuf>,
    pub unity_cli_path: Option<PathBuf>,
    pub extra_editor_dirs: Vec<PathBuf>,
    pub backup_exclude_library: bool,
    pub backup_keep_count: u32,
    pub show_prerelease: bool,
    /// App-wide UPM registries. Saving one here never touches any project's manifest.json.
    pub registries: Vec<RegistryEntry>,
    /// Set once the built-in registry list (OpenUPM) has been offered. After that, deleting it stays deleted.
    pub registries_seeded: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct RegistryEntry {
    pub name: String,
    pub url: String,
    pub scopes: Vec<String>,
    pub enabled: bool,
    pub last_checked: Option<i64>,
    pub last_ok: Option<bool>,
}

impl Default for RegistryEntry {
    fn default() -> Self {
        Self { name: String::new(), url: String::new(), scopes: vec![], enabled: true, last_checked: None, last_ok: None }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: "auto".into(),
            theme: "system".into(),
            default_project_dir: None,
            backup_dir: None,
            unity_cli_path: None,
            extra_editor_dirs: vec![],
            backup_exclude_library: true,
            backup_keep_count: 5,
            show_prerelease: false,
            registries: vec![],
            registries_seeded: false,
        }
    }
}

/// Write `bytes` to `path` atomically (temp file in same dir, then rename).
/// Temp file for one `atomic_write`, unique per call: two writes of the same file in this process (e.g. two
/// quick settings saves from background tasks) must not share, and tear, one temp file.
fn temp_path(path: &Path) -> PathBuf {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    path.with_extension(format!("tmp{}-{n}", std::process::id()))
}

pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = temp_path(path);
    // Write + flush to disk first. On any failure (disk full, quota, I/O error) remove the partial temp file so a
    // full disk is not made worse, and leave the real file untouched. fsync before rename so a power loss cannot
    // leave a renamed-but-empty file.
    let written = (|| -> std::io::Result<()> {
        use std::io::Write;
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()
    })();
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    // std::fs::rename replaces an existing file on Windows (MoveFileEx REPLACE_EXISTING): no delete-then-rename gap.
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })?;
    Ok(())
}

impl Settings {
    /// Missing or corrupt files fall back to defaults (corrupt file is kept as `.bad`).
    /// OpenUPM is registered in the app by default (the app list only: no project is touched). Offered once;
    /// a user who removes it is not given it again, and an existing entry with the same URL is never duplicated.
    pub fn with_default_registries(mut self) -> Settings {
        if !self.registries_seeded {
            self.registries_seeded = true;
            let norm = |u: &str| u.trim().trim_end_matches('/').to_ascii_lowercase();
            if !self.registries.iter().any(|r| norm(&r.url) == norm(OPENUPM_URL)) {
                self.registries.insert(0, RegistryEntry { name: "OpenUPM".into(), url: OPENUPM_URL.into(), scopes: vec!["com.openupm".into()], ..Default::default() });
            }
        }
        self
    }

    pub fn load(path: &Path) -> Settings {
        Self::load_raw(path).with_default_registries()
    }

    fn load_raw(path: &Path) -> Settings {
        match std::fs::read_to_string(path) {
            Ok(t) => serde_json::from_str(&t).unwrap_or_else(|e| {
                tracing::warn!("settings corrupt ({e}); using defaults");
                let _ = std::fs::rename(path, path.with_extension("json.bad"));
                Settings::default()
            }),
            Err(_) => Settings::default(),
        }
    }
    pub fn save(&self, path: &Path) -> Result<()> {
        atomic_write(path, serde_json::to_string_pretty(self)?.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openupm_is_registered_by_default_once() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("settings.json");
        // fresh install
        let s = Settings::load(&p);
        assert_eq!(s.registries.len(), 1);
        assert_eq!((s.registries[0].name.as_str(), s.registries[0].url.as_str()), ("OpenUPM", OPENUPM_URL));
        assert!(s.registries[0].enabled && s.registries[0].scopes == ["com.openupm"]);
        // the user removes it: it must not come back
        let mut s = s;
        s.registries.clear();
        s.save(&p).unwrap();
        assert!(Settings::load(&p).registries.is_empty());
        // an older settings file (no flag) that already has OpenUPM (any spelling of the URL) is not duplicated
        std::fs::write(&p, r#"{"registries":[{"name":"mine","url":"https://package.openupm.com/","scopes":["com.x"]}]}"#).unwrap();
        let s = Settings::load(&p);
        assert_eq!(s.registries.len(), 1);
        assert_eq!(s.registries[0].name, "mine");
        // an older file with an empty list gets it once
        std::fs::write(&p, r#"{"registries":[]}"#).unwrap();
        assert_eq!(Settings::load(&p).registries.len(), 1);
    }

    #[test]
    fn settings_file_with_a_removed_field_still_loads() {
        let s: Settings = serde_json::from_str(r#"{"language":"en","max_concurrent_downloads":4}"#).unwrap();
        assert_eq!(s.language, "en");
    }

    #[test]
    fn roundtrip_defaults_and_corrupt() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("settings.json");
        assert_eq!(Settings::load(&p), Settings::default().with_default_registries());
        let s = Settings { language: "ja".into(), backup_keep_count: 9, ..Default::default() }.with_default_registries();
        s.save(&p).unwrap();
        assert_eq!(Settings::load(&p), s);
        std::fs::write(&p, "{ not json").unwrap();
        assert_eq!(Settings::load(&p), Settings::default().with_default_registries());
        assert!(t.path().join("settings.json.bad").exists());
        std::fs::write(&p, r#"{"language":"en","future_key":1}"#).unwrap();
        assert_eq!(Settings::load(&p).language, "en");
    }
}

#[cfg(test)]
mod atomic_write_tests {
    use super::{atomic_write, temp_path};

    #[test]
    fn each_write_uses_its_own_temp_file() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("settings.json");
        let (a, b) = (temp_path(&f), temp_path(&f));
        assert_ne!(a, b);
        assert_eq!(a.parent(), f.parent(), "same folder, so the rename stays on one volume");
        atomic_write(&f, b"one").unwrap();
        atomic_write(&f, b"two").unwrap();
        assert_eq!(std::fs::read(&f).unwrap(), b"two");
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1, "no temp files left");
    }
}
