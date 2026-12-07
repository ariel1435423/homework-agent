//! Where things live on disk, and the user's saved settings.

use std::{fs, path::PathBuf};

use serde::{Deserialize, Serialize};

pub const APP_NAME: &str = "Tzlil";

/// The redirect URI the user registers on their own Spotify app.
pub const WEB_REDIRECT_URI: &str = "http://127.0.0.1:8898/callback";
/// Redirect URI of the playback (librespot) login. Any 127.0.0.1 port with `/login` works.
pub const STREAM_REDIRECT_URI: &str = "http://127.0.0.1:5588/login";

pub const WEB_SCOPES: &[&str] = &[
    "user-read-private",
    "user-library-read",
    "user-library-modify",
    "playlist-read-private",
    "playlist-read-collaborative",
    "playlist-modify-private",
    "playlist-modify-public",
    "user-follow-read",
    "user-top-read",
    "user-read-recently-played",
];

#[derive(Clone, Debug)]
pub struct Paths {
    pub config_dir: PathBuf,
    pub cache_dir: PathBuf,
}

impl Paths {
    pub fn new() -> Self {
        let config_dir = dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(APP_NAME);
        let cache_dir = dirs::cache_dir()
            .unwrap_or_else(|| config_dir.clone())
            .join(APP_NAME)
            .join("cache");
        let _ = fs::create_dir_all(&config_dir);
        let _ = fs::create_dir_all(&cache_dir);
        Self {
            config_dir,
            cache_dir,
        }
    }

    pub fn settings_file(&self) -> PathBuf {
        self.config_dir.join("settings.json")
    }

    /// Holds librespot's reusable login (`credentials.json`).
    pub fn session_dir(&self) -> PathBuf {
        self.config_dir.join("session")
    }

    pub fn audio_cache_dir(&self) -> PathBuf {
        self.cache_dir.join("audio")
    }

    pub fn log_file(&self) -> PathBuf {
        self.config_dir.join("tzlil.log")
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// Client ID of the user's own app on developer.spotify.com.
    pub client_id: String,
    /// Web API refresh token for that app.
    pub refresh_token: String,
    /// 0..=100
    pub volume: u8,
    /// 96, 160 or 320 kbps.
    pub bitrate: u16,
    pub normalize: bool,
    /// Upper bound for the on-disk audio cache.
    pub cache_mb: u32,
    pub shuffle: bool,
    /// 0 = off, 1 = repeat all, 2 = repeat one.
    pub repeat: u8,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            client_id: String::new(),
            refresh_token: String::new(),
            volume: 70,
            bitrate: 320,
            normalize: false,
            cache_mb: 512,
            shuffle: false,
            repeat: 0,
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
            echo: std::env::var_os("TZLIL_LOG_STDERR").is_some(),
        };
        if log::set_boxed_logger(Box::new(logger)).is_ok() {
            let level = match std::env::var("TZLIL_LOG").as_deref() {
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
        meta.target().starts_with("tzlil")
            || meta.target().starts_with("librespot") && meta.level() <= log::Level::Info
            || meta.level() <= log::Level::Warn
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
