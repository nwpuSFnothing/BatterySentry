//! User settings for the current version. Device packs are managed separately.

use battery_ipc::WindowSize;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};
use windows_sys::Win32::Storage::FileSystem::{
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
};

pub const INTERVALS: [u32; 6] = [30, 60, 120, 300, 600, 1800];
const FILE_NAME: &str = "settings.toml";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    #[serde(rename = "refresh_interval_seconds")]
    pub interval: u32,
    pub show_tray_icon: bool,
    pub window_size: Option<WindowSize>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            interval: 60,
            show_tray_icon: true,
            window_size: None,
        }
    }
}

fn path() -> io::Result<PathBuf> {
    let base =
        std::env::var_os("LOCALAPPDATA").ok_or_else(|| io::Error::other("LOCALAPPDATA not set"))?;
    Ok(PathBuf::from(base).join("BatterySentry").join(FILE_NAME))
}

impl Config {
    fn validate(self) -> io::Result<Self> {
        if !INTERVALS.contains(&self.interval) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unsupported refresh_interval_seconds",
            ));
        }
        if self.window_size.is_some_and(|size| !size.valid()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "window_size is outside the supported client dimensions",
            ));
        }
        Ok(self)
    }

    pub fn load() -> io::Result<Self> {
        Self::load_from(&path()?)
    }

    fn load_from(file: &Path) -> io::Result<Self> {
        let text = match fs::read_to_string(file) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => {
                return Err(io::Error::new(
                    e.kind(),
                    format!("Read {}: {e}", file.display()),
                ));
            }
        };
        Self::parse(&text)
            .map_err(|e| io::Error::new(e.kind(), format!("Invalid {}: {e}", file.display())))
    }

    fn parse(text: &str) -> io::Result<Self> {
        let config: Self = toml::from_str(text.trim_start_matches('\u{feff}'))
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        config.validate()
    }

    /// Commit only after the candidate has been validated and persisted successfully.
    pub fn save_if_changed(self, saved: &mut Self) -> io::Result<()> {
        self.persist_with(saved, |candidate| candidate.save_to(&path()?))
    }

    fn persist_with(
        self,
        saved: &mut Self,
        write: impl FnOnce(Self) -> io::Result<()>,
    ) -> io::Result<()> {
        if self != *saved {
            write(self.validate()?)?;
            *saved = self;
        }
        Ok(())
    }

    fn save_to(self, target: &Path) -> io::Result<()> {
        let dir = target
            .parent()
            .ok_or_else(|| io::Error::other("settings path has no parent"))?;
        let text = toml::to_string_pretty(&self).map_err(io::Error::other)?;
        // A host running on defaults must not overwrite a damaged TOML file
        // when egui automatically submits a resize. Recheck on each actual save.
        Self::load_from(target)?;
        fs::create_dir_all(dir)?;
        let (temp, mut file) = StagedSettings::open(dir)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        temp.replace(target)
    }
}

struct StagedSettings(PathBuf);

impl StagedSettings {
    fn open(dir: &Path) -> io::Result<(Self, fs::File)> {
        static NEXT_FILE: AtomicUsize = AtomicUsize::new(0);
        let pid = std::process::id();
        for _ in 0..16 {
            let index = NEXT_FILE.fetch_add(1, Ordering::Relaxed);
            let path = dir.join(format!(".{FILE_NAME}.{pid}.{index}.tmp"));
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(file) => return Ok((Self(path), file)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not allocate a temporary settings file",
        ))
    }

    fn replace(&self, target: &Path) -> io::Result<()> {
        fn wide_path(path: &Path) -> Vec<u16> {
            path.as_os_str().encode_wide().chain(Some(0)).collect()
        }
        let from = wide_path(&self.0);
        let to = wide_path(target);
        // SAFETY: both paths are NUL-terminated OS strings and remain live through the call.
        if unsafe {
            MoveFileExW(
                from.as_ptr(),
                to.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        } == 0
        {
            return Err(crate::win::error("Save settings"));
        }
        Ok(())
    }
}

impl Drop for StagedSettings {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{os::windows::fs::OpenOptionsExt, time::SystemTime};
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

    struct SettingsDir(PathBuf);

    impl SettingsDir {
        fn new() -> io::Result<Self> {
            let stamp = SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .expect("test clock is after the Unix epoch")
                .as_nanos();
            let path = std::env::temp_dir()
                .join(format!("BatterySentry-设置-{}-{stamp}", std::process::id()));
            fs::create_dir(&path)?;
            Ok(Self(path))
        }

        fn file(&self) -> PathBuf {
            self.0.join(FILE_NAME)
        }
    }

    impl Drop for SettingsDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const CHANGED: Config = Config {
        interval: 120,
        show_tray_icon: false,
        window_size: Some(WindowSize {
            width: 528,
            height: 395,
        }),
    };

    #[test]
    fn reads_only_current_toml_and_round_trips_settings() -> io::Result<()> {
        let dir = SettingsDir::new()?;
        let legacy = dir.0.join("settings.ini");
        let legacy_value = "interval=1800\nshow_tray_icon=0\negui_size=620x500\n";
        fs::write(&legacy, legacy_value)?;
        let file = dir.file();
        let mut saved = Config::load_from(&file)?;
        assert_eq!(saved, Config::default());
        assert!(!file.exists());
        CHANGED.persist_with(&mut saved, |candidate| candidate.save_to(&file))?;
        assert_eq!(Config::load_from(&file)?, CHANGED);
        assert_eq!(saved, CHANGED);
        assert_eq!(fs::read_to_string(legacy)?, legacy_value);

        let replacement = Config {
            window_size: None,
            ..CHANGED
        };
        replacement.persist_with(&mut saved, |candidate| candidate.save_to(&file))?;
        assert_eq!(Config::load_from(&file)?, replacement);
        assert_eq!(
            fs::read_dir(&dir.0)?.count(),
            2,
            "no temporary file should remain after atomic replacement"
        );
        Ok(())
    }

    #[test]
    fn missing_fields_use_defaults_and_invalid_values_are_rejected() -> io::Result<()> {
        assert_eq!(Config::parse("")?, Config::default());
        assert_eq!(
            Config::parse("\u{feff}show_tray_icon = false\r\n")?,
            Config {
                show_tray_icon: false,
                ..Config::default()
            }
        );
        for n in INTERVALS {
            assert_eq!(
                Config::parse(&format!("refresh_interval_seconds = {n}"))?.interval,
                n
            );
        }
        for text in [
            "refresh_interval_seconds = 0",
            "refresh_interval_seconds = -1",
            "refresh_interval_seconds = '60'",
            "show_tray_icon = 0",
            "[window_size]\nwidth = 359\nheight = 400",
            "[window_size]\nwidth = 500\nheight = 4097",
            "[window_size]\nwidth = 500",
            "[window_size",
        ] {
            let error = Config::parse(text).expect_err("invalid settings must not be accepted");
            assert_eq!(error.kind(), io::ErrorKind::InvalidData, "input: {text}");
        }
        Ok(())
    }

    #[test]
    fn malformed_toml_is_not_overwritten_by_saving_defaults() -> io::Result<()> {
        let dir = SettingsDir::new()?;
        let file = dir.file();
        let broken = "[window_size\n";
        fs::write(&file, broken)?;
        assert_eq!(
            Config::load_from(&file)
                .expect_err("file is malformed")
                .kind(),
            io::ErrorKind::InvalidData
        );
        let mut saved = Config::default();
        assert!(
            CHANGED
                .persist_with(&mut saved, |candidate| candidate.save_to(&file))
                .is_err()
        );
        assert_eq!(saved, Config::default());
        assert_eq!(fs::read_to_string(file)?, broken);
        Ok(())
    }

    #[test]
    fn blocked_replacement_leaves_disk_and_memory_unchanged_and_can_retry() -> io::Result<()> {
        let dir = SettingsDir::new()?;
        let file = dir.file();
        let mut saved = Config::default();
        saved.save_to(&file)?;
        // Permit preflight reads but intentionally deny the delete access used by replacement.
        let share = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&file)?;
        assert!(
            CHANGED
                .persist_with(&mut saved, |candidate| candidate.save_to(&file))
                .is_err()
        );
        assert_eq!(saved, Config::default());
        assert_eq!(Config::load_from(&file)?, saved);
        assert_eq!(
            fs::read_dir(&dir.0)?.count(),
            1,
            "failed replacement cleans up its own temporary file"
        );
        drop(share);
        CHANGED.persist_with(&mut saved, |candidate| candidate.save_to(&file))?;
        assert_eq!(Config::load_from(&file)?, CHANGED);
        CHANGED.persist_with(&mut saved, |_| {
            panic!("unchanged settings must not be written")
        })?;
        Ok(())
    }
}
