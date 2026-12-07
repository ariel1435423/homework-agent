//! Keyboard media keys and the operating system's "now playing" widget
//! (Windows media overlay, macOS Now Playing). A no-op elsewhere.
//!
//! This is what lets play/pause work from the keyboard while a game or another
//! program has the focus.

use std::sync::mpsc::{self, Receiver};

use crate::backend::PlayerState;

// Only Windows and macOS deliver these.
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
pub enum MediaKey {
    Toggle,
    Play,
    Pause,
    Next,
    Previous,
    Stop,
    Seek(f64),
}

pub struct Media {
    #[cfg(any(windows, target_os = "macos"))]
    controls: Option<souvlaki::MediaControls>,
    keys: Receiver<MediaKey>,
    /// What the OS was last told: (video, playing).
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
                dbus_name: "mabat",
                display_name: "Mabat",
                hwnd,
            })
            .ok()
        };
        let controls = controls.and_then(|mut controls| {
            let attached = controls.attach(move |event| {
                let key = match event {
                    MediaControlEvent::Toggle => MediaKey::Toggle,
                    MediaControlEvent::Play => MediaKey::Play,
                    MediaControlEvent::Pause => MediaKey::Pause,
                    MediaControlEvent::Stop => MediaKey::Stop,
                    MediaControlEvent::Next => MediaKey::Next,
                    MediaControlEvent::Previous => MediaKey::Previous,
                    MediaControlEvent::SetPosition(p) => MediaKey::Seek(p.0.as_secs_f64()),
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
    pub fn update(&mut self, state: &PlayerState) {
        // The title is part of the key: a pasted link gets its real title late.
        let id = state
            .video
            .as_ref()
            .map(|v| format!("{}\n{}", v.key(), v.title))
            .unwrap_or_default();
        let now = (id, state.playing);
        if now == self.shown {
            return;
        }
        #[cfg(any(windows, target_os = "macos"))]
        if let Some(controls) = &mut self.controls {
            use souvlaki::{MediaMetadata, MediaPlayback, MediaPosition};
            use std::time::Duration;

            if now.0 != self.shown.0 {
                let _ = match &state.video {
                    Some(video) => {
                        let cover = video.thumbnail();
                        controls.set_metadata(MediaMetadata {
                            title: Some(&video.title),
                            artist: Some(&video.channel),
                            album: None,
                            cover_url: cover.as_deref(),
                            duration: (state.duration > 0.0).then(|| Duration::from_secs_f64(state.duration)),
                        })
                    }
                    None => controls.set_metadata(MediaMetadata::default()),
                };
            }
            let progress = Some(MediaPosition(Duration::from_secs_f64(state.position_now().max(0.0))));
            let _ = controls.set_playback(match (&state.video, state.playing) {
                (None, _) => MediaPlayback::Stopped,
                (Some(_), true) => MediaPlayback::Playing { progress },
                (Some(_), false) => MediaPlayback::Paused { progress },
            });
        }
        self.shown = now;
    }
}
