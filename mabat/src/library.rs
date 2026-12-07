//! Everything the user keeps: followed channels, saved videos and watch history.
//! It lives in one small JSON file on this computer; nothing is sent anywhere.

use std::{fs, path::PathBuf};

use serde::{Deserialize, Serialize};

use crate::model::{Channel, Video, now_unix};

const MAX_HISTORY: usize = 300;
/// Don't bother resuming this close to either end.
const RESUME_MARGIN: u32 = 20;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Watched {
    pub video: Video,
    /// Seconds into the video when it was last seen.
    pub position: u32,
    pub watched_at: i64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Library {
    pub channels: Vec<Channel>,
    pub saved: Vec<Video>,
    /// Newest first.
    pub history: Vec<Watched>,
    #[serde(skip)]
    file: PathBuf,
    #[serde(skip)]
    dirty: bool,
}

impl Library {
    pub fn load(file: PathBuf) -> Self {
        let mut library: Library = fs::read_to_string(&file)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        library.file = file;
        library
    }

    /// Write to disk if anything changed since the last save.
    pub fn save_if_changed(&mut self) {
        if !self.dirty {
            return;
        }
        self.dirty = false;
        match serde_json::to_string(self) {
            Ok(json) => {
                let tmp = self.file.with_extension("json.tmp");
                if fs::write(&tmp, json).is_ok() {
                    let _ = fs::rename(&tmp, &self.file);
                }
            }
            Err(e) => log::warn!("could not save the library: {e}"),
        }
    }

    pub fn follows(&self, channel_id: &str) -> bool {
        self.channels.iter().any(|c| c.id == channel_id)
    }

    /// Returns the new state.
    pub fn toggle_follow(&mut self, channel: &Channel) -> bool {
        self.dirty = true;
        if self.follows(&channel.id) {
            self.channels.retain(|c| c.id != channel.id);
            false
        } else {
            self.channels.push(channel.clone());
            self.channels.sort_by_key(|c| c.name.to_lowercase());
            true
        }
    }

    /// A followed channel turned out to be called something else.
    pub fn rename_channel(&mut self, id: &str, name: &str) {
        if let Some(channel) = self.channels.iter_mut().find(|c| c.id == id && c.name != name) {
            channel.name = name.to_string();
            self.channels.sort_by_key(|c| c.name.to_lowercase());
            self.dirty = true;
        }
    }

    pub fn is_saved(&self, video: &Video) -> bool {
        self.saved.iter().any(|v| v.key() == video.key())
    }

    /// Returns the new state.
    pub fn toggle_saved(&mut self, video: &Video) -> bool {
        self.dirty = true;
        if self.is_saved(video) {
            self.saved.retain(|v| v.key() != video.key());
            false
        } else {
            self.saved.insert(0, video.clone());
            true
        }
    }

    pub fn watched(&self, video: &Video) -> Option<&Watched> {
        self.history.iter().find(|w| w.video.key() == video.key())
    }

    /// Where to pick a video up again, if it was left in the middle.
    pub fn resume_point(&self, video: &Video) -> Option<u32> {
        if video.live {
            return None;
        }
        let watched = self.watched(video)?;
        let duration = watched.video.duration.max(video.duration);
        let in_the_middle = watched.position >= RESUME_MARGIN
            && (duration == 0 || watched.position + RESUME_MARGIN < duration);
        in_the_middle.then_some(watched.position)
    }

    /// Record that `video` is being watched and is now at `position` seconds.
    pub fn record(&mut self, video: &Video, position: u32) {
        match self.history.first_mut() {
            // The common case: another tick of the video already on top.
            Some(top) if top.video.key() == video.key() => {
                if top.position == position && top.video == *video {
                    return;
                }
                top.position = position;
                top.video = merge(&top.video, video);
                top.watched_at = now_unix();
            }
            _ => {
                let earlier = self.history.iter().position(|w| w.video.key() == video.key());
                let known = earlier.map(|i| self.history.remove(i).video);
                self.history.insert(
                    0,
                    Watched {
                        video: known.map(|k| merge(&k, video)).unwrap_or_else(|| video.clone()),
                        position,
                        watched_at: now_unix(),
                    },
                );
                self.history.truncate(MAX_HISTORY);
            }
        }
        self.dirty = true;
    }

    pub fn forget(&mut self, video: &Video) {
        self.history.retain(|w| w.video.key() != video.key());
        self.dirty = true;
    }

    pub fn clear_history(&mut self) {
        self.history.clear();
        self.dirty = true;
    }
}

/// Keep what we already knew when the newer copy has gaps (the player reports a
/// title and a length, but not the channel or the view count).
fn merge(known: &Video, newer: &Video) -> Video {
    let mut video = newer.clone();
    if video.title.is_empty() || video.title == video.url {
        video.title = known.title.clone();
    }
    if video.channel.is_empty() {
        video.channel = known.channel.clone();
    }
    if video.channel_id.is_empty() {
        video.channel_id = known.channel_id.clone();
    }
    if video.duration == 0 {
        video.duration = known.duration;
    }
    video.views = video.views.or(known.views);
    video.published = video.published.or(known.published);
    video
}

#[cfg(test)]
mod tests {
    use super::*;

    fn video(id: &str, duration: u32) -> Video {
        let mut v = Video::youtube(id);
        v.title = format!("Video {id}");
        v.duration = duration;
        v
    }

    #[test]
    fn history_moves_to_the_top_and_keeps_details() {
        let mut lib = Library::default();
        let mut a = video("aaaaaaaaaaa", 600);
        a.channel = "Chan".into();
        lib.record(&a, 10);
        lib.record(&video("bbbbbbbbbbb", 300), 5);
        // The player only knows the id and title of A when it comes round again.
        let mut bare = Video::youtube("aaaaaaaaaaa");
        bare.title = "Video aaaaaaaaaaa".into();
        lib.record(&bare, 120);
        assert_eq!(lib.history.len(), 2);
        assert_eq!(lib.history[0].video.id, "aaaaaaaaaaa");
        assert_eq!(lib.history[0].position, 120);
        assert_eq!(lib.history[0].video.channel, "Chan");
        assert_eq!(lib.history[0].video.duration, 600);
    }

    #[test]
    fn resumes_only_from_the_middle() {
        let mut lib = Library::default();
        let v = video("aaaaaaaaaaa", 600);
        lib.record(&v, 5);
        assert_eq!(lib.resume_point(&v), None);
        lib.record(&v, 300);
        assert_eq!(lib.resume_point(&v), Some(300));
        lib.record(&v, 595);
        assert_eq!(lib.resume_point(&v), None);
        assert_eq!(lib.resume_point(&video("ccccccccccc", 10)), None);
        // A live broadcast is always joined where it is now.
        let mut live = video("ddddddddddd", 0);
        live.live = true;
        lib.record(&live, 500);
        assert_eq!(lib.resume_point(&live), None);
    }

    #[test]
    fn follow_and_save_toggle() {
        let mut lib = Library::default();
        let channel = Channel { id: "UC1".into(), name: "beta".into() };
        assert!(lib.toggle_follow(&channel));
        assert!(lib.toggle_follow(&Channel { id: "UC2".into(), name: "Alpha".into() }));
        assert_eq!(lib.channels[0].name, "Alpha");
        assert!(!lib.toggle_follow(&channel));
        assert!(!lib.follows("UC1"));

        let v = video("aaaaaaaaaaa", 60);
        assert!(lib.toggle_saved(&v));
        assert!(lib.is_saved(&v));
        assert!(!lib.toggle_saved(&v));
    }

    #[test]
    fn survives_a_round_trip() {
        let dir = std::env::temp_dir().join(format!("mabat-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let file = dir.join("library.json");
        let mut lib = Library::load(file.clone());
        lib.record(&video("aaaaaaaaaaa", 600), 42);
        lib.save_if_changed();
        let again = Library::load(file);
        assert_eq!(again.history[0].position, 42);
        let _ = fs::remove_dir_all(dir);
    }
}
