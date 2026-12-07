//! The part of Mabat that does things: it owns the mpv player, keeps the queue,
//! and runs searches. The interface sends it `Cmd`s and receives `Event`s.

use std::{
    sync::{Arc, mpsc::Sender},
    time::{Duration, Instant},
};

use eframe::egui;
use serde_json::{Value, json};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::{
    config::SettingsStore,
    feed, live,
    model::{Channel, Platform, Video, now_unix, platform_of},
    mpv::{Launch, Mpv, MpvEvent},
    sponsor,
    tools::{self, Tools},
};

/// Update the bundled yt-dlp when it is older than this.
const ENGINE_MAX_AGE: i64 = 3 * 86_400;
/// After a failed video, don't try to update more often than this.
const ENGINE_RETRY_AGE: i64 = 6 * 3_600;

#[derive(Debug)]
pub enum Cmd {
    Search { query: String, live_only: bool, first: usize, last: usize },
    LoadChannel { channel: Channel, first: usize, last: usize },
    LoadFeed(Vec<Channel>),
    /// Find out which of these channels are broadcasting right now.
    LoadLive(Vec<Channel>),
    /// Play now, keeping whatever is queued behind it.
    Play { video: Video, start: Option<u32> },
    PlayNext(Video),
    Enqueue(Video),
    /// Positions count from the first queued video.
    RemoveQueued(usize),
    JumpTo(usize),
    ClearQueue,
    TogglePause,
    Pause,
    Resume,
    Next,
    Prev,
    Stop,
    Seek(f64),
    SetVolume(u8),
    ToggleMute,
    SetFullscreen(bool),
    /// Move the running player to this screen (mpv's number).
    SetScreen { target: Option<u32> },
    /// Quality or mode settings changed: restart the player where it is.
    ReloadPlayer,
    UpdateEngine,
    LoadVersions,
    /// The window is closing: stop the player, then answer.
    Shutdown(Sender<()>),
}

/// One page of a channel.
pub struct ChannelLoaded {
    /// The channel's real id, when it was asked for by another name (`@handle`).
    pub id: String,
    pub name: String,
    pub videos: Vec<Video>,
}

pub enum Event {
    Search { query: String, live_only: bool, first: usize, result: Result<Vec<Video>, String> },
    Channel { id: String, first: usize, result: Result<ChannelLoaded, String> },
    Feed { videos: Vec<Video>, failed: Vec<String> },
    Live { streams: Vec<Video>, failed: Vec<String> },
    Player(PlayerState),
    Versions { mpv: Option<String>, ytdlp: Option<String> },
    EngineUpdated(Result<String, String>),
    Toast(String),
}

#[derive(Clone, Debug)]
pub struct PlayerState {
    pub video: Option<Video>,
    pub upcoming: Vec<Video>,
    pub has_previous: bool,
    pub playing: bool,
    /// Waiting for the video to be found or to buffer.
    pub loading: bool,
    /// Seconds, as of `at`.
    pub position: f64,
    pub at: Instant,
    pub duration: f64,
    pub volume: u8,
    pub muted: bool,
    pub fullscreen: bool,
}

impl PlayerState {
    pub fn idle(volume: u8, fullscreen: bool) -> Self {
        Self {
            video: None,
            upcoming: Vec::new(),
            has_previous: false,
            playing: false,
            loading: false,
            position: 0.0,
            at: Instant::now(),
            duration: 0.0,
            volume,
            muted: false,
            fullscreen,
        }
    }

    /// Where playback is right now, without asking the player.
    pub fn position_now(&self) -> f64 {
        let mut position = self.position;
        if self.playing && !self.loading {
            position += self.at.elapsed().as_secs_f64();
        }
        if self.duration > 0.0 { position.min(self.duration) } else { position }
    }
}

#[derive(Clone)]
struct UiSink {
    tx: Sender<Event>,
    ctx: egui::Context,
}

impl UiSink {
    fn send(&self, event: Event) {
        let _ = self.tx.send(event);
        self.ctx.request_repaint();
    }

    fn toast(&self, message: impl Into<String>) {
        self.send(Event::Toast(message.into()));
    }
}

enum Internal {
    EngineUpdated { result: Result<String, String>, announce: bool },
    /// Sponsor segments found for a video in player launch `session`.
    Segments { session: u64, video_id: String, segments: Vec<sponsor::Segment> },
    /// What a broadcast opened from a bare link is called, and its picture.
    Details(Video),
}

struct Backend {
    ui: UiSink,
    tools: Tools,
    store: Arc<SettingsStore>,
    http: reqwest::Client,
    mpv: Option<Mpv>,
    /// Counts player launches; events from an older launch are ignored.
    session: u64,
    mpv_tx: UnboundedSender<(u64, MpvEvent)>,
    internal_tx: UnboundedSender<Internal>,
    /// Mirror of mpv's playlist, and which entry is playing.
    playlist: Vec<Video>,
    pos: usize,
    state: PlayerState,
    /// Where to jump once the next file has loaded.
    pending_seek: Option<f64>,
    last_problem: Option<String>,
    updating_engine: bool,
    /// The running player was started without a window (sound only).
    audio_session: bool,
    /// Where the sponsor-skipping script was written, if it could be.
    skip_script: Option<String>,
}

pub fn spawn(
    runtime: &tokio::runtime::Handle,
    ctx: egui::Context,
    tools: Tools,
    store: Arc<SettingsStore>,
    skip_script: Option<String>,
) -> (UnboundedSender<Cmd>, std::sync::mpsc::Receiver<Event>) {
    let (cmd_tx, cmd_rx) = unbounded_channel();
    let (event_tx, event_rx) = std::sync::mpsc::channel();
    let (mpv_tx, mpv_rx) = unbounded_channel();
    let (internal_tx, internal_rx) = unbounded_channel();
    let settings = store.get();
    let backend = Backend {
        ui: UiSink { tx: event_tx, ctx },
        tools,
        store,
        http: reqwest::Client::builder()
            .user_agent(concat!("Mabat/", env!("CARGO_PKG_VERSION")))
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap_or_default(),
        mpv: None,
        session: 0,
        mpv_tx,
        internal_tx,
        playlist: Vec::new(),
        pos: 0,
        state: PlayerState::idle(settings.volume, settings.fullscreen),
        pending_seek: None,
        last_problem: None,
        updating_engine: false,
        audio_session: false,
        skip_script,
    };
    runtime.spawn(backend.run(cmd_rx, mpv_rx, internal_rx));
    (cmd_tx, event_rx)
}

/// One page of a channel: a YouTube channel's uploads (with its live broadcast
/// first, when it has one), or a Twitch / Kick streamer's broadcast.
async fn load_channel(
    http: &reqwest::Client,
    tools: &Tools,
    channel: &Channel,
    first: usize,
    last: usize,
) -> Result<ChannelLoaded, String> {
    if platform_of(&channel.id) != Platform::YouTube {
        let stream = live::status(http, tools, channel).await?;
        return Ok(ChannelLoaded {
            id: channel.id.clone(),
            name: stream.as_ref().map(|s| s.channel.clone()).unwrap_or_default(),
            videos: stream.into_iter().collect(),
        });
    }
    let on_air = async {
        if first > 1 {
            return None;
        }
        live::status(http, tools, channel).await.ok().flatten()
    };
    let (page, on_air) = tokio::join!(tools::channel_videos(tools, &channel.id, first, last), on_air);
    let mut page = page?;
    if first <= 1 && page.videos.is_empty() && channel.id.starts_with("UC") {
        // yt-dlp found nothing (it may be out of date): the channel's own feed
        // still lists its newest videos.
        page.videos = feed::channel_feed(http, &channel.id).await.unwrap_or_default();
        if page.name.is_empty() {
            page.name = page.videos.first().map(|v| v.channel.clone()).unwrap_or_default();
        }
    }
    let mut videos = page.videos;
    if let Some(mut stream) = on_air {
        videos.retain(|v| v.id != stream.id);
        if !page.id.is_empty() {
            stream.channel_id.clone_from(&page.id);
        }
        if !page.name.is_empty() {
            stream.channel.clone_from(&page.name);
        }
        videos.insert(0, stream);
    }
    Ok(ChannelLoaded {
        id: page.id,
        name: page.name,
        videos,
    })
}

impl Backend {
    async fn run(
        mut self,
        mut cmd_rx: UnboundedReceiver<Cmd>,
        mut mpv_rx: UnboundedReceiver<(u64, MpvEvent)>,
        mut internal_rx: UnboundedReceiver<Internal>,
    ) {
        // Keep the bundled yt-dlp fresh: the video site changes often.
        let age = now_unix() - self.store.get().engine_updated;
        if self.tools.ytdlp_is_bundled() && age > ENGINE_MAX_AGE {
            self.update_engine(false);
        }
        let mut tick = tokio::time::interval(Duration::from_secs(5));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                cmd = cmd_rx.recv() => match cmd {
                    Some(Cmd::Shutdown(done)) => {
                        self.close_player();
                        let _ = done.send(());
                        break;
                    }
                    Some(cmd) => self.handle_cmd(cmd).await,
                    None => break, // the window closed
                },
                Some((session, event)) = mpv_rx.recv() => {
                    if session == self.session {
                        self.handle_mpv(event);
                    }
                }
                Some(msg) = internal_rx.recv() => self.handle_internal(msg),
                _ = tick.tick() => self.on_tick(),
            }
        }
        self.remember_player_settings();
    }

    fn on_tick(&mut self) {
        if let Some(mpv) = &self.mpv
            && self.state.playing
        {
            // Correct any drift in the interface's own clock.
            mpv.poll_position();
        }
        self.remember_player_settings();
    }

    /// Volume and fullscreen can also be changed inside the player window.
    fn remember_player_settings(&self) {
        let (volume, fullscreen) = (self.state.volume, self.state.fullscreen);
        self.store.update(|s| {
            s.volume = volume;
            s.fullscreen = fullscreen;
        });
    }

    // ---- commands ------------------------------------------------------

    async fn handle_cmd(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Search { query, live_only, first, last } => {
                let (ui, tools) = (self.ui.clone(), self.tools.clone());
                tokio::spawn(async move {
                    let result = tools::search(&tools, &query, live_only, first, last).await;
                    ui.send(Event::Search { query, live_only, first, result });
                });
            }
            Cmd::LoadChannel { channel, first, last } => {
                let (ui, tools, http) = (self.ui.clone(), self.tools.clone(), self.http.clone());
                tokio::spawn(async move {
                    let result = load_channel(&http, &tools, &channel, first, last).await;
                    ui.send(Event::Channel { id: channel.id, first, result });
                });
            }
            Cmd::LoadLive(channels) => {
                let (ui, tools, http) = (self.ui.clone(), self.tools.clone(), self.http.clone());
                tokio::spawn(async move {
                    let now = live::check(&http, &tools, &channels).await;
                    ui.send(Event::Live {
                        streams: now.streams,
                        failed: now.failed,
                    });
                });
            }
            Cmd::LoadFeed(channels) => {
                let (ui, http) = (self.ui.clone(), self.http.clone());
                tokio::spawn(async move {
                    let feed = feed::load(&http, &channels).await;
                    ui.send(Event::Feed {
                        videos: feed.videos,
                        failed: feed.failed,
                    });
                });
            }
            Cmd::Play { video, start } => {
                let upcoming = self.upcoming().to_vec();
                self.play(video, upcoming, start.map(f64::from)).await;
            }
            Cmd::PlayNext(video) => match &self.mpv {
                None => self.play(video, Vec::new(), None).await,
                Some(mpv) => {
                    mpv.command(json!(["loadfile", video.url, "append"]));
                    mpv.command(json!(["playlist-move", self.playlist.len(), self.pos + 1]));
                    self.playlist.insert(self.pos + 1, video);
                    self.push();
                }
            },
            Cmd::Enqueue(video) => match &self.mpv {
                None => self.play(video, Vec::new(), None).await,
                Some(mpv) => {
                    mpv.command(json!(["loadfile", video.url, "append"]));
                    self.playlist.push(video);
                    self.push();
                }
            },
            Cmd::RemoveQueued(i) => {
                let index = self.pos + 1 + i;
                if let Some(mpv) = &self.mpv
                    && index < self.playlist.len()
                {
                    mpv.command(json!(["playlist-remove", index]));
                    self.playlist.remove(index);
                    self.push();
                }
            }
            Cmd::JumpTo(i) => {
                let index = self.pos + 1 + i;
                if let Some(mpv) = &self.mpv
                    && index < self.playlist.len()
                {
                    mpv.set("playlist-pos", json!(index));
                }
            }
            Cmd::ClearQueue => {
                if let Some(mpv) = &self.mpv {
                    for index in (self.pos + 1..self.playlist.len()).rev() {
                        mpv.command(json!(["playlist-remove", index]));
                    }
                    self.playlist.truncate(self.pos + 1);
                    self.push();
                }
            }
            Cmd::TogglePause => self.with_mpv(|mpv| mpv.command(json!(["cycle", "pause"]))),
            Cmd::Pause => self.with_mpv(|mpv| mpv.set("pause", json!(true))),
            Cmd::Resume => self.with_mpv(|mpv| mpv.set("pause", json!(false))),
            Cmd::Next => {
                if self.pos + 1 < self.playlist.len() {
                    self.with_mpv(|mpv| mpv.command(json!(["playlist-next"])));
                }
            }
            Cmd::Prev => {
                // Like most players: go back to the start first, to the previous video second.
                if self.pos > 0 && self.state.position_now() < 5.0 {
                    self.with_mpv(|mpv| mpv.command(json!(["playlist-prev"])));
                } else {
                    self.seek(0.0);
                }
            }
            Cmd::Stop => self.stop(),
            Cmd::Seek(seconds) => self.seek(seconds),
            Cmd::SetVolume(volume) => {
                let volume = volume.min(100);
                self.state.volume = volume;
                self.with_mpv(|mpv| mpv.set("volume", json!(volume)));
                self.push();
            }
            Cmd::ToggleMute => self.with_mpv(|mpv| mpv.command(json!(["cycle", "mute"]))),
            Cmd::SetFullscreen(on) => {
                self.state.fullscreen = on;
                self.remember_player_settings();
                if !self.audio_session {
                    self.with_mpv(|mpv| mpv.set("fullscreen", json!(on)));
                }
                self.push();
            }
            Cmd::SetScreen { target } => {
                if let (Some(mpv), Some(screen)) = (&self.mpv, target)
                    && !self.audio_session
                {
                    mpv.set("fs-screen", json!(screen));
                    mpv.set("screen", json!(screen));
                    if self.state.fullscreen {
                        // The new screen is picked up when fullscreen is entered.
                        mpv.set("fullscreen", json!(false));
                        mpv.set("fullscreen", json!(true));
                    }
                }
            }
            Cmd::ReloadPlayer => {
                if let Some(video) = self.state.video.clone() {
                    let upcoming = self.upcoming().to_vec();
                    let position = self.state.position_now();
                    self.close_player();
                    self.play(video, upcoming, Some(position)).await;
                }
            }
            Cmd::UpdateEngine => self.update_engine(true),
            Cmd::LoadVersions => {
                let (ui, tools) = (self.ui.clone(), self.tools.clone());
                tokio::spawn(async move {
                    let (mpv, ytdlp) = tokio::join!(tools::mpv_version(&tools), tools::ytdlp_version(&tools));
                    ui.send(Event::Versions { mpv, ytdlp });
                });
            }
            Cmd::Shutdown(_) => {} // handled by the main loop
        }
    }

    fn with_mpv(&self, action: impl FnOnce(&Mpv)) {
        if let Some(mpv) = &self.mpv {
            action(mpv);
        }
    }

    fn upcoming(&self) -> &[Video] {
        self.playlist.get(self.pos + 1..).unwrap_or(&[])
    }

    fn seek(&mut self, seconds: f64) {
        if let Some(mpv) = &self.mpv {
            let seconds = seconds.max(0.0);
            mpv.command(json!(["seek", seconds, "absolute"]));
            // Show the new place at once; mpv confirms it a moment later.
            self.state.position = seconds;
            self.state.at = Instant::now();
            self.push();
        }
    }

    /// Play `video` now with `upcoming` queued behind it.
    async fn play(&mut self, video: Video, upcoming: Vec<Video>, start: Option<f64>) {
        self.last_problem = None;
        self.pending_seek = start.filter(|s| *s > 1.0);
        match &self.mpv {
            Some(mpv) => {
                // "replace" empties mpv's playlist, so the queue is added again.
                mpv.command(json!(["loadfile", video.url, "replace"]));
                mpv.set("pause", json!(false));
            }
            None => {
                self.remember_player_settings();
                let settings = self.store.get();
                let launch = Launch {
                    url: video.url.clone(),
                    format: tools::format_selector(settings.quality, settings.efficient, settings.audio_only),
                    volume: self.state.volume,
                    fullscreen: settings.fullscreen,
                    screen: settings.screen.or_else(crate::screens::second_screen),
                    audio_only: settings.audio_only,
                    skip_script: self.skip_script.clone().filter(|_| settings.skip_sponsors),
                };
                self.session += 1;
                // Show "loading" while mpv starts.
                self.state.video = Some(video.clone());
                self.state.loading = true;
                self.state.playing = true;
                self.push();
                match Mpv::start(&self.tools, &launch, settings.low_power, self.session, self.mpv_tx.clone()).await {
                    Ok(mpv) => {
                        self.audio_session = settings.audio_only;
                        self.mpv = Some(mpv);
                    }
                    Err(e) => {
                        log::error!("could not start the player: {e}");
                        self.ui.toast(e);
                        self.close_player();
                        self.push();
                        return;
                    }
                }
            }
        }
        if let Some(mpv) = &self.mpv {
            for queued in &upcoming {
                mpv.command(json!(["loadfile", queued.url, "append"]));
            }
        }
        self.state.duration = f64::from(video.duration);
        self.state.position = 0.0;
        self.state.at = Instant::now();
        self.state.loading = true;
        self.state.playing = true;
        self.find_stream_details(&video);
        self.playlist = std::iter::once(video).chain(upcoming).collect();
        self.pos = 0;
        self.find_sponsor_segments();
        self.push();
    }

    /// A Twitch or Kick link that was pasted in says nothing about the broadcast:
    /// look up its title and picture while the player starts.
    fn find_stream_details(&self, video: &Video) {
        let Some(channel) = video.channel_ref().filter(|c| c.platform() != Platform::YouTube) else {
            return;
        };
        if !video.live || !video.title_is_placeholder() {
            return;
        }
        let (http, tools, tx) = (self.http.clone(), self.tools.clone(), self.internal_tx.clone());
        tokio::spawn(async move {
            if let Ok(Some(stream)) = live::status(&http, &tools, &channel).await {
                let _ = tx.send(Internal::Details(stream));
            }
        });
    }

    fn stop(&mut self) {
        self.close_player();
        self.push();
    }

    /// Shut mpv down and forget the queue.
    fn close_player(&mut self) {
        self.remember_player_settings();
        if let Some(mpv) = self.mpv.take() {
            mpv.command(json!(["quit"]));
            // Dropping `mpv` makes sure the process ends even if it ignores "quit".
        }
        // Whatever the old player still says is no longer of interest.
        self.session += 1;
        self.playlist.clear();
        self.pos = 0;
        self.pending_seek = None;
        self.state = PlayerState::idle(self.state.volume, self.store.get().fullscreen);
    }

    // ---- what the player tells us --------------------------------------

    fn handle_mpv(&mut self, event: MpvEvent) {
        match event {
            MpvEvent::Property { name, value } => self.on_property(&name, value),
            MpvEvent::Position(seconds) => {
                self.state.position = seconds;
                self.state.at = Instant::now();
            }
            MpvEvent::FileLoaded => {
                self.state.loading = false;
                if let (Some(mpv), Some(seconds)) = (&self.mpv, self.pending_seek.take()) {
                    mpv.command(json!(["seek", seconds, "absolute"]));
                    self.state.position = seconds;
                } else {
                    self.state.position = 0.0;
                }
                self.state.at = Instant::now();
            }
            MpvEvent::Restarted => {
                self.state.loading = false;
                self.with_mpv(Mpv::poll_position);
            }
            MpvEvent::EndFile { reason } => {
                if reason == "error" {
                    self.on_play_error();
                }
                return;
            }
            MpvEvent::Problem(text) => {
                log::warn!("player: {text}");
                if text.starts_with("ytdl_hook") {
                    self.last_problem = Some(tools::friendly_error(text.trim_start_matches("ytdl_hook:").trim()));
                }
                return;
            }
            MpvEvent::Closed => {
                log::info!("the player closed");
                self.mpv = None;
                self.close_player();
            }
        }
        self.push();
    }

    fn on_property(&mut self, name: &str, value: Value) {
        match name {
            "pause" => {
                if let Some(paused) = value.as_bool() {
                    // Freeze the clock at the right place before the flag flips.
                    self.state.position = self.state.position_now();
                    self.state.at = Instant::now();
                    self.state.playing = !paused;
                    self.with_mpv(Mpv::poll_position);
                }
            }
            "duration" => {
                if let Some(seconds) = value.as_f64() {
                    self.state.duration = seconds;
                    if let Some(video) = self.playlist.get_mut(self.pos) {
                        video.duration = seconds as u32;
                    }
                    if let Some(video) = &mut self.state.video {
                        video.duration = seconds as u32;
                    }
                }
            }
            "volume" => {
                if let Some(volume) = value.as_f64() {
                    self.state.volume = volume.round().clamp(0.0, 100.0) as u8;
                }
            }
            "mute" => self.state.muted = value.as_bool().unwrap_or(false),
            // Without a window there is nothing to make fullscreen; keep the preference.
            "fullscreen" if !self.audio_session => self.state.fullscreen = value.as_bool().unwrap_or(false),
            "paused-for-cache" => {
                let waiting = value.as_bool().unwrap_or(false);
                if waiting != self.state.loading {
                    self.state.position = self.state.position_now();
                    self.state.at = Instant::now();
                    self.state.loading = waiting;
                }
            }
            "playlist-pos" => {
                let Some(pos) = value.as_u64().map(|p| p as usize) else { return };
                if pos != self.pos && pos < self.playlist.len() {
                    self.pos = pos;
                    self.state.position = 0.0;
                    self.state.at = Instant::now();
                    self.state.duration = f64::from(self.playlist[pos].duration);
                    self.state.loading = true;
                    self.last_problem = None;
                    self.find_sponsor_segments();
                }
            }
            "media-title" => {
                // A pasted link only gets its real title once the video is found.
                if let (Some(title), Some(video)) = (value.as_str(), self.playlist.get_mut(self.pos))
                    && video.title_is_placeholder()
                    && !title.is_empty()
                    && !title.starts_with("http")
                    // Before the video is found, mpv calls it by the end of its address.
                    && !video.url.ends_with(title)
                {
                    video.title = title.to_string();
                }
            }
            _ => {}
        }
    }

    fn on_play_error(&mut self) {
        let title = self
            .playlist
            .get(self.pos)
            .map(|v| v.title.clone())
            .unwrap_or_default();
        let reason = self.last_problem.take().unwrap_or_else(|| "the video could not be opened".into());
        log::warn!("could not play {title:?}: {reason}");
        let stale = now_unix() - self.store.get().engine_updated > ENGINE_RETRY_AGE;
        if self.tools.ytdlp_is_bundled() && stale && !self.updating_engine {
            self.ui.toast(format!("Could not play: {reason}. Updating the video engine - try again in a minute."));
            self.update_engine(false);
        } else {
            self.ui.toast(format!("Could not play: {reason}"));
        }
    }

    // ---- housekeeping --------------------------------------------------

    fn update_engine(&mut self, announce: bool) {
        if self.updating_engine {
            return;
        }
        self.updating_engine = true;
        let (tools, tx) = (self.tools.clone(), self.internal_tx.clone());
        tokio::spawn(async move {
            let result = tools::update_ytdlp(&tools).await;
            let _ = tx.send(Internal::EngineUpdated { result, announce });
        });
    }

    /// Look up the sponsor segments of the video that is starting and hand them to
    /// the player's helper script.
    fn find_sponsor_segments(&self) {
        // Only recorded YouTube videos have marked segments.
        let Some(video) = self.playlist.get(self.pos).filter(|v| !v.id.is_empty() && !v.live) else {
            return;
        };
        if self.mpv.is_none() || self.skip_script.is_none() || !self.store.get().skip_sponsors {
            return;
        }
        let (http, tx, session, video_id) = (self.http.clone(), self.internal_tx.clone(), self.session, video.id.clone());
        tokio::spawn(async move {
            let segments = sponsor::segments(&http, &video_id).await;
            if !segments.is_empty() {
                let _ = tx.send(Internal::Segments { session, video_id, segments });
            }
        });
    }

    fn handle_internal(&mut self, msg: Internal) {
        match msg {
            Internal::Details(stream) => {
                let mut changed = false;
                for video in self.playlist.iter_mut().filter(|v| v.key() == stream.key()) {
                    *video = stream.clone();
                    changed = true;
                }
                if changed {
                    self.push();
                }
            }
            Internal::Segments { session, video_id, segments } => {
                if let Some(mpv) = self.mpv.as_ref().filter(|_| session == self.session) {
                    log::info!("{} sponsor segment(s) to skip in {video_id}", segments.len());
                    let list = serde_json::to_string(&segments).unwrap_or_default();
                    mpv.command(json!(["script-message-to", sponsor::SCRIPT_NAME, "mabat-segments", video_id, list]));
                }
            }
            Internal::EngineUpdated { result, announce } => {
                self.updating_engine = false;
                match &result {
                    Ok(summary) => {
                        log::info!("video engine update: {summary}");
                        self.store.update(|s| s.engine_updated = now_unix());
                    }
                    Err(e) => log::warn!("video engine update failed: {e}"),
                }
                if announce {
                    self.ui.send(Event::EngineUpdated(result));
                }
            }
        }
    }

    /// Send the interface a fresh picture of the player.
    fn push(&mut self) {
        self.state.video = self.playlist.get(self.pos).cloned().or_else(|| {
            // While mpv is still starting there is no playlist yet.
            self.state.video.take().filter(|_| self.state.loading && self.mpv.is_none())
        });
        self.state.upcoming = self.upcoming().to_vec();
        self.state.has_previous = self.pos > 0;
        self.ui.send(Event::Player(self.state.clone()));
    }
}
