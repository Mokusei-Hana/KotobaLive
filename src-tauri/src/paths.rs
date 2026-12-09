use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::error::AppResult;

pub const PORTABLE_MARKERS: [&str; 2] = ["portable", "portable.txt"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PortableMarkerProbe {
    /// No portable marker file exists next to the executable.
    NotPresent,
    /// A portable marker file exists; portable mode is requested.
    Present,
    /// Probing the marker failed with a non-NotFound I/O error (e.g. permission denied).
    ProbeError { marker: &'static str, error: String },
}

#[derive(Debug, Clone)]
pub enum PortableStartupProbe {
    /// Standard installed mode (no portable marker detected).
    Installed,
    /// Portable mode confirmed: all portable directories (including `webview2`) exist and are writable.
    PortableReady(Box<AppPaths>),
    /// Portable mode was requested or could not be probed, and cannot be used safely.
    PortableUnavailable { target_dir: PathBuf, reason: String },
}

#[derive(Debug, Clone)]
pub struct AppPaths {
    pub data_dir: PathBuf,
    pub is_portable: bool,
    pub webview2_dir: Option<PathBuf>,
    pub config_file: PathBuf,
    pub db_file: PathBuf,
    pub dict_db_file: PathBuf,
    pub models_dir: PathBuf,
    pub audio_cache_dir: PathBuf,
    pub vocab_audio_dir: PathBuf,
    pub logs_dir: PathBuf,
}

/// Probes whether an executable directory contains a portable mode marker file
/// (`portable` or `portable.txt`), distinguishing missing markers from I/O or permission errors.
pub fn probe_portable_marker(exe_dir: &Path) -> PortableMarkerProbe {
    let mut first_error: Option<(&'static str, String)> = None;
    for marker in PORTABLE_MARKERS {
        match fs::metadata(exe_dir.join(marker)) {
            Ok(meta) if meta.is_file() => return PortableMarkerProbe::Present,
            Ok(_) => {}
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => {
                if first_error.is_none() {
                    first_error = Some((marker, err.to_string()));
                }
            }
        }
    }
    match first_error {
        Some((marker, error)) => PortableMarkerProbe::ProbeError { marker, error },
        None => PortableMarkerProbe::NotPresent,
    }
}

/// Checks whether an executable directory contains a portable mode marker file
/// (`portable` or `portable.txt`).
pub fn has_portable_marker(exe_dir: &Path) -> bool {
    matches!(probe_portable_marker(exe_dir), PortableMarkerProbe::Present)
}

fn verify_dir_writable(dir: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    let probe_path = dir.join(format!(".kotobalive-write-probe-{}", std::process::id()));
    let file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&probe_path)?;
    drop(file);
    let _ = fs::remove_file(&probe_path);
    Ok(())
}

/// Performs pre-startup portable mode detection and writability verification relative to `exe_path`
/// before Tauri initializes windows or WebView2.
pub fn probe_portable_startup_from_exe(exe_path: &Path) -> PortableStartupProbe {
    let Some(exe_dir) = exe_path.parent() else {
        return PortableStartupProbe::Installed;
    };

    match probe_portable_marker(exe_dir) {
        PortableMarkerProbe::NotPresent => PortableStartupProbe::Installed,
        PortableMarkerProbe::ProbeError { marker, error } => {
            PortableStartupProbe::PortableUnavailable {
                target_dir: exe_dir.join(marker),
                reason: error,
            }
        }
        PortableMarkerProbe::Present => {
            let data_dir = exe_dir.join("data");
            let paths = match AppPaths::from_data_dir_with_mode(data_dir.clone(), true) {
                Ok(p) => p,
                Err(err) => {
                    return PortableStartupProbe::PortableUnavailable {
                        target_dir: data_dir,
                        reason: err.to_string(),
                    };
                }
            };
            if let Err(err) = verify_dir_writable(&paths.data_dir) {
                return PortableStartupProbe::PortableUnavailable {
                    target_dir: paths.data_dir,
                    reason: err.to_string(),
                };
            }
            if let Some(ref webview2_dir) = paths.webview2_dir {
                if let Err(err) = verify_dir_writable(webview2_dir) {
                    return PortableStartupProbe::PortableUnavailable {
                        target_dir: webview2_dir.clone(),
                        reason: err.to_string(),
                    };
                }
            }
            PortableStartupProbe::PortableReady(Box::new(paths))
        }
    }
}

/// Performs pre-startup portable mode detection and writability verification relative to
/// `std::env::current_exe()`.
pub fn probe_portable_startup() -> PortableStartupProbe {
    match std::env::current_exe() {
        Ok(exe_path) => probe_portable_startup_from_exe(&exe_path),
        Err(_) => PortableStartupProbe::Installed,
    }
}

/// Resolves the portable data root (`<exe_dir>/data`) from an executable path
/// when a portable marker file exists alongside the executable.
pub fn detect_portable_data_dir_from_exe(exe_path: &Path) -> Option<PathBuf> {
    let exe_dir = exe_path.parent()?;
    if has_portable_marker(exe_dir) {
        Some(exe_dir.join("data"))
    } else {
        None
    }
}

/// Detects portable mode relative to `std::env::current_exe()`.
pub fn detect_portable_data_dir() -> Option<PathBuf> {
    let exe_path = std::env::current_exe().ok()?;
    detect_portable_data_dir_from_exe(&exe_path)
}

/// Resolves the active application data directory and portable flag given an
/// optional executable path and the platform default data directory.
pub fn resolve_data_dir(exe_path: Option<&Path>, default_data_dir: PathBuf) -> (PathBuf, bool) {
    if let Some(portable_dir) = exe_path.and_then(detect_portable_data_dir_from_exe) {
        (portable_dir, true)
    } else {
        (default_data_dir, false)
    }
}

impl AppPaths {
    pub fn from_data_dir(data_dir: PathBuf) -> AppResult<Self> {
        Self::from_data_dir_with_mode(data_dir, false)
    }

    pub fn from_data_dir_with_mode(data_dir: PathBuf, is_portable: bool) -> AppResult<Self> {
        let webview2_dir = is_portable.then(|| data_dir.join("webview2"));
        let paths = Self {
            config_file: data_dir.join("config.json"),
            db_file: data_dir.join("app.db"),
            dict_db_file: data_dir.join("dictionaries.db"),
            models_dir: data_dir.join("models"),
            audio_cache_dir: data_dir.join("audio_cache"),
            vocab_audio_dir: data_dir.join("vocab_audio"),
            logs_dir: data_dir.join("logs"),
            webview2_dir,
            is_portable,
            data_dir,
        };
        paths.ensure_dirs()?;
        Ok(paths)
    }

    pub fn resolve_for_exe(exe_path: Option<&Path>, default_data_dir: PathBuf) -> AppResult<Self> {
        let (data_dir, is_portable) = resolve_data_dir(exe_path, default_data_dir);
        Self::from_data_dir_with_mode(data_dir, is_portable)
    }

    pub fn ensure_dirs(&self) -> AppResult<()> {
        for dir in [
            &self.data_dir,
            &self.models_dir,
            &self.audio_cache_dir,
            &self.vocab_audio_dir,
            &self.logs_dir,
        ] {
            fs::create_dir_all(dir)?;
        }
        if let Some(webview2_dir) = &self.webview2_dir {
            fs::create_dir_all(webview2_dir)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn installed_mode_uses_default_data_dir_when_no_marker() {
        let exe_root = tempdir().expect("create exe temp dir");
        let default_root = tempdir().expect("create default data temp dir");
        let fake_exe = exe_root.path().join("KotobaLive.exe");

        let paths = AppPaths::resolve_for_exe(Some(&fake_exe), default_root.path().to_path_buf())
            .expect("resolve installed paths");

        assert!(!paths.is_portable);
        assert_eq!(paths.data_dir, default_root.path());
        assert!(paths.webview2_dir.is_none());
        assert_eq!(paths.config_file, default_root.path().join("config.json"));
        assert_eq!(paths.db_file, default_root.path().join("app.db"));
        assert_eq!(
            paths.dict_db_file,
            default_root.path().join("dictionaries.db")
        );
        assert!(paths.models_dir.is_dir());
        assert!(paths.audio_cache_dir.is_dir());
        assert!(paths.vocab_audio_dir.is_dir());
        assert!(paths.logs_dir.is_dir());
        assert!(!exe_root.path().join("data").exists());
    }

    #[test]
    fn portable_marker_redirects_all_data_and_webview2_to_exe_data_dir() {
        for marker in PORTABLE_MARKERS {
            let exe_root = tempdir().expect("create exe temp dir");
            let default_root = tempdir().expect("create default data temp dir");
            let fake_exe = exe_root.path().join("KotobaLive.exe");
            fs::write(exe_root.path().join(marker), b"").expect("create portable marker");

            let paths =
                AppPaths::resolve_for_exe(Some(&fake_exe), default_root.path().to_path_buf())
                    .expect("resolve portable paths");

            let expected_data = exe_root.path().join("data");
            assert!(paths.is_portable, "expected portable mode for {marker}");
            assert_eq!(paths.data_dir, expected_data);
            assert_eq!(paths.config_file, expected_data.join("config.json"));
            assert_eq!(paths.db_file, expected_data.join("app.db"));
            assert_eq!(paths.dict_db_file, expected_data.join("dictionaries.db"));
            assert_eq!(paths.models_dir, expected_data.join("models"));
            assert_eq!(paths.audio_cache_dir, expected_data.join("audio_cache"));
            assert_eq!(paths.vocab_audio_dir, expected_data.join("vocab_audio"));
            assert_eq!(paths.logs_dir, expected_data.join("logs"));
            assert_eq!(paths.webview2_dir, Some(expected_data.join("webview2")));
            assert!(expected_data.join("webview2").is_dir());
            assert!(expected_data.join("models").is_dir());
            assert!(expected_data.join("audio_cache").is_dir());
        }
    }

    #[test]
    fn directory_named_portable_does_not_trigger_portable_mode() {
        let exe_root = tempdir().expect("create exe temp dir");
        let default_root = tempdir().expect("create default data temp dir");
        let fake_exe = exe_root.path().join("KotobaLive.exe");
        fs::create_dir(exe_root.path().join("portable")).expect("create portable dir");

        let (resolved, is_portable) =
            resolve_data_dir(Some(&fake_exe), default_root.path().to_path_buf());
        assert!(!is_portable);
        assert_eq!(resolved, default_root.path());
    }

    #[test]
    fn startup_probe_verifies_writable_portable_dir_and_leaves_no_probe_file() {
        let exe_root = tempdir().expect("create exe temp dir");
        let fake_exe = exe_root.path().join("KotobaLive.exe");
        fs::write(exe_root.path().join("portable.txt"), b"").expect("create portable marker");

        match probe_portable_startup_from_exe(&fake_exe) {
            PortableStartupProbe::PortableReady(paths) => {
                assert!(paths.is_portable);
                assert_eq!(paths.data_dir, exe_root.path().join("data"));
                let wv2 = paths.webview2_dir.expect("webview2 dir");
                assert!(wv2.is_dir());
                let probe_name = format!(".kotobalive-write-probe-{}", std::process::id());
                assert!(!paths.data_dir.join(&probe_name).exists());
                assert!(!wv2.join(&probe_name).exists());
            }
            other => panic!("expected PortableReady, got {other:?}"),
        }
    }

    #[test]
    fn startup_probe_reports_unavailable_when_portable_dir_cannot_be_created() {
        let exe_root = tempdir().expect("create exe temp dir");
        let fake_exe = exe_root.path().join("KotobaLive.exe");
        fs::write(exe_root.path().join("portable"), b"").expect("create portable marker");
        // Occupy `data` with a regular file so portable directory creation fails cleanly.
        fs::write(exe_root.path().join("data"), b"blocked").expect("create blocking file");

        match probe_portable_startup_from_exe(&fake_exe) {
            PortableStartupProbe::PortableUnavailable { target_dir, reason } => {
                assert_eq!(target_dir, exe_root.path().join("data"));
                assert!(!reason.is_empty());
            }
            other => panic!("expected PortableUnavailable, got {other:?}"),
        }
    }
}
