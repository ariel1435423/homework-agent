//! Keyboard media keys and the operating system's "now playing" widget
//! (Windows media overlay, macOS Now Playing). A no-op elsewhere.

use std::sync::mpsc::{self, Receiver};

use crate::backend::PlaybackState;

// Only Windows and macOS deliver these.
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
pub enum MediaKey {
    Toggle,
    Play,
    Pause,
    Next,
    Previous,
    Seek(u32),
}

pub struct Media {
    #[cfg(any(windows, target_os = "macos"))]
    controls: Option<souvlaki::MediaControls>,
    keys: Receiver<MediaKey>,
    /// What the OS was last told: (track id, playing).
    shown: (String, bool),
}

impl Media {
    #[cfg(any(windows, target_os = "macos"))]
    pub fn new(cc: &eframe::CreationContext<'_>, ctx: eframe::egui::Context) -> Self {
        use souvlaki::{MediaControlEvent, MediaControls, PlatformConfig};

        let (tx, keys) = mpsc::channel();
        #[cfg(windows)]
        let hwnd = {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            match cc.window_handle().map(|h| h.as_raw()) {
                Ok(RawWindowHandle::Win32(h)) => Some(h.hwnd.get() as *mut std::ffi::c_void),
                _ => None,
            }
        };
        #[cfg(not(windows))]
        let hwnd = {
            let _ = cc;
            None
        };
        // Windows cannot attach without a window handle.
        let controls = if cfg!(windows) && hwnd.is_none() {
            None
        } else {
            MediaControls::new(PlatformConfig {
                dbus_name: "tzlil",
                display_name: "Tzlil",
                hwnd,
            })
            .ok()
        };
        let controls = controls.and_then(|mut controls| {
            let attached = controls.attach(move |event| {
                let key = match event {
                    MediaControlEvent::Toggle => MediaKey::Toggle,
                    MediaControlEvent::Play => MediaKey::Play,
                    MediaControlEvent::Pause | MediaControlEvent::Stop => MediaKey::Pause,
                    MediaControlEvent::Next => MediaKey::Next,
                    MediaControlEvent::Previous => MediaKey::Previous,
                    MediaControlEvent::SetPosition(p) => MediaKey::Seek(p.0.as_millis() as u32),
                    _ => return,
                };
                let _ = tx.send(key);
                ctx.request_repaint();
            });
            match attached {
                Ok(()) => Some(controls),
                Err(e) => {
                    log::warn!("media keys unavailable: {e:?}");
                    None
                }
            }
        });
        Self {
            controls,
            keys,
            shown: (String::new(), false),
        }
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    pub fn new(_cc: &eframe::CreationContext<'_>, _ctx: eframe::egui::Context) -> Self {
        let (_, keys) = mpsc::channel();
        Self {
            keys,
            shown: (String::new(), false),
        }
    }

    /// Media keys pressed since the last call.
    pub fn poll(&mut self) -> Vec<MediaKey> {
        self.keys.try_iter().collect()
    }

    /// Tell the OS what is playing.
    pub fn update(&mut self, state: &PlaybackState) {
        let id = state.track.as_ref().map(|t| t.id.clone()).unwrap_or_default();
        let now = (id, state.playing);
        if now == self.shown {
            return;
        }
        #[cfg(any(windows, target_os = "macos"))]
        if let Some(controls) = &mut self.controls {
            use souvlaki::{MediaMetadata, MediaPlayback, MediaPosition};
            use std::time::Duration;

            if now.0 != self.shown.0 {
                let _ = match &state.track {
                    Some(track) => {
                        let artist = track.artist_line();
                        controls.set_metadata(MediaMetadata {
                            title: Some(&track.name),
                            artist: Some(&artist),
                            album: Some(&track.album),
                            cover_url: track.cover.as_deref(),
                            duration: (track.duration_ms > 0)
                                .then(|| Duration::from_millis(u64::from(track.duration_ms))),
                        })
                    }
                    None => controls.set_metadata(MediaMetadata::default()),
                };
            }
            let progress = Some(MediaPosition(Duration::from_millis(u64::from(state.position_now()))));
            let _ = controls.set_playback(match (&state.track, state.playing) {
                (None, _) => MediaPlayback::Stopped,
                (Some(_), true) => MediaPlayback::Playing { progress },
                (Some(_), false) => MediaPlayback::Paused { progress },
            });
        }
        self.shown = now;
    }
}
