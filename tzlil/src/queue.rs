//! The play queue: a context (playlist, album, ...) played in order or shuffled,
//! plus tracks the user explicitly queued, which play first.

use std::collections::VecDeque;

use crate::model::{Repeat, Track};

#[derive(Default)]
pub struct Queue {
    items: Vec<Track>,
    /// Indices into `items`, in play order.
    order: Vec<usize>,
    /// Position in `order` of the context track that last started.
    pos: usize,
    user: VecDeque<Track>,
    current: Option<Track>,
    /// The current track came from `user`, not from the context.
    current_is_user: bool,
    pub shuffle: bool,
    pub repeat: Repeat,
    pub context_name: String,
}

impl Queue {
    pub fn current(&self) -> Option<&Track> {
        self.current.as_ref()
    }

    pub fn is_empty(&self) -> bool {
        self.current.is_none()
    }

    /// Replace the context and start at `index`.
    pub fn set_context(&mut self, tracks: Vec<Track>, index: usize, name: String) -> Option<Track> {
        if tracks.is_empty() {
            return None;
        }
        let index = index.min(tracks.len() - 1);
        self.items = tracks;
        self.context_name = name;
        self.current_is_user = false;
        self.build_order(index);
        self.current = Some(self.items[self.order[self.pos]].clone());
        self.current.clone()
    }

    /// Rebuild `order` so that item `keep` is the current one.
    fn build_order(&mut self, keep: usize) {
        let n = self.items.len();
        if self.shuffle {
            let mut rest: Vec<usize> = (0..n).filter(|&i| i != keep).collect();
            fastrand::shuffle(&mut rest);
            self.order = Vec::with_capacity(n);
            self.order.push(keep);
            self.order.extend(rest);
            self.pos = 0;
        } else {
            self.order = (0..n).collect();
            self.pos = keep;
        }
    }

    pub fn set_shuffle(&mut self, on: bool) {
        if self.shuffle == on {
            return;
        }
        self.shuffle = on;
        if !self.items.is_empty() {
            let keep = self.order[self.pos];
            self.build_order(keep);
        }
    }

    pub fn add(&mut self, track: Track) {
        self.user.push_back(track);
    }

    pub fn add_next(&mut self, track: Track) {
        self.user.push_front(track);
    }

    pub fn remove_user(&mut self, index: usize) {
        self.user.remove(index);
    }

    pub fn clear_user(&mut self) {
        self.user.clear();
    }

    fn next_context_pos(&self) -> Option<usize> {
        if self.items.is_empty() {
            None
        } else if self.pos + 1 < self.order.len() {
            Some(self.pos + 1)
        } else if self.repeat != Repeat::Off {
            Some(0)
        } else {
            None
        }
    }

    /// What `advance(auto)` would return, without changing anything.
    pub fn peek_next(&self, auto: bool) -> Option<&Track> {
        if auto && self.repeat == Repeat::One {
            return self.current.as_ref();
        }
        if let Some(t) = self.user.front() {
            return Some(t);
        }
        self.next_context_pos().map(|p| &self.items[self.order[p]])
    }

    /// Move to the next track. `auto` is true when the previous track simply ended
    /// (so repeat-one applies), false when the user pressed "next".
    pub fn advance(&mut self, auto: bool) -> Option<Track> {
        if auto && self.repeat == Repeat::One && self.current.is_some() {
            return self.current.clone();
        }
        if let Some(t) = self.user.pop_front() {
            self.current_is_user = true;
            self.current = Some(t);
            return self.current.clone();
        }
        let next = self.next_context_pos()?;
        if next == 0 && self.shuffle && self.order.len() > 1 {
            // Wrapped around with repeat-all: new shuffle order.
            let last = self.order[self.pos];
            fastrand::shuffle(&mut self.order);
            if self.order[0] == last {
                self.order.swap(0, 1);
            }
        }
        self.pos = next;
        self.current_is_user = false;
        self.current = Some(self.items[self.order[self.pos]].clone());
        self.current.clone()
    }

    pub fn back(&mut self) -> Option<Track> {
        if self.items.is_empty() {
            return self.current.clone();
        }
        if self.current_is_user {
            // Return to the context track that played before the queued one.
            self.current_is_user = false;
        } else if self.pos > 0 {
            self.pos -= 1;
        } else if self.repeat == Repeat::All {
            self.pos = self.order.len() - 1;
        }
        self.current = Some(self.items[self.order[self.pos]].clone());
        self.current.clone()
    }

    /// Jump to the n-th upcoming context track (0 = the very next one).
    pub fn jump_context(&mut self, n: usize) -> Option<Track> {
        let target = self.pos + 1 + n;
        if target >= self.order.len() {
            return None;
        }
        self.pos = target;
        self.current_is_user = false;
        self.current = Some(self.items[self.order[self.pos]].clone());
        self.current.clone()
    }

    /// Jump to the n-th user-queued track, dropping the ones before it.
    pub fn jump_user(&mut self, n: usize) -> Option<Track> {
        if n >= self.user.len() {
            return None;
        }
        self.user.drain(..n);
        self.advance(false)
    }

    pub fn user_tracks(&self) -> Vec<Track> {
        self.user.iter().cloned().collect()
    }

    pub fn upcoming(&self, limit: usize) -> Vec<Track> {
        if self.items.is_empty() {
            return Vec::new();
        }
        self.order[(self.pos + 1).min(self.order.len())..]
            .iter()
            .take(limit)
            .map(|&i| self.items[i].clone())
            .collect()
    }

    /// Fill in metadata for tracks that were queued while still loading.
    pub fn update_track(&mut self, track: &Track) {
        for t in self
            .items
            .iter_mut()
            .chain(self.user.iter_mut())
            .chain(self.current.iter_mut())
        {
            if t.id == track.id && !t.loaded {
                *t = track.clone();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tracks(n: usize) -> Vec<Track> {
        (0..n)
            .map(|i| Track {
                id: format!("t{i}"),
                loaded: true,
                ..Default::default()
            })
            .collect()
    }

    fn id(t: Option<Track>) -> String {
        t.map(|t| t.id).unwrap_or_else(|| "-".into())
    }

    #[test]
    fn plays_in_order_and_stops() {
        let mut q = Queue::default();
        assert_eq!(id(q.set_context(tracks(3), 1, "x".into())), "t1");
        assert_eq!(id(q.advance(true)), "t2");
        assert_eq!(id(q.advance(true)), "-");
        // The current track stays put when there is nothing after it.
        assert_eq!(q.current().unwrap().id, "t2");
        assert_eq!(id(q.back()), "t1");
        assert_eq!(id(q.back()), "t0");
        assert_eq!(id(q.back()), "t0");
    }

    #[test]
    fn repeat_modes() {
        let mut q = Queue::default();
        q.set_context(tracks(2), 1, "x".into());
        q.repeat = Repeat::All;
        assert_eq!(id(q.advance(true)), "t0");
        q.repeat = Repeat::One;
        assert_eq!(id(q.advance(true)), "t0");
        // Pressing "next" overrides repeat-one.
        assert_eq!(id(q.advance(false)), "t1");
        assert_eq!(q.peek_next(true).unwrap().id, "t1");
        assert_eq!(q.peek_next(false).unwrap().id, "t0");
    }

    #[test]
    fn user_queue_plays_first_then_context_resumes() {
        let mut q = Queue::default();
        q.set_context(tracks(3), 0, "x".into());
        q.add(Track::placeholder("u1".into()));
        q.add(Track::placeholder("u2".into()));
        q.add_next(Track::placeholder("u0".into()));
        assert_eq!(q.peek_next(true).unwrap().id, "u0");
        assert_eq!(id(q.advance(true)), "u0");
        assert_eq!(id(q.advance(true)), "u1");
        // Going back from a queued track returns to the context track.
        assert_eq!(id(q.back()), "t0");
        assert_eq!(id(q.advance(true)), "u2");
        assert_eq!(id(q.advance(true)), "t1");
        assert_eq!(q.upcoming(10).len(), 1);
    }

    #[test]
    fn shuffle_keeps_current_and_visits_everything_once() {
        let mut q = Queue::default();
        q.set_context(tracks(50), 7, "x".into());
        q.set_shuffle(true);
        assert_eq!(q.current().unwrap().id, "t7");
        let mut seen = vec!["t7".to_string()];
        while let Some(t) = q.advance(true) {
            seen.push(t.id);
        }
        assert_eq!(seen.len(), 50);
        seen.sort();
        seen.dedup();
        assert_eq!(seen.len(), 50);

        // Turning shuffle off continues from the current track's real position.
        let cur = q.current().unwrap().id.clone();
        q.set_shuffle(false);
        assert_eq!(q.current().unwrap().id, cur);
        let n: usize = cur[1..].parse().unwrap();
        if n < 49 {
            assert_eq!(id(q.advance(true)), format!("t{}", n + 1));
        }
    }

    #[test]
    fn jumping() {
        let mut q = Queue::default();
        q.set_context(tracks(5), 0, "x".into());
        assert_eq!(id(q.jump_context(2)), "t3");
        assert_eq!(id(q.jump_context(5)), "-");
        q.add(Track::placeholder("a".into()));
        q.add(Track::placeholder("b".into()));
        assert_eq!(id(q.jump_user(1)), "b");
        assert!(q.user_tracks().is_empty());
        assert_eq!(id(q.advance(true)), "t4");
    }

    #[test]
    fn placeholders_get_filled_in() {
        let mut q = Queue::default();
        q.set_context(vec![Track::placeholder("a".into())], 0, "x".into());
        let full = Track {
            id: "a".into(),
            name: "Song".into(),
            loaded: true,
            ..Default::default()
        };
        q.update_track(&full);
        assert_eq!(q.current().unwrap().name, "Song");
    }

    #[test]
    fn empty_context_is_harmless() {
        let mut q = Queue::default();
        assert!(q.set_context(vec![], 0, "x".into()).is_none());
        assert!(q.advance(true).is_none());
        assert!(q.back().is_none());
        assert!(q.upcoming(5).is_empty());
        q.set_shuffle(true);
    }
}
