//! The background half of the app. Runs on its own thread with a small tokio
//! runtime, owns the Spotify session and the audio player, and talks to the UI
//! through two channels: `Cmd` in, `Event` out.

use std::{
    sync::{Arc, mpsc as std_mpsc},
    time::{Duration, Instant},
};

use librespot_core::{Session, authentication::Credentials, cache::Cache};
use librespot_playback::{
    audio_backend,
    config::{AudioFormat, Bitrate, PlayerConfig},
    mixer::{self, Mixer, MixerConfig},
    player::{Player, PlayerEvent, PlayerEventChannel},
};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

use crate::{
    config::{self, Paths, Settings, SettingsStore},
    model::{AlbumSummary, ArtistSummary, PlaylistSummary, Repeat, SearchResults, Track},
    oauth,
    queue::Queue,
    spot,
    webapi::{ApiError, WebApi},
};

/// How many upcoming tracks the queue view shows.
const UPCOMING_SHOWN: usize = 100;
/// Tracks resolved per metadata request for playlists read through the session.
const METADATA_BATCH: usize = 40;

#[derive(Clone, Debug, PartialEq)]
pub enum AuthState {
    /// Checking the saved login.
    Starting,
    NeedLogin { message: Option<String> },
    /// Waiting for the user to approve in the browser. `step` is 1 (library) or 2 (playback).
    Browser { step: u8, url: String },
    Connecting(String),
    Ready { user: String },
}

pub enum Cmd {
    Login { client_id: String },
    CancelLogin,
    Logout,

    LoadHome,
    LoadPlaylists,
    LoadLiked,
    LoadSavedAlbums,
    LoadFollowedArtists,
    LoadPlaylist(String),
    LoadAlbum(String),
    LoadArtist(String),
    Search { query: String, offset: u32 },

    Play { tracks: Vec<Track>, index: usize, context: String },
    TogglePlay,
    Pause,
    Resume,
    Next,
    Prev,
    Seek(u32),
    SetVolume(u8),
    SetShuffle(bool),
    SetRepeat(Repeat),
    QueueAdd(Track),
    QueueNext(Track),
    QueueRemove(usize),
    QueueClear,
    QueueJumpUser(usize),
    QueueJumpContext(usize),

    SetLiked { track: Track, liked: bool },
    /// Ask whether these track IDs are in Liked Songs.
    CheckLiked(Vec<String>),
    AddToPlaylist { playlist_id: String, playlist_name: String, track_id: String },
    ApplyAudioSettings { bitrate: u16, normalize: bool },
    RestartAudio,
}

/// A piece of a track list on its way to the UI.
pub enum Chunk {
    /// The next page; `reset` means "this is the first page, drop what you had".
    Append { reset: bool, tracks: Vec<Track> },
    /// The whole list as IDs only; details follow in `Resolved` chunks.
    Placeholders(Vec<Track>),
    Resolved(Vec<Track>),
}

/// Which page a `LoadFailed` belongs to.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Target {
    Home,
    Playlists,
    Liked,
    SavedAlbums,
    FollowedArtists,
    Playlist(String),
    Album(String),
    Artist(String),
    Search,
}

pub enum Event {
    Auth(AuthState),
    Home { top: Vec<Track>, recent: Vec<Track> },
    Playlists { playlists: Vec<PlaylistSummary>, done: bool },
    Liked { chunk: Chunk, total: usize, done: bool },
    SavedAlbums { albums: Vec<AlbumSummary>, done: bool },
    FollowedArtists { artists: Vec<ArtistSummary>, done: bool },
    PlaylistInfo(PlaylistSummary),
    PlaylistTracks { id: String, chunk: Chunk, total: usize, done: bool },
    Album { album: AlbumSummary, tracks: Vec<Track> },
    Artist(ArtistSummary),
    ArtistTop { id: String, tracks: Vec<Track> },
    ArtistAlbums { id: String, reset: bool, albums: Vec<AlbumSummary>, done: bool },
    Search { query: String, offset: u32, results: SearchResults },
    LoadFailed { target: Target, message: String },
    Playback(PlaybackState),
    Queue { user: Vec<Track>, upcoming: Vec<Track>, context: String },
    LikedChanged { track: Track, liked: bool },
    LikedKnown(Vec<(String, bool)>),
    Toast(String),
}

#[derive(Clone, Debug)]
pub struct PlaybackState {
    pub track: Option<Track>,
    pub playing: bool,
    pub loading: bool,
    /// Position at the moment `at`.
    pub position_ms: u32,
    pub at: Instant,
    pub shuffle: bool,
    pub repeat: Repeat,
    pub volume: u8,
}

impl PlaybackState {
    pub fn position_now(&self) -> u32 {
        let Some(track) = &self.track else { return 0 };
        let pos = if self.playing && !self.loading {
            self.position_ms
                .saturating_add(self.at.elapsed().as_millis().min(u128::from(u32::MAX)) as u32)
        } else {
            self.position_ms
        };
        if track.duration_ms > 0 {
            pos.min(track.duration_ms)
        } else {
            pos
        }
    }
}

#[derive(Clone)]
pub struct UiSink {
    tx: std_mpsc::Sender<Event>,
    ctx: eframe::egui::Context,
}

impl UiSink {
    pub fn send(&self, event: Event) {
        let _ = self.tx.send(event);
        self.ctx.request_repaint();
    }

    fn toast(&self, message: impl Into<String>) {
        self.send(Event::Toast(message.into()));
    }

    fn failed(&self, target: Target, error: impl std::fmt::Display) {
        self.send(Event::LoadFailed {
            target,
            message: error.to_string(),
        });
    }
}

struct AuthOk {
    api: Arc<WebApi>,
    session: Session,
    cache: Cache,
    user_id: String,
    user_name: String,
}

enum Internal {
    AuthDone(Result<AuthOk, Option<String>>),
    Reconnected(Result<Session, String>),
    /// Metadata arrived for tracks that may sit in the queue as placeholders.
    Resolved(Vec<Track>),
}

struct Audio {
    player: Arc<Player>,
    mixer: Arc<dyn Mixer>,
}

struct Backend {
    ui: UiSink,
    paths: Paths,
    store: Arc<SettingsStore>,
    http: reqwest::Client,
    int_tx: UnboundedSender<Internal>,

    api: Option<Arc<WebApi>>,
    session: Option<Session>,
    cache: Option<Cache>,
    user_id: String,
    auth_task: Option<tokio::task::JoinHandle<()>>,
    reconnecting: bool,
    /// Start the current track once the session is back.
    play_after_reconnect: bool,

    audio: Option<Audio>,
    player_events: Option<PlayerEventChannel>,
    /// ID of the player's latest load; events carrying another ID are stale.
    request_id: Option<u64>,
    queue: Queue,
    state: PlaybackState,
    /// Tracks in a row that Spotify refused to play (to avoid skipping forever).
    unavailable_streak: u32,
}

/// Start the backend on `runtime`.
pub fn spawn(
    runtime: &tokio::runtime::Handle,
    ctx: eframe::egui::Context,
    paths: Paths,
    settings: Settings,
) -> (UnboundedSender<Cmd>, std_mpsc::Receiver<Event>) {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (ev_tx, ev_rx) = std_mpsc::channel();
    let ui = UiSink { tx: ev_tx, ctx };

    runtime.spawn(async move {
        let (int_tx, int_rx) = mpsc::unbounded_channel();
        let state = PlaybackState {
            track: None,
            playing: false,
            loading: false,
            position_ms: 0,
            at: Instant::now(),
            shuffle: settings.shuffle,
            repeat: Repeat::from_u8(settings.repeat),
            volume: settings.volume.min(100),
        };
        let mut queue = Queue::default();
        queue.shuffle = settings.shuffle;
        queue.repeat = Repeat::from_u8(settings.repeat);
        let http = reqwest::Client::builder()
            .user_agent(concat!("Tzlil/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(40))
            .build()
            .unwrap_or_default();
        let mut backend = Backend {
            ui,
            store: Arc::new(SettingsStore::new(paths.clone(), settings)),
            paths,
            http,
            int_tx,
            api: None,
            session: None,
            cache: None,
            user_id: String::new(),
            auth_task: None,
            reconnecting: false,
            play_after_reconnect: false,
            audio: None,
            player_events: None,
            request_id: None,
            queue,
            state,
            unavailable_streak: 0,
        };
        backend.run(cmd_rx, int_rx).await;
    });
    (cmd_tx, ev_rx)
}

async fn next_player_event(rx: &mut Option<PlayerEventChannel>) -> Option<PlayerEvent> {
    match rx {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

impl Backend {
    async fn run(
        &mut self,
        mut cmd_rx: UnboundedReceiver<Cmd>,
        mut int_rx: UnboundedReceiver<Internal>,
    ) {
        self.push_state();
        // Try the saved login right away.
        let saved = self.store.get();
        if saved.client_id.is_empty() || saved.refresh_token.is_empty() {
            self.ui
                .send(Event::Auth(AuthState::NeedLogin { message: None }));
        } else {
            self.start_auth(saved.client_id, false);
        }

        let mut tick = tokio::time::interval(Duration::from_secs(10));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                cmd = cmd_rx.recv() => match cmd {
                    Some(cmd) => self.handle_cmd(cmd),
                    None => break, // the window closed
                },
                event = next_player_event(&mut self.player_events) => match event {
                    Some(event) => self.handle_player_event(event),
                    None => self.player_events = None,
                },
                Some(msg) = int_rx.recv() => self.handle_internal(msg),
                _ = tick.tick() => self.check_connection(),
            }
        }
        if let Some(audio) = &self.audio {
            audio.player.stop();
        }
        if let Some(session) = &self.session {
            session.shutdown();
        }
    }

    // ---- login ---------------------------------------------------------

    fn start_auth(&mut self, client_id: String, interactive: bool) {
        if let Some(task) = self.auth_task.take() {
            task.abort();
        }
        self.ui.send(Event::Auth(AuthState::Starting));
        let (ui, store, paths, http, tx) = (
            self.ui.clone(),
            self.store.clone(),
            self.paths.clone(),
            self.http.clone(),
            self.int_tx.clone(),
        );
        self.auth_task = Some(tokio::spawn(async move {
            let result = auth_flow(ui, store, paths, http, client_id, interactive).await;
            let _ = tx.send(Internal::AuthDone(result));
        }));
    }

    fn logout(&mut self) {
        if let Some(task) = self.auth_task.take() {
            task.abort();
        }
        if let Some(audio) = self.audio.take() {
            audio.player.stop();
        }
        self.player_events = None;
        if let Some(session) = self.session.take() {
            session.shutdown();
        }
        self.api = None;
        self.cache = None;
        self.queue = Queue::default();
        self.state.track = None;
        self.state.playing = false;
        self.state.loading = false;
        let _ = std::fs::remove_file(self.paths.session_dir().join("credentials.json"));
        self.store.update(|s| s.refresh_token.clear());
        self.push_state();
        self.push_queue();
        self.ui
            .send(Event::Auth(AuthState::NeedLogin { message: None }));
    }

    fn handle_internal(&mut self, msg: Internal) {
        match msg {
            Internal::AuthDone(Ok(ok)) => {
                self.auth_task = None;
                log::info!("signed in as {}", ok.user_id);
                self.api = Some(ok.api);
                self.session = Some(ok.session);
                self.cache = Some(ok.cache);
                self.user_id = ok.user_id;
                self.audio = None;
                self.player_events = None;
                self.ui.send(Event::Auth(AuthState::Ready {
                    user: ok.user_name,
                }));
            }
            Internal::AuthDone(Err(message)) => {
                self.auth_task = None;
                if let Some(m) = &message {
                    log::warn!("login failed: {m}");
                }
                self.ui.send(Event::Auth(AuthState::NeedLogin { message }));
            }
            Internal::Reconnected(result) => {
                self.reconnecting = false;
                match result {
                    Ok(session) => {
                        log::info!("playback session reconnected");
                        if let Some(audio) = &self.audio {
                            audio.player.set_session(session.clone());
                        }
                        self.session = Some(session);
                        if std::mem::take(&mut self.play_after_reconnect) {
                            let position = self.state.position_ms;
                            self.load_current(true, position);
                        }
                    }
                    Err(e) => {
                        log::warn!("reconnect failed: {e}");
                        if std::mem::take(&mut self.play_after_reconnect) {
                            self.ui
                                .toast(format!("Can't reach Spotify right now ({e})."));
                        }
                    }
                }
            }
            Internal::Resolved(tracks) => {
                let mut changed = false;
                for t in &tracks {
                    self.queue.update_track(t);
                    if self.state.track.as_ref().is_some_and(|c| c.id == t.id && !c.loaded) {
                        self.state.track = Some(t.clone());
                        changed = true;
                    }
                }
                if changed {
                    self.push_state();
                }
                if !self.queue.is_empty() {
                    self.push_queue();
                }
            }
        }
    }

    /// Called every few seconds: bring the session back if the connection dropped
    /// (sleep, Wi-Fi change, ...).
    fn check_connection(&mut self) {
        let lost = self.session.as_ref().is_some_and(|s| s.is_invalid());
        if lost {
            self.reconnect();
        }
    }

    fn reconnect(&mut self) {
        if self.reconnecting {
            return;
        }
        let Some(cache) = self.cache.clone() else { return };
        let Some(credentials) = cache.credentials() else {
            self.ui.send(Event::Auth(AuthState::NeedLogin {
                message: Some("The playback login is gone. Please connect again.".into()),
            }));
            return;
        };
        self.reconnecting = true;
        let tx = self.int_tx.clone();
        tokio::spawn(async move {
            let result = spot::connect(&cache, credentials).await;
            let _ = tx.send(Internal::Reconnected(result));
        });
    }

    // ---- commands ------------------------------------------------------

    fn handle_cmd(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Login { client_id } => {
                let client_id = client_id.trim().to_string();
                self.store.update(|s| {
                    if s.client_id != client_id {
                        s.client_id = client_id.clone();
                        s.refresh_token.clear();
                    }
                });
                self.start_auth(client_id, true);
            }
            Cmd::CancelLogin => {
                if let Some(task) = self.auth_task.take() {
                    task.abort();
                }
                self.ui
                    .send(Event::Auth(AuthState::NeedLogin { message: None }));
            }
            Cmd::Logout => self.logout(),

            Cmd::LoadHome => self.load(Target::Home, load_home),
            Cmd::LoadPlaylists => self.load(Target::Playlists, load_playlists),
            Cmd::LoadLiked => self.load(Target::Liked, load_liked),
            Cmd::LoadSavedAlbums => self.load(Target::SavedAlbums, load_saved_albums),
            Cmd::LoadFollowedArtists => self.load(Target::FollowedArtists, load_followed_artists),
            Cmd::LoadPlaylist(id) => {
                self.load(Target::Playlist(id.clone()), move |c| load_playlist(c, id))
            }
            Cmd::LoadAlbum(id) => self.load(Target::Album(id.clone()), move |c| load_album(c, id)),
            Cmd::LoadArtist(id) => {
                self.load(Target::Artist(id.clone()), move |c| load_artist(c, id))
            }
            Cmd::Search { query, offset } => {
                self.load(Target::Search, move |c| load_search(c, query, offset))
            }

            Cmd::Play { tracks, index, context } => {
                if self.queue.set_context(tracks, index, context).is_some() {
                    self.unavailable_streak = 0;
                    self.load_current(true, 0);
                }
            }
            Cmd::TogglePlay => {
                if self.state.playing {
                    self.pause();
                } else {
                    self.resume();
                }
            }
            Cmd::Pause => self.pause(),
            Cmd::Resume => self.resume(),
            Cmd::Next => {
                self.unavailable_streak = 0;
                self.skip(false);
            }
            Cmd::Prev => {
                if self.state.position_now() > 3000 || self.queue.is_empty() {
                    self.seek(0);
                } else if self.queue.back().is_some() {
                    self.load_current(true, 0);
                }
            }
            Cmd::Seek(ms) => self.seek(ms),
            Cmd::SetVolume(v) => {
                let v = v.min(100);
                self.state.volume = v;
                if let Some(audio) = &self.audio {
                    audio.mixer.set_volume(volume_to_u16(v));
                }
                self.store.update(|s| s.volume = v);
                self.push_state();
            }
            Cmd::SetShuffle(on) => {
                self.queue.set_shuffle(on);
                self.state.shuffle = on;
                self.store.update(|s| s.shuffle = on);
                self.push_state();
                self.push_queue();
            }
            Cmd::SetRepeat(mode) => {
                self.queue.repeat = mode;
                self.state.repeat = mode;
                self.store.update(|s| s.repeat = mode.to_u8());
                self.push_state();
            }
            Cmd::QueueAdd(track) => {
                self.queue.add(track);
                self.after_queue_edit();
            }
            Cmd::QueueNext(track) => {
                self.queue.add_next(track);
                self.after_queue_edit();
            }
            Cmd::QueueRemove(i) => {
                self.queue.remove_user(i);
                self.push_queue();
            }
            Cmd::QueueClear => {
                self.queue.clear_user();
                self.push_queue();
            }
            Cmd::QueueJumpUser(i) => {
                if self.queue.jump_user(i).is_some() {
                    self.load_current(true, 0);
                }
            }
            Cmd::QueueJumpContext(i) => {
                if self.queue.jump_context(i).is_some() {
                    self.load_current(true, 0);
                }
            }

            Cmd::SetLiked { track, liked } => {
                let Some(api) = self.api.clone() else { return };
                let ui = self.ui.clone();
                tokio::spawn(async move {
                    match api.set_track_saved(&track.id, liked).await {
                        Ok(()) => ui.send(Event::LikedChanged { track, liked }),
                        Err(e) => ui.toast(format!("Could not update Liked Songs. {e}")),
                    }
                });
            }
            Cmd::CheckLiked(ids) => {
                let Some(api) = self.api.clone() else { return };
                let ui = self.ui.clone();
                tokio::spawn(async move {
                    // Purely cosmetic (the heart icon), so failures stay quiet.
                    if let Ok(flags) = api.tracks_saved(&ids).await {
                        ui.send(Event::LikedKnown(ids.into_iter().zip(flags).collect()));
                    }
                });
            }
            Cmd::AddToPlaylist { playlist_id, playlist_name, track_id } => {
                let Some(api) = self.api.clone() else { return };
                let ui = self.ui.clone();
                tokio::spawn(async move {
                    match api.add_to_playlist(&playlist_id, &track_id).await {
                        Ok(()) => ui.toast(format!("Added to {playlist_name}")),
                        Err(e) => ui.toast(format!("Could not add to {playlist_name}. {e}")),
                    }
                });
            }
            Cmd::ApplyAudioSettings { bitrate, normalize } => {
                self.store.update(|s| {
                    s.bitrate = bitrate;
                    s.normalize = normalize;
                });
                self.restart_audio();
            }
            Cmd::RestartAudio => self.restart_audio(),
        }
    }

    /// Run a page loader in the background with everything it needs.
    fn load<F, Fut>(&self, target: Target, loader: F)
    where
        F: FnOnce(LoadCtx) -> Fut + Send + 'static,
        Fut: Future<Output = Result<(), String>> + Send + 'static,
    {
        let (Some(api), Some(session)) = (self.api.clone(), self.session.clone()) else {
            return;
        };
        let ctx = LoadCtx {
            api,
            session,
            ui: self.ui.clone(),
            user_id: self.user_id.clone(),
            int_tx: self.int_tx.clone(),
        };
        let ui = self.ui.clone();
        tokio::spawn(async move {
            if let Err(message) = loader(ctx).await {
                log::warn!("loading {target:?} failed: {message}");
                ui.failed(target, message);
            }
        });
    }

    // ---- playback ------------------------------------------------------

    fn ensure_audio(&mut self) -> bool {
        if self.audio.as_ref().is_some_and(|a| a.player.is_invalid()) {
            log::warn!("audio player stopped working; restarting it");
            self.audio = None;
        }
        if self.audio.is_some() {
            return true;
        }
        let Some(session) = self.session.clone() else {
            return false;
        };
        let settings = self.store.get();
        match make_audio(session, &settings, self.state.volume) {
            Ok((audio, events)) => {
                self.audio = Some(audio);
                self.player_events = Some(events);
                self.request_id = None;
                true
            }
            Err(e) => {
                self.ui.toast(format!("Audio output failed: {e}"));
                false
            }
        }
    }

    /// Load the queue's current track into the player.
    fn load_current(&mut self, play: bool, position_ms: u32) {
        let Some(track) = self.queue.current().cloned() else {
            return;
        };
        let Some(uri) = spot::track_uri(&track.id) else {
            self.ui.toast("This item can't be played.");
            return;
        };
        self.state.track = Some(track);
        self.state.position_ms = position_ms;
        self.state.at = Instant::now();

        if self.session.as_ref().is_none_or(|s| s.is_invalid()) {
            // Offline: come back to this track as soon as the session is up again.
            self.state.playing = false;
            self.state.loading = true;
            self.play_after_reconnect = play;
            self.reconnect();
        } else if self.ensure_audio()
            && let Some(audio) = &self.audio
        {
            self.state.loading = true;
            self.state.playing = play;
            audio.player.load(uri, play, position_ms);
        } else {
            self.state.loading = false;
            self.state.playing = false;
        }
        self.push_state();
        self.push_queue();
    }

    fn pause(&mut self) {
        if let Some(audio) = &self.audio {
            audio.player.pause();
        }
    }

    fn resume(&mut self) {
        if self.state.track.is_none() {
            return;
        }
        let lost = self.session.as_ref().is_none_or(|s| s.is_invalid());
        let dead = self.audio.as_ref().is_none_or(|a| a.player.is_invalid());
        if lost || dead || self.request_id.is_none() {
            // Nothing is loaded in the player (fresh start, lost connection, or the
            // audio device went away): load the track again where we left off.
            let position = self.state.position_ms;
            self.load_current(true, position);
        } else if let Some(audio) = &self.audio {
            audio.player.play();
        }
    }

    fn seek(&mut self, ms: u32) {
        if self.state.track.is_none() {
            return;
        }
        self.state.position_ms = ms;
        self.state.at = Instant::now();
        if let Some(audio) = &self.audio {
            audio.player.seek(ms);
        }
        self.push_state();
    }

    /// Go to the next track; `auto` when the previous one ended by itself.
    fn skip(&mut self, auto: bool) {
        if self.queue.advance(auto).is_some() {
            self.load_current(true, 0);
        } else {
            // End of the queue.
            if let Some(audio) = &self.audio {
                audio.player.stop();
            }
            self.request_id = None;
            self.state.playing = false;
            self.state.loading = false;
            self.state.position_ms = 0;
            self.state.at = Instant::now();
            self.push_state();
        }
    }

    fn after_queue_edit(&mut self) {
        self.push_queue();
        // The player may already have preloaded what used to be next.
        self.preload_next();
    }

    fn preload_next(&self) {
        if let (Some(audio), Some(next)) = (&self.audio, self.queue.peek_next(true))
            && let Some(uri) = spot::track_uri(&next.id)
        {
            audio.player.preload(uri);
        }
    }

    fn restart_audio(&mut self) {
        let was_playing = self.state.playing;
        let position = self.state.position_now();
        if let Some(audio) = self.audio.take() {
            audio.player.stop();
        }
        self.player_events = None;
        self.request_id = None;
        self.state.playing = false;
        self.state.position_ms = position;
        self.state.at = Instant::now();
        if self.state.track.is_some() && was_playing {
            self.load_current(true, position);
        } else {
            self.push_state();
        }
    }

    fn handle_player_event(&mut self, event: PlayerEvent) {
        // Everything except the ID announcement refers to one particular load.
        if let PlayerEvent::PlayRequestIdChanged { play_request_id } = event {
            self.request_id = Some(play_request_id);
            return;
        }
        if let Some(id) = event.get_play_request_id()
            && self.request_id != Some(id)
        {
            return;
        }
        match event {
            PlayerEvent::Loading { position_ms, .. } => {
                self.state.loading = true;
                self.state.position_ms = position_ms;
                self.state.at = Instant::now();
                self.push_state();
            }
            PlayerEvent::Playing { position_ms, .. } => {
                self.unavailable_streak = 0;
                self.set_position(position_ms, true);
            }
            PlayerEvent::Paused { position_ms, .. } => self.set_position(position_ms, false),
            PlayerEvent::Seeked { position_ms, .. }
            | PlayerEvent::PositionCorrection { position_ms, .. }
            | PlayerEvent::PositionChanged { position_ms, .. } => {
                let playing = self.state.playing;
                self.set_position(position_ms, playing);
            }
            PlayerEvent::TrackChanged { audio_item } => {
                // Fill in whatever the list did not know (placeholder rows, exact length).
                if let Some(track) = &mut self.state.track {
                    if track.duration_ms == 0 || !track.loaded {
                        track.duration_ms = audio_item.duration_ms;
                    }
                    if !track.loaded {
                        track.name = audio_item.name.clone();
                        track.cover = audio_item
                            .covers
                            .iter()
                            .min_by_key(|c| (c.width - 300).abs())
                            .map(|c| c.url.clone());
                        track.thumb = track.cover.clone();
                    }
                    self.push_state();
                }
            }
            PlayerEvent::TimeToPreloadNextTrack { .. } => self.preload_next(),
            PlayerEvent::EndOfTrack { .. } => self.skip(true),
            PlayerEvent::Unavailable { .. } => {
                self.unavailable_streak += 1;
                let name = self
                    .state
                    .track
                    .as_ref()
                    .map(|t| t.name.clone())
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| "This track".into());
                if self.unavailable_streak >= 5 {
                    self.unavailable_streak = 0;
                    self.request_id = None;
                    self.state.playing = false;
                    self.state.loading = false;
                    self.push_state();
                    self.ui.toast(
                        "Several tracks in a row could not be played. \
                         Playback needs a Spotify Premium account.",
                    );
                } else {
                    self.ui.toast(format!("{name} is not available, skipping."));
                    self.skip(false);
                }
            }
            PlayerEvent::Stopped { .. } => {
                self.state.playing = false;
                self.state.loading = false;
                self.push_state();
            }
            _ => {}
        }
    }

    fn set_position(&mut self, position_ms: u32, playing: bool) {
        self.state.loading = false;
        self.state.playing = playing;
        self.state.position_ms = position_ms;
        self.state.at = Instant::now();
        self.push_state();
    }

    fn push_state(&self) {
        self.ui.send(Event::Playback(self.state.clone()));
    }

    fn push_queue(&self) {
        self.ui.send(Event::Queue {
            user: self.queue.user_tracks(),
            upcoming: self.queue.upcoming(UPCOMING_SHOWN),
            context: self.queue.context_name.clone(),
        });
    }
}

fn volume_to_u16(percent: u8) -> u16 {
    (u32::from(percent.min(100)) * u32::from(u16::MAX) / 100) as u16
}

fn make_audio(
    session: Session,
    settings: &Settings,
    volume: u8,
) -> Result<(Audio, PlayerEventChannel), String> {
    let mixer_fn = mixer::find(None).ok_or("no volume mixer available")?;
    let mixer = mixer_fn(MixerConfig::default()).map_err(|e| e.to_string())?;
    mixer.set_volume(volume_to_u16(volume));

    let sink_fn = audio_backend::find(Some("rodio".into()))
        .or_else(|| audio_backend::find(None))
        .ok_or("no audio output available")?;
    let config = PlayerConfig {
        bitrate: match settings.bitrate {
            0..=96 => Bitrate::Bitrate96,
            97..=160 => Bitrate::Bitrate160,
            _ => Bitrate::Bitrate320,
        },
        gapless: true,
        normalisation: settings.normalize,
        ..Default::default()
    };
    let player = Player::new(config, session, mixer.get_soft_volume(), move || {
        sink_fn(None, AudioFormat::default())
    });
    let events = player.get_player_event_channel();
    Ok((Audio { player, mixer }, events))
}

// ---- login flow --------------------------------------------------------

/// Sign in to both halves: the Web API (library, search) and the playback session.
/// Without `interactive`, only saved logins are used and no browser is opened.
/// An `Err(None)` means "show the login screen" without an error message.
async fn auth_flow(
    ui: UiSink,
    store: Arc<SettingsStore>,
    paths: Paths,
    http: reqwest::Client,
    client_id: String,
    interactive: bool,
) -> Result<AuthOk, Option<String>> {
    if client_id.is_empty() {
        return Err(None);
    }
    let saved = store.get();
    let save_token = {
        let store = store.clone();
        move |token: &str| {
            let token = token.to_string();
            store.update(|s| s.refresh_token = token);
        }
    };

    // 1. Web API.
    ui.send(Event::Auth(AuthState::Connecting("Checking your Spotify login…".into())));
    let mut api = None;
    let mut me = None;
    if !saved.refresh_token.is_empty() {
        let candidate = WebApi::new(
            http.clone(),
            client_id.clone(),
            None,
            saved.refresh_token.clone(),
            Box::new(save_token.clone()),
        );
        match candidate.me().await {
            Ok(user) => {
                me = Some(user);
                api = Some(candidate);
            }
            Err(ApiError::Auth(e)) => {
                log::info!("saved Web API login no longer valid: {e}");
                store.update(|s| s.refresh_token.clear());
                if !interactive {
                    return Err(Some("Your Spotify login expired. Please connect again.".into()));
                }
            }
            Err(e) => return Err(Some(e.to_string())),
        }
    } else if !interactive {
        return Err(None);
    }
    let api = match api {
        Some(api) => api,
        None => {
            let token = oauth::authorize(
                &http,
                &client_id,
                config::WEB_REDIRECT_URI,
                config::WEB_SCOPES,
                |url| {
                    ui.send(Event::Auth(AuthState::Browser {
                        step: 1,
                        url: url.to_string(),
                    }))
                },
            )
            .await
            .map_err(Some)?;
            let refresh = token.refresh_token.clone().unwrap_or_default();
            save_token(&refresh);
            WebApi::new(
                http.clone(),
                client_id.clone(),
                Some((token.access_token, token.expires_in)),
                refresh,
                Box::new(save_token.clone()),
            )
        }
    };
    let (user_id, user_name) = match me {
        Some(me) => me,
        None => api.me().await.map_err(|e| match e {
            ApiError::Http { status: 403, .. } => Some(
                "Spotify refused this account (403). The Spotify app you created must belong \
                 to this same account, and the account needs Premium."
                    .to_string(),
            ),
            e => Some(e.to_string()),
        })?,
    };

    // 2. Playback session.
    ui.send(Event::Auth(AuthState::Connecting("Connecting playback…".into())));
    let cache = spot::open_cache(&paths, saved.cache_mb).map_err(Some)?;
    let mut session = None;
    if let Some(credentials) = cache.credentials() {
        match spot::connect(&cache, credentials).await {
            Ok(s) => session = Some(s),
            Err(e) => {
                log::warn!("saved playback login failed: {e}");
                if !interactive {
                    return Err(Some(format!(
                        "Could not connect playback ({e}). Check your connection and press Connect."
                    )));
                }
            }
        }
    } else if !interactive {
        return Err(Some("One more step: press Connect to enable playback.".into()));
    }
    let session = match session {
        Some(s) => s,
        None => {
            let token = oauth::authorize(
                &http,
                &spot::stream_client_id(),
                config::STREAM_REDIRECT_URI,
                &["streaming"],
                |url| {
                    ui.send(Event::Auth(AuthState::Browser {
                        step: 2,
                        url: url.to_string(),
                    }))
                },
            )
            .await
            .map_err(Some)?;
            ui.send(Event::Auth(AuthState::Connecting("Connecting playback…".into())));
            spot::connect(&cache, Credentials::with_access_token(token.access_token))
                .await
                .map_err(|e| {
                    Some(format!(
                        "Spotify did not accept the playback login ({e}). \
                         Playback needs a Premium account."
                    ))
                })?
        }
    };

    let session_user = session.username();
    if !session_user.is_empty() && session_user != user_id {
        ui.toast(format!(
            "Heads up: the library is signed in as {user_id} but playback as {session_user}."
        ));
    }
    Ok(AuthOk {
        api: Arc::new(api),
        session,
        cache,
        user_id,
        user_name,
    })
}

// ---- page loaders ------------------------------------------------------

struct LoadCtx {
    api: Arc<WebApi>,
    session: Session,
    ui: UiSink,
    user_id: String,
    int_tx: UnboundedSender<Internal>,
}

fn text(e: ApiError) -> String {
    e.to_string()
}

async fn load_home(c: LoadCtx) -> Result<(), String> {
    let (top, recent) = tokio::join!(c.api.top_tracks(), c.api.recently_played());
    if let (Err(e), Err(_)) = (&top, &recent) {
        return Err(e.to_string());
    }
    c.ui.send(Event::Home {
        top: top.unwrap_or_default(),
        recent: recent.unwrap_or_default(),
    });
    Ok(())
}

async fn load_playlists(c: LoadCtx) -> Result<(), String> {
    let mut all = Vec::new();
    let mut offset = 0;
    loop {
        let page = c.api.my_playlists(offset, &c.user_id).await.map_err(text)?;
        offset += page.consumed;
        all.extend(page.items);
        let done = !page.has_more;
        c.ui.send(Event::Playlists {
            playlists: all.clone(),
            done,
        });
        if done {
            return Ok(());
        }
    }
}

async fn load_liked(c: LoadCtx) -> Result<(), String> {
    let mut offset = 0;
    loop {
        let page = c.api.liked_tracks(offset).await.map_err(text)?;
        let done = !page.has_more;
        c.ui.send(Event::Liked {
            chunk: Chunk::Append {
                reset: offset == 0,
                tracks: page.items,
            },
            total: page.total as usize,
            done,
        });
        offset += page.consumed;
        if done {
            return Ok(());
        }
    }
}

async fn load_saved_albums(c: LoadCtx) -> Result<(), String> {
    let mut all = Vec::new();
    let mut offset = 0;
    loop {
        let page = c.api.saved_albums(offset).await.map_err(text)?;
        offset += page.consumed;
        all.extend(page.items);
        let done = !page.has_more;
        c.ui.send(Event::SavedAlbums {
            albums: all.clone(),
            done,
        });
        if done {
            return Ok(());
        }
    }
}

async fn load_followed_artists(c: LoadCtx) -> Result<(), String> {
    let mut all = Vec::new();
    let mut after: Option<String> = None;
    loop {
        let (items, next) = c.api.followed_artists(after.as_deref()).await.map_err(text)?;
        let empty = items.is_empty();
        all.extend(items);
        let done = empty || next.is_none();
        c.ui.send(Event::FollowedArtists {
            artists: all.clone(),
            done,
        });
        if done {
            return Ok(());
        }
        after = next;
    }
}

async fn load_playlist(c: LoadCtx, id: String) -> Result<(), String> {
    // Name, cover and owner. Not fatal if it fails: the sidebar already has them
    // for the user's own playlists.
    match c.api.playlist(&id, &c.user_id).await {
        Ok(info) => c.ui.send(Event::PlaylistInfo(info)),
        Err(e) => log::info!("playlist header for {id} unavailable: {e}"),
    }

    // The Web API only lists tracks of playlists the user owns or collaborates on.
    let mut offset = 0;
    loop {
        match c.api.playlist_tracks(&id, offset).await {
            Ok(page) => {
                let done = !page.has_more;
                c.ui.send(Event::PlaylistTracks {
                    id: id.clone(),
                    chunk: Chunk::Append {
                        reset: offset == 0,
                        tracks: page.items,
                    },
                    total: page.total as usize,
                    done,
                });
                offset += page.consumed;
                if done {
                    return Ok(());
                }
            }
            Err(e) if offset == 0 && !matches!(e, ApiError::Network(_)) => {
                log::info!("Web API would not list playlist {id} ({e}); using the session");
                break;
            }
            Err(e) => return Err(e.to_string()),
        }
    }

    // Everything else (followed playlists, Spotify's own mixes) comes through the
    // playback session, like in the official client.
    let ids = spot::playlist_track_ids(&c.session, &id).await?;
    let total = ids.len();
    c.ui.send(Event::PlaylistTracks {
        id: id.clone(),
        chunk: Chunk::Placeholders(ids.iter().cloned().map(Track::placeholder).collect()),
        total,
        done: total == 0,
    });
    let batches: Vec<&[String]> = ids.chunks(METADATA_BATCH).collect();
    for (i, batch) in batches.iter().enumerate() {
        let tracks = spot::tracks(&c.session, batch).await;
        let _ = c.int_tx.send(Internal::Resolved(tracks.clone()));
        c.ui.send(Event::PlaylistTracks {
            id: id.clone(),
            chunk: Chunk::Resolved(tracks),
            total,
            done: i + 1 == batches.len(),
        });
    }
    Ok(())
}

async fn load_album(c: LoadCtx, id: String) -> Result<(), String> {
    let (album, tracks) = c.api.album(&id).await.map_err(text)?;
    c.ui.send(Event::Album { album, tracks });
    Ok(())
}

async fn load_artist(c: LoadCtx, id: String) -> Result<(), String> {
    let artist = c.api.artist(&id).await.map_err(text)?;
    c.ui.send(Event::Artist(artist));

    // Popular tracks are not in the Web API any more; the session still has them.
    let top = async {
        match spot::artist_top_track_ids(&c.session, &id).await {
            Ok(ids) => {
                let tracks = spot::tracks(&c.session, &ids).await;
                // Keep Spotify's ranking.
                let mut ordered = Vec::with_capacity(tracks.len());
                for id in &ids {
                    if let Some(t) = tracks.iter().find(|t| &t.id == id) {
                        ordered.push(t.clone());
                    }
                }
                c.ui.send(Event::ArtistTop {
                    id: id.clone(),
                    tracks: ordered,
                });
            }
            Err(e) => {
                log::warn!("top tracks for {id} failed: {e}");
                c.ui.send(Event::ArtistTop {
                    id: id.clone(),
                    tracks: Vec::new(),
                });
            }
        }
    };
    let albums = async {
        let mut offset = 0;
        loop {
            let page = c.api.artist_albums(&id, offset).await.map_err(text)?;
            // Six pages (60 releases) are plenty for one screen.
            let done = !page.has_more || offset >= 50;
            c.ui.send(Event::ArtistAlbums {
                id: id.clone(),
                reset: offset == 0,
                albums: page.items,
                done,
            });
            offset += page.consumed;
            if done {
                return Ok::<(), String>(());
            }
        }
    };
    let ((), albums) = tokio::join!(top, albums);
    albums
}

async fn load_search(c: LoadCtx, query: String, offset: u32) -> Result<(), String> {
    let results = c.api.search(&query, offset).await.map_err(text)?;
    c.ui.send(Event::Search {
        query,
        offset,
        results,
    });
    Ok(())
}
