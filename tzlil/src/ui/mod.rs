//! The window: app state, navigation and the glue between UI and backend.

mod chrome;
mod images;
mod theme;
mod views;
mod widgets;

use std::{
    collections::{HashMap, HashSet},
    sync::mpsc::Receiver,
    time::{Duration, Instant},
};

use eframe::egui::{self, Key, Modifiers, PointerButton};
use tokio::sync::mpsc::UnboundedSender;

use crate::{
    backend::{AuthState, Chunk, Cmd, Event, PlaybackState, Target},
    config::{Paths, Settings},
    media::{Media, MediaKey},
    model::{AlbumSummary, ArtistSummary, PlaylistSummary, Repeat, SearchResults, Track},
};
use images::Images;
use widgets::Action;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum View {
    Home,
    Search,
    Liked,
    Albums,
    Artists,
    Playlist(String),
    Album(String),
    Artist(String),
    Queue,
    Settings,
}

#[derive(Default)]
pub struct TrackList {
    pub tracks: Vec<Track>,
    pub total: usize,
    pub done: bool,
    pub requested: bool,
}

impl TrackList {
    fn apply(&mut self, chunk: Chunk, total: usize, done: bool) {
        match chunk {
            Chunk::Append { reset, tracks } => {
                if reset {
                    self.tracks.clear();
                }
                self.tracks.extend(tracks);
            }
            Chunk::Placeholders(tracks) => self.tracks = tracks,
            Chunk::Resolved(tracks) => {
                let by_id: HashMap<&str, &Track> = tracks.iter().map(|t| (t.id.as_str(), t)).collect();
                for slot in self.tracks.iter_mut().filter(|t| !t.loaded) {
                    if let Some(t) = by_id.get(slot.id.as_str()) {
                        *slot = (*t).clone();
                    }
                }
            }
        }
        self.total = total.max(self.tracks.len());
        self.done = done;
    }
}

#[derive(Default)]
pub struct PlaylistPage {
    pub info: Option<PlaylistSummary>,
    pub list: TrackList,
}

#[derive(Default)]
pub struct AlbumPage {
    pub album: Option<AlbumSummary>,
    pub tracks: Vec<Track>,
}

#[derive(Default)]
pub struct ArtistPage {
    pub artist: Option<ArtistSummary>,
    /// `None` until the popular tracks arrived.
    pub top: Option<Vec<Track>>,
    pub albums: Vec<AlbumSummary>,
    pub albums_done: bool,
}

#[derive(Default)]
pub struct SearchPage {
    /// What is typed in the box.
    pub input: String,
    /// What the shown results belong to.
    pub query: String,
    pub results: SearchResults,
    pub loading: bool,
    pub has_more: bool,
    pub next_offset: u32,
    /// When the input last changed (search runs once typing pauses).
    pub typed_at: Option<Instant>,
}

/// A grid of things that loads in pages.
pub struct Shelf<T> {
    pub items: Vec<T>,
    pub done: bool,
    pub requested: bool,
}

impl<T> Default for Shelf<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            done: false,
            requested: false,
        }
    }
}

pub struct App {
    cmd: UnboundedSender<Cmd>,
    events: Receiver<Event>,
    images: Images,
    media: Media,
    paths: Paths,
    settings: Settings,

    auth: AuthState,
    client_id_input: String,
    user: String,

    history: Vec<View>,
    history_pos: usize,

    playback: PlaybackState,
    queue_user: Vec<Track>,
    queue_upcoming: Vec<Track>,
    queue_context: String,
    /// Position being dragged on the seek bar (0..=1), if any.
    seek_drag: Option<f32>,
    volume_before_mute: u8,

    playlists: Shelf<PlaylistSummary>,
    liked: TrackList,
    liked_ids: HashSet<String>,
    /// Tracks whose liked state we already asked Spotify about.
    liked_asked: HashSet<String>,
    saved_albums: Shelf<AlbumSummary>,
    followed: Shelf<ArtistSummary>,
    home: Option<(Vec<Track>, Vec<Track>)>,
    playlist_pages: HashMap<String, PlaylistPage>,
    album_pages: HashMap<String, AlbumPage>,
    artist_pages: HashMap<String, ArtistPage>,
    search: SearchPage,
    /// "Filter" box of the list being shown.
    filter: String,
    focus_search: bool,
    errors: HashMap<Target, String>,
    toasts: Vec<(String, Instant)>,

    /// Demo mode: save a screenshot to this path and quit.
    screenshot: Option<(std::path::PathBuf, u32)>,
    screenshot_done: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl App {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        runtime: &tokio::runtime::Handle,
        paths: Paths,
        settings: Settings,
    ) -> Self {
        theme::apply(&cc.egui_ctx);
        let demo = std::env::var_os("TZLIL_DEMO").is_some();
        let (cmd, events) = if demo {
            // No backend at all: channels that go nowhere.
            let (cmd, _) = tokio::sync::mpsc::unbounded_channel();
            let (_, events) = std::sync::mpsc::channel();
            (cmd, events)
        } else {
            crate::backend::spawn(runtime, cc.egui_ctx.clone(), paths.clone(), settings.clone())
        };
        let media = Media::new(cc, cc.egui_ctx.clone());
        let mut app = Self {
            cmd,
            events,
            images: Images::new(cc.egui_ctx.clone(), runtime),
            media,
            paths,
            client_id_input: settings.client_id.clone(),
            playback: PlaybackState {
                track: None,
                playing: false,
                loading: false,
                position_ms: 0,
                at: Instant::now(),
                shuffle: settings.shuffle,
                repeat: Repeat::from_u8(settings.repeat),
                volume: settings.volume,
            },
            volume_before_mute: settings.volume.max(10),
            settings,
            auth: AuthState::Starting,
            user: String::new(),
            history: vec![View::Home],
            history_pos: 0,
            queue_user: Vec::new(),
            queue_upcoming: Vec::new(),
            queue_context: String::new(),
            seek_drag: None,
            playlists: Shelf::default(),
            liked: TrackList::default(),
            liked_ids: HashSet::new(),
            liked_asked: HashSet::new(),
            saved_albums: Shelf::default(),
            followed: Shelf::default(),
            home: None,
            playlist_pages: HashMap::new(),
            album_pages: HashMap::new(),
            artist_pages: HashMap::new(),
            search: SearchPage::default(),
            filter: String::new(),
            focus_search: false,
            errors: HashMap::new(),
            toasts: Vec::new(),
            screenshot: None,
            screenshot_done: Default::default(),
        };
        if demo {
            crate::demo::fill(&mut app);
        }
        app
    }

    fn send(&self, cmd: Cmd) {
        let _ = self.cmd.send(cmd);
    }

    fn toast(&mut self, message: impl Into<String>) {
        self.toasts.push((message.into(), Instant::now()));
        if self.toasts.len() > 4 {
            self.toasts.remove(0);
        }
    }

    fn view(&self) -> &View {
        &self.history[self.history_pos]
    }

    // ---- navigation ----------------------------------------------------

    fn open(&mut self, view: View) {
        if *self.view() != view {
            self.history.truncate(self.history_pos + 1);
            self.history.push(view);
            if self.history.len() > 60 {
                self.history.remove(0);
            }
            self.history_pos = self.history.len() - 1;
            self.filter.clear();
        }
        self.ensure_loaded();
    }

    fn go_back(&mut self) {
        if self.history_pos > 0 {
            self.history_pos -= 1;
            self.filter.clear();
            self.ensure_loaded();
        }
    }

    fn go_forward(&mut self) {
        if self.history_pos + 1 < self.history.len() {
            self.history_pos += 1;
            self.filter.clear();
            self.ensure_loaded();
        }
    }

    /// Ask the backend for whatever the current view shows, unless we have it.
    fn ensure_loaded(&mut self) {
        match self.view().clone() {
            View::Home => {
                if self.home.is_none() && !self.errors.contains_key(&Target::Home) {
                    self.send(Cmd::LoadHome);
                }
            }
            View::Liked => {
                if !self.liked.requested {
                    self.liked.requested = true;
                    self.send(Cmd::LoadLiked);
                }
            }
            View::Albums => {
                if !self.saved_albums.requested {
                    self.saved_albums.requested = true;
                    self.send(Cmd::LoadSavedAlbums);
                }
            }
            View::Artists => {
                if !self.followed.requested {
                    self.followed.requested = true;
                    self.send(Cmd::LoadFollowedArtists);
                }
            }
            View::Playlist(id) => {
                if !self.playlist_pages.contains_key(&id) {
                    self.trim_pages();
                    let info = self.playlists.items.iter().find(|p| p.id == id).cloned();
                    let mut page = PlaylistPage { info, ..Default::default() };
                    page.list.requested = true;
                    self.playlist_pages.insert(id.clone(), page);
                    self.send(Cmd::LoadPlaylist(id));
                }
            }
            View::Album(id) => {
                if !self.album_pages.contains_key(&id) {
                    self.trim_pages();
                    self.album_pages.insert(id.clone(), AlbumPage::default());
                    self.send(Cmd::LoadAlbum(id));
                }
            }
            View::Artist(id) => {
                if !self.artist_pages.contains_key(&id) {
                    self.trim_pages();
                    self.artist_pages.insert(id.clone(), ArtistPage::default());
                    self.send(Cmd::LoadArtist(id));
                }
            }
            View::Search | View::Queue | View::Settings => {}
        }
    }

    /// Keep only pages that are still reachable through back/forward, so browsing
    /// for hours does not pile up track lists in memory.
    fn trim_pages(&mut self) {
        if self.playlist_pages.len() + self.album_pages.len() + self.artist_pages.len() < 16 {
            return;
        }
        let recent: HashSet<&View> = self.history.iter().rev().take(8).collect();
        self.playlist_pages
            .retain(|id, _| recent.contains(&View::Playlist(id.clone())));
        self.album_pages
            .retain(|id, _| recent.contains(&View::Album(id.clone())));
        self.artist_pages
            .retain(|id, _| recent.contains(&View::Artist(id.clone())));
    }

    /// Throw away what the current view shows and load it again.
    fn reload(&mut self) {
        match self.view().clone() {
            View::Home => {
                self.home = None;
                self.errors.remove(&Target::Home);
            }
            View::Liked => {
                self.liked = TrackList::default();
                self.errors.remove(&Target::Liked);
            }
            View::Albums => {
                self.saved_albums = Shelf::default();
                self.errors.remove(&Target::SavedAlbums);
            }
            View::Artists => {
                self.followed = Shelf::default();
                self.errors.remove(&Target::FollowedArtists);
            }
            View::Playlist(id) => {
                self.playlist_pages.remove(&id);
                self.errors.remove(&Target::Playlist(id));
            }
            View::Album(id) => {
                self.album_pages.remove(&id);
                self.errors.remove(&Target::Album(id));
            }
            View::Artist(id) => {
                self.artist_pages.remove(&id);
                self.errors.remove(&Target::Artist(id));
            }
            View::Search => {
                self.errors.remove(&Target::Search);
                let query = self.search.input.clone();
                self.run_search(query);
            }
            View::Queue | View::Settings => {}
        }
        self.errors.remove(&Target::Playlists);
        self.send(Cmd::LoadPlaylists);
        self.ensure_loaded();
    }

    fn run_search(&mut self, query: String) {
        let query = query.trim().to_string();
        self.search.typed_at = None;
        if query.is_empty() {
            return;
        }
        if query != self.search.query {
            self.search.query = query.clone();
            self.search.results = SearchResults::default();
            self.search.has_more = false;
            self.search.next_offset = 0;
        }
        self.search.loading = true;
        self.errors.remove(&Target::Search);
        self.send(Cmd::Search { query, offset: 0 });
        self.open(View::Search);
    }

    // ---- actions from lists --------------------------------------------

    /// Carry out what a row or card asked for. `tracks` is the list the row
    /// belongs to (needed to start playing it); `context` names it in the queue.
    fn apply(&mut self, action: Action, tracks: Vec<Track>, context: &str) {
        match action {
            Action::PlayAt(index) => {
                let Some(track) = tracks.get(index) else { return };
                let current = self.playback.track.as_ref().is_some_and(|t| t.id == track.id);
                if current && context == self.queue_context {
                    self.send(Cmd::TogglePlay);
                } else {
                    self.queue_context = context.to_string();
                    self.send(Cmd::Play {
                        tracks,
                        index,
                        context: context.to_string(),
                    });
                }
            }
            Action::Queue(track) => {
                self.toast("Added to queue");
                self.send(Cmd::QueueAdd(track));
            }
            Action::PlayNext(track) => {
                self.toast("Playing next");
                self.send(Cmd::QueueNext(track));
            }
            Action::SetLiked(track, liked) => {
                // Show it right away; the backend confirms or complains.
                if liked {
                    self.liked_ids.insert(track.id.clone());
                } else {
                    self.liked_ids.remove(&track.id);
                }
                self.send(Cmd::SetLiked { track, liked });
            }
            Action::AddToPlaylist { playlist_id, playlist_name, track_id } => {
                self.playlist_pages.remove(&playlist_id);
                self.send(Cmd::AddToPlaylist { playlist_id, playlist_name, track_id });
            }
            Action::OpenAlbum(id) => self.open(View::Album(id)),
            Action::OpenArtist(id) => self.open(View::Artist(id)),
            Action::Remove(index) => self.send(Cmd::QueueRemove(index)),
        }
    }

    // ---- backend events ------------------------------------------------

    fn drain_events(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            self.handle_event(event);
        }
    }

    pub fn handle_event(&mut self, event: Event) {
        match event {
            Event::Auth(state) => {
                if let AuthState::Ready { user } = &state {
                    self.user = user.clone();
                    self.errors.clear();
                    self.playlists.requested = true;
                    self.send(Cmd::LoadPlaylists);
                    self.ensure_loaded();
                }
                if let AuthState::NeedLogin { .. } = &state {
                    self.reset_library();
                }
                self.auth = state;
            }
            Event::Home { top, recent } => self.home = Some((top, recent)),
            Event::Playlists { playlists, done } => {
                self.playlists.items = playlists;
                self.playlists.done = done;
            }
            Event::Liked { chunk, total, done } => {
                self.liked.apply(chunk, total, done);
                self.liked_ids.extend(self.liked.tracks.iter().map(|t| t.id.clone()));
            }
            Event::SavedAlbums { albums, done } => {
                self.saved_albums.items = albums;
                self.saved_albums.done = done;
            }
            Event::FollowedArtists { artists, done } => {
                self.followed.items = artists;
                self.followed.done = done;
            }
            Event::PlaylistInfo(info) => {
                if let Some(page) = self.playlist_pages.get_mut(&info.id) {
                    // Search results don't know whether a playlist is ours; the sidebar does.
                    let editable = page.info.as_ref().is_some_and(|i| i.editable) || info.editable;
                    page.info = Some(PlaylistSummary { editable, ..info });
                }
            }
            Event::PlaylistTracks { id, chunk, total, done } => {
                if let Some(page) = self.playlist_pages.get_mut(&id) {
                    page.list.apply(chunk, total, done);
                }
            }
            Event::Album { album, tracks } => {
                if let Some(page) = self.album_pages.get_mut(&album.id) {
                    page.tracks = tracks;
                    page.album = Some(album);
                }
            }
            Event::Artist(artist) => {
                if let Some(page) = self.artist_pages.get_mut(&artist.id) {
                    page.artist = Some(artist);
                }
            }
            Event::ArtistTop { id, tracks } => {
                if let Some(page) = self.artist_pages.get_mut(&id) {
                    page.top = Some(tracks);
                }
            }
            Event::ArtistAlbums { id, reset, albums, done } => {
                if let Some(page) = self.artist_pages.get_mut(&id) {
                    if reset {
                        page.albums.clear();
                    }
                    for album in albums {
                        // Spotify lists the same release once per market variant.
                        if !page.albums.iter().any(|a| a.id == album.id || (a.name == album.name && a.year == album.year)) {
                            page.albums.push(album);
                        }
                    }
                    page.albums_done = done;
                }
            }
            Event::Search { query, offset, results } => {
                if query == self.search.query {
                    self.search.loading = false;
                    let got = results.tracks.len().max(results.albums.len()).max(results.artists.len());
                    self.search.has_more = got >= 10;
                    self.search.next_offset = offset + 10;
                    if offset == 0 {
                        self.search.results = results;
                    } else {
                        let r = &mut self.search.results;
                        r.tracks.extend(results.tracks);
                        r.albums.extend(results.albums);
                        r.artists.extend(results.artists);
                        r.playlists.extend(results.playlists);
                    }
                }
            }
            Event::LoadFailed { target, message } => {
                match &target {
                    Target::Search => self.search.loading = false,
                    Target::Liked => self.liked.done = true,
                    Target::Playlists => self.playlists.done = true,
                    Target::SavedAlbums => self.saved_albums.done = true,
                    Target::FollowedArtists => self.followed.done = true,
                    Target::Playlist(id) => {
                        if let Some(page) = self.playlist_pages.get_mut(id) {
                            page.list.done = true;
                        }
                    }
                    Target::Artist(id) => {
                        if let Some(page) = self.artist_pages.get_mut(id) {
                            page.albums_done = true;
                            page.top.get_or_insert_with(Vec::new);
                        }
                    }
                    Target::Home | Target::Album(_) => {}
                }
                self.errors.insert(target, message);
            }
            Event::Playback(state) => {
                let changed = state.track.as_ref().map(|t| &t.id) != self.playback.track.as_ref().map(|t| &t.id);
                self.playback = state;
                if changed {
                    self.seek_drag = None;
                    if let Some(track) = &self.playback.track
                        && !self.liked_ids.contains(&track.id)
                        && self.liked_asked.insert(track.id.clone())
                    {
                        self.send(Cmd::CheckLiked(vec![track.id.clone()]));
                    }
                }
                self.media.update(&self.playback);
            }
            Event::Queue { user, upcoming, context } => {
                self.queue_user = user;
                self.queue_upcoming = upcoming;
                self.queue_context = context;
            }
            Event::LikedChanged { track, liked } => {
                if liked {
                    self.liked_ids.insert(track.id.clone());
                    if self.liked.requested && !self.liked.tracks.iter().any(|t| t.id == track.id) {
                        self.liked.tracks.insert(0, track);
                        self.liked.total += 1;
                    }
                } else {
                    self.liked_ids.remove(&track.id);
                    let before = self.liked.tracks.len();
                    self.liked.tracks.retain(|t| t.id != track.id);
                    self.liked.total = self.liked.total.saturating_sub(before - self.liked.tracks.len());
                }
            }
            Event::LikedKnown(pairs) => {
                for (id, liked) in pairs {
                    if liked {
                        self.liked_ids.insert(id);
                    }
                }
            }
            Event::Toast(message) => self.toast(message),
        }
    }

    fn reset_library(&mut self) {
        self.playlists = Shelf::default();
        self.liked = TrackList::default();
        self.liked_ids.clear();
        self.liked_asked.clear();
        self.saved_albums = Shelf::default();
        self.followed = Shelf::default();
        self.home = None;
        self.playlist_pages.clear();
        self.album_pages.clear();
        self.artist_pages.clear();
        self.search = SearchPage::default();
        self.history = vec![View::Home];
        self.history_pos = 0;
    }

    // ---- keyboard and media keys ---------------------------------------

    fn handle_input(&mut self, ctx: &egui::Context) {
        for key in self.media.poll() {
            match key {
                MediaKey::Toggle => self.send(Cmd::TogglePlay),
                MediaKey::Play => self.send(Cmd::Resume),
                MediaKey::Pause => self.send(Cmd::Pause),
                MediaKey::Next => self.send(Cmd::Next),
                MediaKey::Previous => self.send(Cmd::Prev),
                MediaKey::Seek(ms) => self.send(Cmd::Seek(ms)),
            }
        }
        if !matches!(self.auth, AuthState::Ready { .. }) {
            return;
        }
        let typing = ctx.egui_wants_keyboard_input();
        let (space, find, reload, back, forward, left, right) = ctx.input_mut(|i| {
            (
                !typing && i.key_pressed(Key::Space),
                i.consume_key(Modifiers::COMMAND, Key::K) || i.consume_key(Modifiers::COMMAND, Key::L),
                i.consume_key(Modifiers::COMMAND, Key::R) || i.key_pressed(Key::F5),
                i.consume_key(Modifiers::ALT, Key::ArrowLeft) || i.pointer.button_pressed(PointerButton::Extra1),
                i.consume_key(Modifiers::ALT, Key::ArrowRight) || i.pointer.button_pressed(PointerButton::Extra2),
                !typing && i.modifiers.command && i.key_pressed(Key::ArrowLeft),
                !typing && i.modifiers.command && i.key_pressed(Key::ArrowRight),
            )
        });
        if space {
            self.send(Cmd::TogglePlay);
        }
        if find {
            self.focus_search = true;
        }
        if reload {
            self.reload();
        }
        if back {
            self.go_back();
        }
        if forward {
            self.go_forward();
        }
        if left {
            self.send(Cmd::Prev);
        }
        if right {
            self.send(Cmd::Next);
        }
    }

    fn handle_screenshot(&mut self, ctx: &egui::Context) {
        let Some((path, frames_left)) = &mut self.screenshot else { return };
        if self.screenshot_done.load(std::sync::atomic::Ordering::Relaxed) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        ctx.request_repaint();
        if *frames_left > 0 {
            *frames_left -= 1;
            if *frames_left == 0 {
                let (path, done) = (path.clone(), self.screenshot_done.clone());
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::ScreenshotCallback::new(move |image| {
                    let saved = image::save_buffer(
                        &path,
                        image.as_raw(),
                        image.width() as u32,
                        image.height() as u32,
                        image::ColorType::Rgba8,
                    );
                    if let Err(e) = saved {
                        eprintln!("could not save screenshot: {e}");
                    }
                    done.store(true, std::sync::atomic::Ordering::Relaxed);
                })));
            }
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.images.begin_frame();
        self.drain_events();
        self.handle_input(&ctx);

        if matches!(self.auth, AuthState::Ready { .. }) {
            // A search runs once typing has paused for a moment.
            if let Some(at) = self.search.typed_at {
                let wait = Duration::from_millis(450);
                if at.elapsed() >= wait {
                    let query = self.search.input.clone();
                    if query.trim().chars().count() >= 2 {
                        self.run_search(query);
                    } else {
                        self.search.typed_at = None;
                    }
                } else {
                    ctx.request_repaint_after(wait - at.elapsed());
                }
            }
            self.main_layout(ui);
        } else {
            self.login_screen(ui);
        }
        self.paint_toasts(&ctx);
        self.handle_screenshot(&ctx);

        // The seek bar is the only thing that moves by itself. Tick slowly, and
        // slower still when the window is in the background.
        if self.playback.playing {
            let focused = ctx.input(|i| i.focused);
            ctx.request_repaint_after(Duration::from_millis(if focused { 500 } else { 2000 }));
        }
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        theme::BG.to_normalized_gamma_f32()
    }
}

// Hooks for the demo mode (`demo.rs`).
impl App {
    pub fn open_for_demo(&mut self, view: View) {
        self.history = vec![view];
        self.history_pos = 0;
        match self.view().clone() {
            View::Playlist(id) => {
                let info = self.playlists.items.iter().find(|p| p.id == id).cloned();
                self.playlist_pages.insert(id, PlaylistPage { info, ..Default::default() });
            }
            View::Album(id) => {
                self.album_pages.insert(id, AlbumPage::default());
            }
            View::Artist(id) => {
                self.artist_pages.insert(id, ArtistPage::default());
            }
            View::Albums => self.saved_albums.requested = true,
            View::Liked => self.liked.requested = true,
            _ => {}
        }
    }

    pub fn set_demo_search(&mut self, query: &str, results: SearchResults) {
        self.search.input = query.to_string();
        self.search.query = query.to_string();
        self.search.results = results;
        self.search.has_more = true;
        self.history = vec![View::Search];
        self.history_pos = 0;
    }

    pub fn set_demo_screenshot(&mut self, path: std::path::PathBuf) {
        self.screenshot = Some((path, 12));
    }
}
