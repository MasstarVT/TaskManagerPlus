//! Single source of truth for where persisted state lives (port of Services/AppPaths.cs).
//!
//! Covers normal mode (%AppData%\TaskManagerPlus), portable mode (Settings next to the
//! executable, triggered by `--portable` or a `portable.marker` file), technician-mode
//! per-machine partitions, the reserved-name validation for machine names, and the
//! reparse-guarded atomic text writes used by every settings/journal writer.

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

const RESERVED_DEVICE_NAMES: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

#[derive(Clone, Debug)]
pub struct AppPaths {
    portable: bool,
    exe_dir: PathBuf,
    appdata_dir: PathBuf,
    selected_machine: Option<String>,
    settings_override: Option<PathBuf>,
}

impl AppPaths {
    /// Initializes paths from launch args. `exe_dir` is the folder containing the executable,
    /// `appdata_dir` is the roaming AppData folder. Portable mode is selected when any arg is
    /// `--portable` (case-insensitive) or `<exe_dir>/portable.marker` exists.
    pub fn initialize(args: &[String], exe_dir: PathBuf, appdata_dir: PathBuf) -> Self {
        let flagged = args.iter().any(|a| a.eq_ignore_ascii_case("--portable"));
        let marker_present = exe_dir.join("portable.marker").is_file();
        let portable = flagged || marker_present;

        let mut paths = Self {
            portable,
            exe_dir,
            appdata_dir,
            selected_machine: None,
            settings_override: None,
        };
        if portable {
            paths.selected_machine = Self::load_selected_machine(&paths.technician_mode_state_path());
        }
        paths
    }

    /// Like [`Self::initialize`], but redirects the settings directory to `override_dir`
    /// (used by the CLI's --data-dir for isolated/test runs).
    pub fn with_settings_override(
        args: &[String],
        exe_dir: PathBuf,
        appdata_dir: PathBuf,
        override_dir: Option<PathBuf>,
    ) -> Self {
        let mut paths = Self::initialize(args, exe_dir, appdata_dir);
        paths.settings_override = override_dir;
        paths
    }

    pub fn is_portable(&self) -> bool {
        self.portable
    }

    pub fn selected_machine(&self) -> Option<&str> {
        self.selected_machine.as_deref()
    }

    pub fn settings_directory(&self) -> PathBuf {
        if let Some(dir) = &self.settings_override {
            return dir.clone();
        }
        if !self.portable {
            return self.appdata_dir.join("TaskManagerPlus");
        }
        let flat = self.exe_dir.join("Settings");
        match &self.selected_machine {
            Some(machine) if !machine.is_empty() => flat.join("Machines").join(machine),
            _ => flat,
        }
    }

    pub fn get_path(&self, segments: &[&str]) -> PathBuf {
        let mut p = self.settings_directory();
        for s in segments {
            p.push(s);
        }
        p
    }

    /// Registers this machine's partition and switches to it. No-op outside portable mode.
    pub fn register_current_machine(&mut self, machine_name: &str) -> io::Result<()> {
        if !self.portable {
            return Ok(());
        }
        let fingerprint = sanitize_for_file_system(machine_name);
        let _ = fs::create_dir_all(self.portable_machines_root().join(&fingerprint));
        self.switch_machine(Some(&fingerprint))
    }

    /// Persists the selected machine for the next launch. Does not hot-swap the current
    /// `selected_machine` (matching the C# behavior: paths are computed once at startup).
    pub fn switch_machine(&self, machine_name: Option<&str>) -> io::Result<()> {
        if !self.portable {
            return Ok(());
        }
        fs::create_dir_all(self.exe_dir.join("Settings"))?;
        let state = serde_json::json!({ "SelectedMachine": machine_name });
        fs::write(
            self.technician_mode_state_path(),
            serde_json::to_string(&state).unwrap_or_default(),
        )
    }

    /// Every registered machine folder under Settings\Machines, sorted case-insensitively.
    pub fn list_machines(&self) -> Vec<String> {
        if !self.portable {
            return Vec::new();
        }
        let root = self.portable_machines_root();
        let Ok(read) = fs::read_dir(root) else {
            return Vec::new();
        };
        let mut names: Vec<String> = read
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| !n.is_empty())
            .collect();
        names.sort_by_key(|a| a.to_ascii_lowercase());
        names
    }

    fn portable_machines_root(&self) -> PathBuf {
        self.exe_dir.join("Settings").join("Machines")
    }

    fn technician_mode_state_path(&self) -> PathBuf {
        self.exe_dir
            .join("Settings")
            .join("technician-mode.json")
    }

    fn load_selected_machine(path: &Path) -> Option<String> {
        let text = fs::read_to_string(path).ok()?;
        let value: serde_json::Value = serde_json::from_str(&text).ok()?;
        let machine = value
            .get("SelectedMachine")
            .or_else(|| value.get("selectedMachine"))?
            .as_str()?;
        if machine.is_empty() || !is_valid_machine_name(machine) {
            return None;
        }
        Some(machine.to_string())
    }

    /// Atomic write: writes to a sibling `.tmp` file then renames over `path` so a crash
    /// leaves either the old file or the new one, never a truncated mix.
    pub fn write_all_text_atomic(&self, path: &Path, contents: &str) -> io::Result<()> {
        self.write_all_text_atomic_checked(path, contents)
    }

    /// Reparse-guarded atomic write: refuses to write into the settings folder through a
    /// junction/symlink component (an unelevated attacker could otherwise redirect the elevated
    /// process's settings write). Paths outside the settings folder are left to the caller.
    pub fn write_all_text_atomic_checked(&self, path: &Path, contents: &str) -> io::Result<()> {
        if let Some(reason) = self.find_redirected_output(path) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("Refusing elevated write to a redirected settings path: {reason}"),
            ));
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("settings");
        let tmp = path.with_file_name(format!("{file_name}.{}.tmp", unique_suffix()));
        let result = (|| -> io::Result<()> {
            fs::write(&tmp, contents)?;
            fs::rename(&tmp, path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result
    }

    /// Reparse-guarded append.
    pub fn append_all_text_guarded(&self, path: &Path, contents: &str) -> io::Result<()> {
        if let Some(reason) = self.find_redirected_output(path) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("Refusing elevated write to a redirected settings path: {reason}"),
            ));
        }
        use std::io::Write;
        let mut f = fs::OpenOptions::new().create(true).append(true).open(path)?;
        f.write_all(contents.as_bytes())
    }

    /// Returns a short reason when any component from the settings root down to `path` is a
    /// junction or symbolic link; None when safe or when `path` is outside the settings folder.
    pub fn find_redirected_output(&self, path: &Path) -> Option<String> {
        let settings = normalize_path(&self.settings_directory())?;
        let full = normalize_path(&path.canonicalize_or_self())?;

        let settings_key = settings.to_string_lossy().to_lowercase();
        let full_key = full.to_string_lossy().to_lowercase();
        let mut inside = false;
        for candidate in [&settings_key, &settings_key_with_sep(&settings_key)] {
            if full_key.starts_with(candidate.as_str()) && full_key.len() > candidate.len() {
                inside = true;
                break;
            }
        }
        if !inside {
            return None;
        }

        let mut current = full.clone();
        loop {
            if is_reparse_point(&current) {
                return Some(format!("{} is a junction or symbolic link", current.display()));
            }
            if normalize_path(&current)
                .map(|p| p.to_string_lossy().to_lowercase() == settings_key)
                .unwrap_or(false)
            {
                return None;
            }
            match current.parent() {
                Some(parent) if parent != current => current = parent.to_path_buf(),
                _ => return None,
            }
        }
    }
}

trait CanonicalizeOrSelf {
    fn canonicalize_or_self(&self) -> PathBuf;
}

impl CanonicalizeOrSelf for Path {
    fn canonicalize_or_self(&self) -> PathBuf {
        // Canonicalize the deepest existing ancestor, then re-append the rest, so a path that
        // does not exist yet still resolves its existing (possibly linked) parent components.
        let mut existing = self.to_path_buf();
        let mut tail: Vec<std::ffi::OsString> = Vec::new();
        while !existing.exists() {
            match existing.file_name() {
                Some(name) => {
                    tail.push(name.to_os_string());
                    if !existing.pop() {
                        break;
                    }
                }
                None => break,
            }
        }
        let mut resolved = fs::canonicalize(&existing).unwrap_or(existing);
        for part in tail.into_iter().rev() {
            resolved.push(part);
        }
        resolved
    }
}

fn settings_key_with_sep(key: &str) -> String {
    if key.ends_with('\\') || key.ends_with('/') {
        key.to_string()
    } else {
        format!("{key}{}", std::path::MAIN_SEPARATOR)
    }
}

fn normalize_path(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    Some(out)
}

fn unique_suffix() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{nanos:x}{:x}", std::process::id())
}

fn is_reparse_point(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        fs::symlink_metadata(path)
            .map(|m| m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
            .unwrap_or(false)
    }
    #[cfg(not(windows))]
    {
        fs::symlink_metadata(path)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false)
    }
}

/// Replaces characters invalid in a file name (the Windows invalid set, matching Path
/// .GetInvalidFileNameChars) with '_'. Empty input yields "Unknown".
pub fn sanitize_for_file_system(name: &str) -> String {
    if name.is_empty() {
        return "Unknown".to_string();
    }
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        let invalid = matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
            || (c as u32) < 32;
        out.push(if invalid { '_' } else { c });
    }
    out
}

/// Validation for a technician-mode machine folder name, preventing path escape.
pub fn is_valid_machine_name(machine: &str) -> bool {
    if machine.trim().is_empty() {
        return false;
    }
    if machine.trim() == "." || machine.trim() == ".." {
        return false;
    }
    let p = Path::new(machine);
    if p.is_absolute() || p.has_root() || machine.contains('/') || machine.contains('\\') {
        return false;
    }
    if sanitize_for_file_system(machine) != machine {
        return false;
    }
    if machine.ends_with('.') || machine.ends_with(' ') {
        return false;
    }
    let base = machine.split('.').next().unwrap_or(machine);
    !RESERVED_DEVICE_NAMES
        .iter()
        .any(|r| r.eq_ignore_ascii_case(base))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_paths(portable: bool) -> (tempfile::TempDir, AppPaths) {
        let dir = tempfile::tempdir().unwrap();
        let exe_dir = dir.path().join("exe");
        let appdata = dir.path().join("appdata");
        fs::create_dir_all(&exe_dir).unwrap();
        fs::create_dir_all(&appdata).unwrap();
        let args = if portable {
            vec!["tmp".to_string(), "--portable".to_string()]
        } else {
            vec!["tmp".to_string()]
        };
        let paths = AppPaths::initialize(&args, exe_dir, appdata);
        (dir, paths)
    }

    #[test]
    fn normal_mode_uses_appdata() {
        let (_dir, paths) = temp_paths(false);
        assert!(!paths.is_portable());
        assert!(paths.settings_directory().ends_with("TaskManagerPlus"));
        assert_eq!(
            paths.get_path(&["Rules", "built-in-pack.json"]),
            paths.settings_directory().join("Rules").join("built-in-pack.json")
        );
    }

    #[test]
    fn portable_mode_uses_settings_next_to_exe() {
        let (dir, paths) = temp_paths(true);
        assert!(paths.is_portable());
        assert_eq!(paths.settings_directory(), dir.path().join("exe").join("Settings"));
    }

    #[test]
    fn portable_marker_file_selects_portable_mode() {
        let dir = tempfile::tempdir().unwrap();
        let exe_dir = dir.path().join("exe");
        fs::create_dir_all(&exe_dir).unwrap();
        fs::write(exe_dir.join("portable.marker"), "").unwrap();
        let paths = AppPaths::initialize(&[], exe_dir.clone(), dir.path().join("appdata"));
        assert!(paths.is_portable());
        assert_eq!(paths.settings_directory(), exe_dir.join("Settings"));
    }

    #[test]
    fn technician_mode_register_and_reload() {
        let (dir, mut paths) = temp_paths(true);
        paths.register_current_machine("PC-ONE").unwrap();
        // Like the C# implementation, switching does not hot-swap the running session's paths.
        assert_eq!(paths.settings_directory(), dir.path().join("exe").join("Settings"));
        assert_eq!(paths.list_machines(), vec!["PC-ONE".to_string()]);

        // Next launch reads the persisted selection
        let reloaded = AppPaths::initialize(
            &["--portable".to_string()],
            dir.path().join("exe"),
            dir.path().join("appdata"),
        );
        assert_eq!(reloaded.selected_machine(), Some("PC-ONE"));
        assert_eq!(reloaded.list_machines(), vec!["PC-ONE".to_string()]);
        assert!(reloaded
            .settings_directory()
            .ends_with(Path::new("Machines").join("PC-ONE")));
    }

    #[test]
    fn invalid_machine_names_are_rejected() {
        for bad in [
            "",
            " ",
            ".",
            "..",
            "C:",
            "C:\\temp",
            "/tmp",
            "a/b",
            "a\\b",
            "trailing.",
            "trailing ",
            "CON",
            "nul",
            "com1",
            "LPT9.txt",
            "bad:name",
        ] {
            assert!(!is_valid_machine_name(bad), "expected invalid: {bad:?}");
        }
        for good in ["PC-ONE", "desktop_123", "My PC", "host.example.com"] {
            assert!(is_valid_machine_name(good), "expected valid: {good:?}");
        }
    }

    #[test]
    fn corrupt_technician_state_falls_back_to_flat_folder() {
        let (dir, _paths) = temp_paths(true);
        let state = dir.path().join("exe").join("Settings").join("technician-mode.json");
        fs::create_dir_all(state.parent().unwrap()).unwrap();
        fs::write(&state, r#"{"SelectedMachine":"../escape"}"#).unwrap();
        let reloaded = AppPaths::initialize(
            &["--portable".to_string()],
            dir.path().join("exe"),
            dir.path().join("appdata"),
        );
        assert_eq!(reloaded.selected_machine(), None);
        assert_eq!(
            reloaded.settings_directory(),
            dir.path().join("exe").join("Settings")
        );
    }

    #[test]
    fn atomic_write_creates_and_replaces() {
        let (_dir, paths) = temp_paths(false);
        let target = paths.get_path(&["nested", "theme.json"]);
        paths.write_all_text_atomic(&target, "one").unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "one");
        paths.write_all_text_atomic(&target, "two").unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "two");
        // no leftover tmp files
        let leftovers: Vec<_> = fs::read_dir(target.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
    }

    #[test]
    fn sanitize_replaces_invalid_characters() {
        assert_eq!(sanitize_for_file_system("A:B/C*D?"), "A_B_C_D_");
        assert_eq!(sanitize_for_file_system(""), "Unknown");
        assert_eq!(sanitize_for_file_system("PC-1"), "PC-1");
    }

    #[test]
    fn normal_write_outside_settings_is_not_redirected() {
        let dir = tempfile::tempdir().unwrap();
        let (_d, paths) = temp_paths(false);
        assert!(paths.find_redirected_output(&dir.path().join("x.txt")).is_none());
    }
}
