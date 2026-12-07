//! Where things live on disk, and the user's saved settings.

use std::{fs, path::PathBuf};

use serde::{Deserialize, Serialize};

pub const APP_NAME: &str = "Mabat";

#[derive(Clone, Debug)]
pub struct Paths {
    pub config_dir: PathBuf,
}

impl Paths {
    pub fn new() -> Self {
        let config_dir = dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(APP_NAME);
        let _ = fs::create_dir_all(&config_dir);
        Self { config_dir }
    }

    pub fn settings_file(&self) -> PathBuf {
        self.config_dir.join("settings.json")
    }

    /// Followed channels, saved videos and watch history.
    pub fn library_file(&self) -> PathBuf {
        self.config_dir.join("library.json")
    }

    /// The helper script handed to the player.
    pub fn skip_script(&self) -> PathBuf {
        self.config_dir.join(format!("{}.lua", crate::sponsor::SCRIPT_NAME))
    }

    pub fn log_file(&self) -> PathBuf {
        self.config_dir.join("mabat.log")
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// 0..=100
    pub volume: u8,
    /// Tallest video to ask for, in lines (360, 480, 720, 1080, 1440, 2160).
    pub quality: u32,
    /// Prefer H.264, which every graphics card decodes in hardware.
    pub efficient: bool,
    /// Cheaper scaling and no extra processing in the player.
    pub low_power: bool,
    /// Sound only: no video is downloaded and no window opens.
    pub audio_only: bool,
    pub fullscreen: bool,
    /// Which screen the player opens on; `None` picks the second screen if there is one.
    pub screen: Option<u32>,
    /// Jump over sponsor segments inside videos (SponsorBlock).
    pub skip_sponsors: bool,
    /// Unix time of the last time the video engine (yt-dlp) was updated.
    pub engine_updated: i64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            volume: 80,
            quality: 1080,
            efficient: true,
            low_power: true,
            audio_only: false,
            fullscreen: true,
            screen: None,
            skip_sponsors: true,
            engine_updated: 0,
        }
    }
}

impl Settings {
    pub fn load(paths: &Paths) -> Self {
        fs::read_to_string(paths.settings_file())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, paths: &Paths) {
        match serde_json::to_string_pretty(self) {
            Ok(s) => {
                // Write to a temp file first so a crash can't leave a half-written file.
                let tmp = paths.settings_file().with_extension("json.tmp");
                if fs::write(&tmp, s).is_ok() {
                    let _ = fs::rename(&tmp, paths.settings_file());
                }
            }
            Err(e) => log::warn!("could not serialize settings: {e}"),
        }
    }
}

/// Minimal file logger. The app has no console on Windows, so the log file is the
/// only place a user can look when something fails.
pub struct FileLogger {
    file: std::sync::Mutex<Option<fs::File>>,
    echo: bool,
}

impl FileLogger {
    pub fn install(paths: &Paths) {
        let file = fs::File::create(paths.log_file()).ok();
        let logger = FileLogger {
            file: std::sync::Mutex::new(file),
            echo: std::env::var_os("MABAT_LOG_STDERR").is_some(),
        };
        if log::set_boxed_logger(Box::new(logger)).is_ok() {
            let level = match std::env::var("MABAT_LOG").as_deref() {
                Ok("debug") => log::LevelFilter::Debug,
                Ok("trace") => log::LevelFilter::Trace,
                _ => log::LevelFilter::Info,
            };
            log::set_max_level(level);
        }
    }
}

impl log::Log for FileLogger {
    fn enabled(&self, meta: &log::Metadata) -> bool {
        // Our own messages at the chosen level, dependencies only when they complain.
        meta.target().starts_with("mabat") || meta.level() <= log::Level::Warn
    }

    fn log(&self, record: &log::Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        use std::io::Write;
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let line = format!(
            "{:02}:{:02}:{:02} {:5} {} - {}\n",
            (secs / 3600) % 24,
            (secs / 60) % 60,
            secs % 60,
            record.level(),
            record.target(),
            record.args()
        );
        if self.echo {
            eprint!("{line}");
        }
        if let Ok(mut guard) = self.file.lock()
            && let Some(f) = guard.as_mut()
        {
            let _ = f.write_all(line.as_bytes());
        }
    }

    fn flush(&self) {}
}

/// Settings shared between the backend tasks; every change is written to disk.
pub struct SettingsStore {
    paths: Paths,
    inner: std::sync::Mutex<Settings>,
}

impl SettingsStore {
    pub fn new(paths: Paths, settings: Settings) -> Self {
        Self {
            paths,
            inner: std::sync::Mutex::new(settings),
        }
    }

    pub fn get(&self) -> Settings {
        self.inner.lock().map(|s| s.clone()).unwrap_or_default()
    }

    pub fn update(&self, change: impl FnOnce(&mut Settings)) {
        if let Ok(mut s) = self.inner.lock() {
            let before = s.clone();
            change(&mut s);
            if *s != before {
                s.save(&self.paths);
            }
        }
    }
}
