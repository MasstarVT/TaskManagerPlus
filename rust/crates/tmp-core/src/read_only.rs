//! App-wide read-only mode switch (port of Services/ReadOnlyModeService.cs).
//! Every mutating command consults [`ReadOnlyMode::is_read_only`] before acting.

use crate::paths::AppPaths;
use std::fs;
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct ReadOnlyMode {
    settings_path: PathBuf,
    cached: Option<bool>,
}

impl ReadOnlyMode {
    pub fn new(paths: &AppPaths) -> Self {
        Self {
            settings_path: paths.get_path(&["read-only-mode.json"]),
            cached: None,
        }
    }

    pub fn with_path(settings_path: PathBuf) -> Self {
        Self {
            settings_path,
            cached: None,
        }
    }

    pub fn is_read_only(&mut self) -> bool {
        if let Some(v) = self.cached {
            return v;
        }
        let value = self.load();
        self.cached = Some(value);
        value
    }

    pub fn set_read_only(&mut self, value: bool) {
        if self.cached == Some(value) {
            return;
        }
        self.cached = Some(value);
        self.save(value);
    }

    fn load(&self) -> bool {
        let Ok(text) = fs::read_to_string(&self.settings_path) else {
            return false;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
            return false;
        };
        value
            .get("IsReadOnly")
            .or_else(|| value.get("isReadOnly"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    }

    fn save(&self, value: bool) {
        if let Some(parent) = self.settings_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let json = serde_json::json!({ "IsReadOnly": value }).to_string();
        let _ = fs::write(&self.settings_path, json);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_or_corrupt_file_defaults_to_writable() {
        let dir = tempfile::tempdir().unwrap();
        let mut mode = ReadOnlyMode::with_path(dir.path().join("read-only-mode.json"));
        assert!(!mode.is_read_only());

        fs::write(dir.path().join("read-only-mode.json"), "{not json").unwrap();
        let mut corrupt = ReadOnlyMode::with_path(dir.path().join("read-only-mode.json"));
        assert!(!corrupt.is_read_only());
    }

    #[test]
    fn toggle_persists_across_instances() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("read-only-mode.json");
        let mut mode = ReadOnlyMode::with_path(path.clone());
        mode.set_read_only(true);
        assert!(mode.is_read_only());
        assert!(path.is_file());

        let mut reloaded = ReadOnlyMode::with_path(path.clone());
        assert!(reloaded.is_read_only());
        reloaded.set_read_only(false);
        assert!(!reloaded.is_read_only());
        let mut again = ReadOnlyMode::with_path(path);
        assert!(!again.is_read_only());
    }
}
