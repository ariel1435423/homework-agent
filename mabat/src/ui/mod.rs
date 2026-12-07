//! The window: app state, navigation, and the per-frame loop.

mod chrome;
mod images;
mod theme;
mod views;
mod widgets;

use std::{
    collections::HashMap,
    sync::{Arc, atomic::AtomicBool, mpsc::Receiver},
    time::{Duration, Instant},
};

use eframe::egui::{self, Key, Modifiers, PointerButton};
use tokio::sync::mpsc::UnboundedSender;

use crate::{
    backend::{Cmd, Event, PlayerState},
    config::{Paths, Settings, SettingsStore},
    library::Library,
    media::{Media, MediaKey},
    model::{Channel, Platform, Video, is_link},
    screens::{self, Screen},
    tools::Tools,
};
use images::Images;
use widgets::Action;

const SEARCH_PAGE: usize = 20;
const CHANNEL_PAGE: usize = 30;
/// The home page is refreshed when it is older than this.
const FEED_MAX_AGE: Duration = Duration::from_secs(15 * 60);
/// "Who is live" is checked again when it is older than this - but only while the
/// Live page is open, so nothing runs in the background for no reason.
const LIVE_MAX_AGE: Duration = Duration::from_secs(3 * 60);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum View {
    Home,
    Live,
    Search,
    Channel(String),
    Saved,
    History,
    Queue,
    Settings,
}

/// A list that is filled a page at a time.
#[derive(Default)]
struct Paged {
    videos: Vec<Video>,
    loading: bool,
    error: Option<String>,
    /// The last page came back short: there is no more to ask for.
    exhausted: bool,
}

impl Paged {
    fn apply(&mut self, first: usize, page_size: usize, result: Result<Vec<Video>, String>) {
        self.loading = false;
        match result {
            Ok(videos) => {
                self.error = None;
                self.exhausted = videos.len() < page_size;
                if first <= 1 {
                    self.videos.clear();
                }
                for video in videos {
                    if !self.videos.iter().any(|v| v.key() == video.key()) {
                        self.videos.push(video);
                    }
                }
            }
            Err(e) => self.error = Some(e),
        }
    }
}

#[derive(Default)]
struct SearchPage {
    input: String,
    /// What the results on screen are for.
    query: String,
    /// Only broadcasts that are on air now.
    live_only: bool,
    results: Paged,
}

#[derive(Default)]
struct ChannelPage {
    name: String,
    /// The first page has been asked for.
    asked: bool,
    list: Paged,
}

#[derive(Default)]
struct FeedPage {
    videos: Vec<Video>,
    loading: bool,
    failed: Vec<String>,
    /// The channel ids the feed was built from, and when.
    loaded: Option<(Vec<String>, Instant)>,
}

/// Broadcasts that are on air now, from the channels the user follows.
struct LivePage {
    streams: Vec<Video>,
    failed: Vec<String>,
    loading: bool,
    /// The channel ids that were checked, and when.
    loaded: Option<(Vec<String>, Instant)>,
    /// The "add a streamer" box.
    input: String,
    platform: Platform,
}

pub struct App {
    cmd: UnboundedSender<Cmd>,
    events: Receiver<Event>,
    images: Images,
    media: Media,
    paths: Paths,
    store: Arc<SettingsStore>,
    /// This frame's copy of the settings.
    settings: Settings,
    tools: Tools,
    library: Library,
    player: PlayerState,
    screens: Vec<Screen>,

    history: Vec<View>,
    history_pos: usize,
    search: SearchPage,
    channels: HashMap<String, ChannelPage>,
    feed: FeedPage,
    live: LivePage,

    /// Seek bar position while it is being dragged (0..=1).
    seek_drag: Option<f32>,
    focus_search: bool,
    toasts: Vec<(String, Instant)>,
    versions: Option<(Option<String>, Option<String>)>,
    engine_busy: bool,
    last_save: Instant,

    /// Test hook: save a picture of the window to this file, then close.
    screenshot: Option<(std::path::PathBuf, Instant)>,
    screenshot_asked: bool,
    screenshot_done: Arc<AtomicBool>,
}

impl App {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        runtime: &tokio::runtime::Handle,
        paths: Paths,
        settings: Settings,
    ) -> Self {
        theme::apply(&cc.egui_ctx);
        let tools = Tools::find();
        log::info!("mpv: {:?}, yt-dlp: {:?}", tools.mpv, tools.ytdlp);
        let store = Arc::new(SettingsStore::new(paths.clone(), settings.clone()));
        // The player loads this small script to jump over sponsor segments.
        let script = paths.skip_script();
        let skip_script = match std::fs::write(&script, crate::sponsor::SCRIPT) {
            Ok(()) => Some(script.to_string_lossy().into_owned()),
            Err(e) => {
                log::warn!("could not write {}: {e}", script.display());
                None
            }
        };
        let (cmd, events) =
            crate::backend::spawn(runtime, cc.egui_ctx.clone(), tools.clone(), store.clone(), skip_script);
        let mut app = Self {
            cmd,
            events,
            images: Images::new(cc.egui_ctx.clone(), runtime),
            media: Media::new(cc, cc.egui_ctx.clone()),
            library: Library::load(paths.library_file()),
            paths,
            store,
            player: PlayerState::idle(settings.volume, settings.fullscreen),
            settings,
            tools,
            screens: screens::list(),
            history: vec![View::Home],
            history_pos: 0,
            search: SearchPage::default(),
            channels: HashMap::new(),
            feed: FeedPage::default(),
            live: LivePage {
                streams: Vec::new(),
                failed: Vec::new(),
                loading: false,
                loaded: None,
                input: String::new(),
                platform: Platform::Twitch,
            },
            seek_drag: None,
            focus_search: false,
            toasts: Vec::new(),
            versions: None,
            engine_busy: false,
            last_save: Instant::now(),
            screenshot: None,
            screenshot_asked: false,
            screenshot_done: Default::default(),
        };
        app.run_test_hooks();
        app.ensure_loaded();
        // One look at who is on air, so the sidebar can show it from the start.
        if !app.live.loading && app.live.loaded.is_none() {
            app.load_live();
        }
        app
    }

    /// `MABAT_AUTO` drives the app without a person (used to check it end to end):
    /// `search:<words>`, `live-search:<words>`, `channel:<id>`, `follow:<channel link>`,
    /// `play:<link or file>`, `queue:<link or file>`, `view:<name>`.
    /// `MABAT_SHOT=<file.png>` saves a picture after `MABAT_SHOT_AFTER` seconds and quits.
    fn run_test_hooks(&mut self) {
        if let Ok(auto) = std::env::var("MABAT_AUTO") {
            for step in auto.split(';') {
                match step.split_once(':') {
                    Some(("search", query)) => {
                        self.search.input = query.to_string();
                        self.submit_search();
                    }
                    Some(("live-search", query)) => {
                        self.search.input = query.to_string();
                        self.search.live_only = true;
                        self.submit_search();
                    }
                    Some(("channel", id)) => self.open(View::Channel(id.to_string())),
                    Some(("follow", link)) => {
                        if let Some(mut channel) = Channel::from_link(link) {
                            if channel.name.is_empty() {
                                channel.name.clone_from(&channel.id);
                            }
                            if !self.library.follows(&channel.id) {
                                self.library.toggle_follow(&channel);
                            }
                        }
                    }
                    Some(("play", link)) => self.apply(Action::Play(Video::from_link(link))),
                    Some(("queue", link)) => self.apply(Action::Enqueue(Video::from_link(link))),
                    Some(("view", name)) => self.open(match name {
                        "live" => View::Live,
                        "saved" => View::Saved,
                        "history" => View::History,
                        "queue" => View::Queue,
                        "settings" => View::Settings,
                        _ => View::Home,
                    }),
                    _ => {}
                }
            }
        }
        if let Some(path) = std::env::var_os("MABAT_SHOT") {
            let wait = std::env::var("MABAT_SHOT_AFTER").ok().and_then(|s| s.parse().ok()).unwrap_or(8.0);
            self.screenshot = Some((path.into(), Instant::now() + Duration::from_secs_f64(wait)));
        }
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

    /// Change a setting and save it.
    fn set(&mut self, change: impl FnOnce(&mut Settings)) {
        self.store.update(change);
        self.settings = self.store.get();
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
        }
        self.ensure_loaded();
    }

    fn go_back(&mut self) {
        if self.history_pos > 0 {
            self.history_pos -= 1;
            self.ensure_loaded();
        }
    }

    fn go_forward(&mut self) {
        if self.history_pos + 1 < self.history.len() {
            self.history_pos += 1;
            self.ensure_loaded();
        }
    }

    /// Ask the backend for whatever the current view shows, unless we have it.
    fn ensure_loaded(&mut self) {
        match self.view().clone() {
            View::Home => {
                let ids = self.feed_channel_ids();
                let fresh = matches!(&self.feed.loaded, Some((loaded, at)) if *loaded == ids && at.elapsed() < FEED_MAX_AGE);
                if !fresh && !self.feed.loading {
                    self.load_feed();
                }
            }
            View::Live => self.refresh_live_if_stale(),
            View::Channel(id) => {
                let page = self.channels.entry(id.clone()).or_default();
                if !page.asked && !page.list.loading {
                    page.asked = true;
                    page.list.loading = true;
                    let channel = Channel { id, name: page.name.clone() };
                    self.send(Cmd::LoadChannel { channel, first: 1, last: CHANNEL_PAGE });
                }
            }
            View::Settings => {
                if self.versions.is_none() {
                    self.versions = Some((None, None));
                    self.send(Cmd::LoadVersions);
                }
                self.screens = screens::list();
            }
            _ => {}
        }
    }

    /// The channels that have a feed of new videos (the YouTube ones).
    fn feed_channels(&self) -> Vec<Channel> {
        self.library.channels.iter().filter(|c| c.platform() == Platform::YouTube).cloned().collect()
    }

    fn feed_channel_ids(&self) -> Vec<String> {
        self.feed_channels().into_iter().map(|c| c.id).collect()
    }

    /// Check who is on air, if the last look is old or the followed channels changed.
    fn refresh_live_if_stale(&mut self) {
        let ids: Vec<String> = self.library.channels.iter().map(|c| c.id.clone()).collect();
        let fresh = matches!(&self.live.loaded, Some((loaded, at)) if *loaded == ids && at.elapsed() < LIVE_MAX_AGE);
        if !fresh && !self.live.loading {
            self.load_live();
        }
    }

    fn load_live(&mut self) {
        let channels = self.library.channels.clone();
        let ids = channels.iter().map(|c| c.id.clone()).collect();
        self.live.loaded = Some((ids, Instant::now()));
        if channels.is_empty() {
            self.live.streams.clear();
            self.live.failed.clear();
            return;
        }
        self.live.loading = true;
        self.send(Cmd::LoadLive(channels));
    }

    /// Is this followed channel broadcasting, as far as we know?
    fn is_live(&self, channel_id: &str) -> bool {
        self.live.streams.iter().any(|s| s.channel_id == channel_id)
    }

    /// The Live page's "add a streamer" box: a name or a link.
    fn add_streamer(&mut self) {
        let text = self.live.input.trim().to_string();
        if text.is_empty() {
            return;
        }
        let channel = if text.starts_with("http://") || text.starts_with("https://") {
            Channel::from_link(&text)
        } else {
            Channel::streamer(self.live.platform, &text)
        };
        match channel {
            // A YouTube channel needs its page read first to learn its name and id.
            Some(channel) if channel.platform() == Platform::YouTube => {
                self.live.input.clear();
                self.apply(Action::OpenChannel(channel));
                self.toast("Press Follow to add this channel");
            }
            Some(channel) => {
                self.live.input.clear();
                if self.library.follows(&channel.id) {
                    self.toast(format!("Already following {}", channel.name));
                } else {
                    self.toggle_follow(&channel);
                }
            }
            None => self.toast("That does not look like a streamer's name or channel link"),
        }
    }

    fn load_feed(&mut self) {
        let channels = self.feed_channels();
        let ids = channels.iter().map(|c| c.id.clone()).collect();
        self.feed.loaded = Some((ids, Instant::now()));
        if channels.is_empty() {
            self.feed.videos.clear();
            self.feed.failed.clear();
            return;
        }
        self.feed.loading = true;
        self.send(Cmd::LoadFeed(channels));
    }

    /// Load the current view again from the network.
    fn reload(&mut self) {
        match self.view().clone() {
            View::Home => self.load_feed(),
            View::Live => self.load_live(),
            View::Search => {
                if !self.search.query.is_empty() {
                    self.search.input = self.search.query.clone();
                    self.search.query.clear();
                    self.submit_search();
                }
            }
            View::Channel(id) => {
                if let Some(page) = self.channels.get_mut(&id) {
                    page.asked = false;
                    page.list = Paged::default();
                }
                self.ensure_loaded();
            }
            _ => {}
        }
    }

    /// Enter was pressed in the search box: open a link, or search for the words.
    fn submit_search(&mut self) {
        let text = self.search.input.trim().to_string();
        if text.is_empty() {
            return;
        }
        if is_link(&text) {
            self.search.input.clear();
            // A link to a YouTube channel opens the channel; any other link plays.
            match Channel::from_link(&text).filter(|c| c.platform() == Platform::YouTube) {
                Some(channel) => self.apply(Action::OpenChannel(channel)),
                None => self.apply(Action::Play(Video::from_link(&text))),
            }
            return;
        }
        self.open(View::Search);
        if text != self.search.query {
            self.search.query = text.clone();
            self.search.results = Paged {
                loading: true,
                ..Default::default()
            };
            self.send(Cmd::Search {
                query: text,
                live_only: self.search.live_only,
                first: 1,
                last: SEARCH_PAGE,
            });
        }
    }

    /// Switch the search between all videos and live broadcasts only.
    fn set_search_live(&mut self, live_only: bool) {
        if self.search.live_only != live_only {
            self.search.live_only = live_only;
            if !self.search.query.is_empty() {
                self.search.input = std::mem::take(&mut self.search.query);
                self.submit_search();
            }
        }
    }

    fn more_search_results(&mut self) {
        let have = self.search.results.videos.len();
        // Ask by position, rounded to whole pages, so a short page is noticed.
        let first = have / SEARCH_PAGE * SEARCH_PAGE + 1;
        self.search.results.loading = true;
        self.send(Cmd::Search {
            query: self.search.query.clone(),
            live_only: self.search.live_only,
            first,
            last: first + SEARCH_PAGE - 1,
        });
    }

    fn more_channel_videos(&mut self, id: &str) {
        if let Some(page) = self.channels.get_mut(id) {
            let first = page.list.videos.len() / CHANNEL_PAGE * CHANNEL_PAGE + 1;
            page.list.loading = true;
            let cmd = Cmd::LoadChannel {
                channel: Channel { id: id.to_string(), name: page.name.clone() },
                first,
                last: first + CHANNEL_PAGE - 1,
            };
            self.send(cmd);
        }
    }

    // ---- actions -------------------------------------------------------

    fn apply(&mut self, action: Action) {
        match action {
            Action::Play(video) => {
                let start = self.library.resume_point(&video);
                self.send(Cmd::Play { video, start });
            }
            Action::PlayNext(video) => {
                if self.player.video.is_some() {
                    self.toast("Playing next");
                }
                self.send(Cmd::PlayNext(video));
            }
            Action::Enqueue(video) => {
                if self.player.video.is_some() {
                    self.toast("Added to the queue");
                }
                self.send(Cmd::Enqueue(video));
            }
            Action::ToggleSaved(video) => {
                let saved = self.library.toggle_saved(&video);
                self.toast(if saved { "Saved for later" } else { "Removed from Saved" });
            }
            Action::OpenChannel(channel) => {
                let page = self.channels.entry(channel.id.clone()).or_default();
                if page.name.is_empty() {
                    page.name = channel.name;
                }
                self.open(View::Channel(channel.id));
            }
            Action::Forget(video) => self.library.forget(&video),
            Action::JumpTo(i) => self.send(Cmd::JumpTo(i)),
            Action::RemoveQueued(i) => self.send(Cmd::RemoveQueued(i)),
        }
    }

    fn toggle_follow(&mut self, channel: &Channel) {
        let following = self.library.toggle_follow(channel);
        self.toast(if following {
            format!("Following {}", channel.name)
        } else {
            format!("No longer following {}", channel.name)
        });
        // The home page and the live list are out of date now.
        self.feed.loaded = None;
        self.live.loaded = None;
        self.live.streams.retain(|s| self.library.follows(&s.channel_id));
        if *self.view() == View::Live {
            self.refresh_live_if_stale();
        }
    }

    /// A channel that was opened by its `@handle` turned out to have this id.
    fn rename_channel_page(&mut self, old: &str, new: &str) {
        if let Some(page) = self.channels.remove(old) {
            self.channels.insert(new.to_string(), page);
        }
        for view in &mut self.history {
            if *view == View::Channel(old.to_string()) {
                *view = View::Channel(new.to_string());
            }
        }
    }

    // ---- events from the backend ---------------------------------------

    fn drain_events(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            self.handle_event(event);
        }
    }

    fn handle_event(&mut self, event: Event) {
        match event {
            Event::Search { query, live_only, first, result } => {
                if query == self.search.query && live_only == self.search.live_only {
                    self.search.results.apply(first, SEARCH_PAGE, result);
                }
            }
            Event::Channel { mut id, first, result } => {
                let (real_id, name, videos) = match result {
                    Ok(loaded) => (loaded.id, loaded.name, Ok(loaded.videos)),
                    Err(e) => (String::new(), String::new(), Err(e)),
                };
                if !real_id.is_empty() && real_id != id {
                    self.rename_channel_page(&id, &real_id);
                    id = real_id;
                }
                let page = self.channels.entry(id.clone()).or_default();
                page.asked = true;
                if !name.is_empty() {
                    page.name.clone_from(&name);
                    // Keep the sidebar's name for this channel up to date.
                    self.library.rename_channel(&id, &name);
                }
                page.list.apply(first, CHANNEL_PAGE, videos);
            }
            Event::Live { streams, failed } => {
                self.live.loading = false;
                // Learn the streamers' proper names ("somebody" -> "SomeBody").
                for stream in &streams {
                    if !stream.channel.is_empty() {
                        self.library.rename_channel(&stream.channel_id, &stream.channel);
                    }
                }
                self.live.streams = streams;
                self.live.failed = failed;
            }
            Event::Feed { videos, failed } => {
                self.feed.loading = false;
                // The feed knows what each channel is called.
                for video in &videos {
                    if !video.channel.is_empty() {
                        self.library.rename_channel(&video.channel_id, &video.channel);
                    }
                }
                self.feed.videos = videos;
                self.feed.failed = failed;
            }
            Event::Player(state) => {
                if let Some(video) = &state.video
                    && !state.loading
                {
                    self.library.record(video, state.position_now() as u32);
                }
                self.media.update(&state);
                self.player = state;
            }
            Event::Versions { mpv, ytdlp } => self.versions = Some((mpv, ytdlp)),
            Event::EngineUpdated(result) => {
                self.engine_busy = false;
                match result {
                    Ok(summary) => self.toast(summary),
                    Err(e) => self.toast(format!("Update failed: {e}")),
                }
                self.send(Cmd::LoadVersions);
            }
            Event::Toast(message) => self.toast(message),
        }
    }

    // ---- keyboard ------------------------------------------------------

    fn handle_input(&mut self, ctx: &egui::Context) {
        for key in self.media.poll() {
            self.send(match key {
                MediaKey::Toggle => Cmd::TogglePause,
                MediaKey::Play => Cmd::Resume,
                MediaKey::Pause => Cmd::Pause,
                MediaKey::Next => Cmd::Next,
                MediaKey::Previous => Cmd::Prev,
                MediaKey::Stop => Cmd::Stop,
                MediaKey::Seek(seconds) => Cmd::Seek(seconds),
            });
        }
        let typing = ctx.egui_wants_keyboard_input();
        let plain = |i: &egui::InputState, key: Key| !typing && i.modifiers.is_none() && i.key_pressed(key);
        let keys = ctx.input_mut(|i| {
            (
                plain(i, Key::Space),
                i.consume_key(Modifiers::COMMAND, Key::K) || i.consume_key(Modifiers::COMMAND, Key::L),
                i.consume_key(Modifiers::COMMAND, Key::R) || i.key_pressed(Key::F5),
                i.consume_key(Modifiers::ALT, Key::ArrowLeft) || i.pointer.button_pressed(PointerButton::Extra1),
                i.consume_key(Modifiers::ALT, Key::ArrowRight) || i.pointer.button_pressed(PointerButton::Extra2),
                !typing && i.consume_key(Modifiers::COMMAND, Key::ArrowLeft),
                !typing && i.consume_key(Modifiers::COMMAND, Key::ArrowRight),
                plain(i, Key::ArrowLeft),
                plain(i, Key::ArrowRight),
                plain(i, Key::F),
                plain(i, Key::M),
            )
        });
        let (space, find, reload, back, forward, previous, next, rewind, skip, fullscreen, mute) = keys;
        if space {
            self.send(Cmd::TogglePause);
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
        if previous {
            self.send(Cmd::Prev);
        }
        if next {
            self.send(Cmd::Next);
        }
        if rewind || skip {
            let step = if skip { 10.0 } else { -10.0 };
            self.send(Cmd::Seek(self.player.position_now() + step));
        }
        if fullscreen && self.player.video.is_some() {
            self.send(Cmd::SetFullscreen(!self.player.fullscreen));
        }
        if mute {
            self.send(Cmd::ToggleMute);
        }
    }

    fn handle_screenshot(&mut self, ctx: &egui::Context) {
        let Some((path, when)) = &self.screenshot else { return };
        if self.screenshot_done.load(std::sync::atomic::Ordering::Relaxed) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(100));
        if Instant::now() >= *when && !self.screenshot_asked {
            self.screenshot_asked = true;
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

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.settings = self.store.get();
        self.images.begin_frame();
        self.drain_events();
        self.handle_input(&ctx);

        if self.tools.missing().is_empty() {
            self.main_layout(ui);
        } else {
            self.setup_screen(ui);
        }
        self.paint_toasts(&ctx);
        self.handle_screenshot(&ctx);

        if self.last_save.elapsed() > Duration::from_secs(10) {
            self.last_save = Instant::now();
            self.library.save_if_changed();
        }
        // Keep the list of broadcasts current while it is being looked at.
        if *self.view() == View::Live {
            self.refresh_live_if_stale();
            ctx.request_repaint_after(Duration::from_secs(30));
        }
        // The seek bar is the only thing that moves by itself. Tick slowly, and
        // slower still when the window is in the background.
        if self.player.playing {
            let focused = ctx.input(|i| i.focused);
            ctx.request_repaint_after(Duration::from_millis(if focused { 1000 } else { 5000 }));
        }
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        theme::BG.to_normalized_gamma_f32()
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.library.save_if_changed();
        // Closing Mabat closes the video too: wait a moment for the player to go.
        let (done, wait) = std::sync::mpsc::channel();
        self.send(Cmd::Shutdown(done));
        let _ = wait.recv_timeout(Duration::from_millis(800));
    }
}
