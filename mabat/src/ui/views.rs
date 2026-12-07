//! The pages shown in the middle of the window.

use eframe::egui::{self, Frame, Label, Margin, RichText, ScrollArea, Ui};

use super::chrome::text_box;

use super::{
    App, View,
    chrome::QUALITIES,
    theme,
    widgets::{self, Action, Env, GridKind},
};
use crate::{
    backend::Cmd,
    model::{Channel, Platform, Video, login_of, now_unix, page_url, platform_of},
};

/// Something a page wants done that is not a card action.
enum PageAction {
    Card(Action),
    MoreSearch,
    MoreChannel(String),
    ToggleFollow(Channel),
    ClearHistory,
    ClearQueue,
    Reload,
    /// Follow the streamer typed on the Live page.
    AddStreamer,
    /// Search all videos, or only broadcasts that are on air.
    SearchLive(bool),
    Open(View),
}

fn heading(ui: &mut Ui, text: &str) {
    ui.add(Label::new(RichText::new(text).size(26.0).strong()).truncate());
    ui.add_space(8.0);
}

fn section(ui: &mut Ui, text: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(text).size(17.0).strong());
    ui.add_space(4.0);
}

fn note(ui: &mut Ui, text: &str) {
    ui.add(Label::new(RichText::new(text).color(theme::DIM)).wrap());
}

fn loading(ui: &mut Ui, text: &str) {
    ui.horizontal(|ui| {
        ui.spinner();
        ui.label(RichText::new(text).color(theme::DIM));
    });
}

/// A red line with a "Try again" button; returns true when it is pressed.
fn error_line(ui: &mut Ui, error: &str) -> bool {
    let mut retry = false;
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(error).color(theme::DANGER));
        retry = ui.button("Try again").clicked();
    });
    ui.add_space(6.0);
    retry
}

impl App {
    pub(super) fn content(&mut self, ui: &mut Ui) {
        let view = self.view().clone();
        let mut pending = None;
        ScrollArea::vertical()
            .id_salt(format!("{view:?}"))
            .auto_shrink(false)
            .show(ui, |ui| {
                Frame::new()
                    .inner_margin(Margin { left: 16, right: 20, top: 4, bottom: 24 })
                    .show(ui, |ui| {
                        pending = match &view {
                            View::Home => self.home_page(ui),
                            View::Live => self.live_page(ui),
                            View::Search => self.search_page(ui),
                            View::Channel(id) => self.channel_page(ui, id),
                            View::Saved => self.saved_page(ui),
                            View::History => self.history_page(ui),
                            View::Queue => self.queue_page(ui),
                            View::Settings => {
                                self.settings_page(ui);
                                None
                            }
                        };
                    });
            });
        match pending {
            Some(PageAction::Card(action)) => self.apply(action),
            Some(PageAction::MoreSearch) => self.more_search_results(),
            Some(PageAction::MoreChannel(id)) => self.more_channel_videos(&id),
            Some(PageAction::ToggleFollow(channel)) => self.toggle_follow(&channel),
            Some(PageAction::ClearHistory) => self.library.clear_history(),
            Some(PageAction::ClearQueue) => self.send(Cmd::ClearQueue),
            Some(PageAction::Reload) => self.reload(),
            Some(PageAction::AddStreamer) => self.add_streamer(),
            Some(PageAction::SearchLive(live_only)) => self.set_search_live(live_only),
            Some(PageAction::Open(view)) => {
                if view == View::Search {
                    self.focus_search = true;
                }
                self.open(view);
            }
            None => {}
        }
    }

    /// Draw a grid of cards with the app state the cards need.
    fn grid(&mut self, ui: &mut Ui, videos: &[Video], kind: GridKind, max_rows: Option<usize>, salt: &str) -> Option<PageAction> {
        let mut env = Env {
            images: &mut self.images,
            library: &self.library,
            now_playing: self.player.video.as_ref().map(|v| v.key()),
            now: now_unix(),
        };
        widgets::video_grid(ui, &mut env, videos, kind, max_rows, salt).map(PageAction::Card)
    }

    fn home_page(&mut self, ui: &mut Ui) -> Option<PageAction> {
        let mut pending = None;
        heading(ui, "Home");

        let unfinished: Vec<Video> = self
            .library
            .history
            .iter()
            .filter(|w| self.library.resume_point(&w.video).is_some())
            .take(12)
            .map(|w| w.video.clone())
            .collect();
        if !unfinished.is_empty() {
            section(ui, "Continue watching");
            pending = pending.or(self.grid(ui, &unfinished, GridKind::History, Some(1), "continue"));
        }

        if !self.live.streams.is_empty() {
            section(ui, "On air now");
            let streams = self.live.streams.clone();
            pending = pending.or(self.grid(ui, &streams, GridKind::Normal, Some(1), "home-live"));
        }

        let has_feed = self.library.channels.iter().any(|c| c.platform() == Platform::YouTube);
        if !has_feed {
            if unfinished.is_empty() && self.live.streams.is_empty() {
                ui.add_space(30.0);
                ui.label(RichText::new("Search for something to watch").size(18.0));
                ui.add_space(4.0);
                note(ui, "Type in the box above, or paste a video link. The video opens full screen on your other screen.");
                ui.add_space(10.0);
                note(ui, "Follow a channel (open it and press Follow) and its new videos will be listed here.");
            } else {
                section(ui, "New from channels you follow");
                note(ui, "You are not following any channel yet. Open a channel and press Follow.");
            }
            return pending;
        }

        section(ui, "New from channels you follow");
        if !self.feed.failed.is_empty() {
            let text = format!("Could not reach: {}", self.feed.failed.join(", "));
            if error_line(ui, &text) {
                pending = Some(PageAction::Reload);
            }
        }
        if self.feed.loading && self.feed.videos.is_empty() {
            loading(ui, "Looking for new videos…");
        } else if self.feed.videos.is_empty() && self.feed.failed.is_empty() {
            note(ui, "Nothing new yet.");
        }
        let videos = std::mem::take(&mut self.feed.videos);
        pending = pending.or(self.grid(ui, &videos, GridKind::Normal, None, "feed"));
        self.feed.videos = videos;
        pending
    }

    fn search_page(&mut self, ui: &mut Ui) -> Option<PageAction> {
        let mut pending = None;
        let live_only = self.search.live_only;
        let chips = |ui: &mut Ui, pending: &mut Option<PageAction>| {
            ui.horizontal(|ui| {
                if ui.selectable_label(!live_only, "Videos").clicked() {
                    *pending = Some(PageAction::SearchLive(false));
                }
                if ui
                    .selectable_label(live_only, "Live now")
                    .on_hover_text("Only YouTube broadcasts that are on air right now")
                    .clicked()
                {
                    *pending = Some(PageAction::SearchLive(true));
                }
            });
            ui.add_space(8.0);
        };
        if self.search.query.is_empty() {
            heading(ui, "Search");
            chips(ui, &mut pending);
            note(ui, "Type in the box above and press Enter. You can also paste a link: a video, a YouTube channel, or a Twitch or Kick streamer.");
            return pending;
        }
        heading(ui, &format!("Results for \u{201c}{}\u{201d}", self.search.query));
        chips(ui, &mut pending);
        if let Some(error) = &self.search.results.error
            && error_line(ui, error)
        {
            pending = Some(PageAction::Reload);
        }
        if self.search.results.loading && self.search.results.videos.is_empty() {
            loading(ui, "Searching…");
        } else if self.search.results.videos.is_empty() && self.search.results.error.is_none() {
            note(ui, if live_only { "Nobody is broadcasting about this right now." } else { "Nothing found." });
        }
        let videos = std::mem::take(&mut self.search.results.videos);
        pending = pending.or(self.grid(ui, &videos, GridKind::Normal, None, "search"));
        self.search.results.videos = videos;

        let results = &self.search.results;
        if !results.videos.is_empty() {
            if results.loading {
                loading(ui, "Loading more…");
            } else if !results.exhausted && ui.button("Show more results").clicked() {
                pending = Some(PageAction::MoreSearch);
            }
        }
        pending
    }

    fn channel_page(&mut self, ui: &mut Ui, id: &str) -> Option<PageAction> {
        let mut pending = None;
        let platform = platform_of(id);
        let mut name = self.channels.get(id).map(|p| p.name.clone()).unwrap_or_default();
        if name.is_empty() && platform != Platform::YouTube {
            name = login_of(id).to_string();
        }
        heading(ui, if name.is_empty() { "Channel" } else { &name });
        ui.horizontal(|ui| {
            let following = self.library.follows(id);
            let clicked = if following {
                ui.button("Following").on_hover_text("Stop following").clicked()
            } else {
                widgets::primary_button(ui, "Follow").clicked()
            };
            if clicked && !name.is_empty() {
                pending = Some(PageAction::ToggleFollow(Channel {
                    id: id.to_string(),
                    name: name.clone(),
                }));
            }
            if ui.button("Open in browser").clicked() {
                let _ = open::that(page_url(id));
            }
            if platform != Platform::YouTube {
                ui.label(RichText::new(format!("{} streamer", platform.name())).color(theme::FAINT));
            }
        });
        ui.add_space(12.0);

        let (videos, is_loading, exhausted, error) = match self.channels.get_mut(id) {
            Some(page) => (
                std::mem::take(&mut page.list.videos),
                page.list.loading,
                page.list.exhausted,
                page.list.error.clone(),
            ),
            None => (Vec::new(), true, false, None),
        };
        if let Some(error) = &error
            && error_line(ui, error)
        {
            pending = Some(PageAction::Reload);
        }
        if is_loading && videos.is_empty() {
            loading(ui, if platform == Platform::YouTube { "Loading videos…" } else { "Checking whether they are on air…" });
        } else if videos.is_empty() && error.is_none() {
            if platform == Platform::YouTube {
                note(ui, "This channel has no videos.");
            } else {
                note(ui, "Not broadcasting right now. Follow them and they will show up on the Live page when they are.");
                ui.add_space(6.0);
                if ui.button("Check again").clicked() {
                    pending = Some(PageAction::Reload);
                }
            }
        }
        pending = pending.or(self.grid(ui, &videos, GridKind::Normal, None, "channel"));
        if !videos.is_empty() {
            if is_loading {
                loading(ui, "Loading more…");
            } else if !exhausted && ui.button("Show more videos").clicked() {
                pending = Some(PageAction::MoreChannel(id.to_string()));
            }
        }
        if let Some(page) = self.channels.get_mut(id) {
            page.list.videos = videos;
        }
        pending
    }

    fn live_page(&mut self, ui: &mut Ui) -> Option<PageAction> {
        let mut pending = None;
        heading(ui, "Live");
        note(ui, "Who is on air right now among the channels you follow - YouTube, Twitch and Kick in one place.");
        ui.add_space(10.0);

        // Add a streamer by name or link.
        ui.horizontal(|ui| {
            for platform in [Platform::Twitch, Platform::Kick] {
                if ui.selectable_label(self.live.platform == platform, platform.name()).clicked() {
                    self.live.platform = platform;
                }
            }
            ui.add_space(4.0);
            let hint = format!("{} streamer's name, or any channel link", self.live.platform.name());
            let response = text_box(ui, &mut self.live.input, &hint, 280.0);
            let entered = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if widgets::primary_button(ui, "Follow").clicked() || entered {
                pending = Some(PageAction::AddStreamer);
            }
        });
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.label(RichText::new("For YouTube: search for the channel, open it and press Follow, or").small().color(theme::FAINT));
            if ui.link(RichText::new("find broadcasts that are on air now").small()).clicked() {
                pending = Some(PageAction::SearchLive(true));
            }
        });
        if matches!(pending, Some(PageAction::SearchLive(_))) {
            // Go to the search page with the "Live now" filter on.
            self.search.live_only = true;
            return Some(PageAction::Open(View::Search));
        }
        ui.add_space(8.0);

        if self.library.channels.is_empty() {
            ui.add_space(16.0);
            ui.label(RichText::new("You are not following anyone yet").size(18.0));
            ui.add_space(4.0);
            note(ui, "Add a Twitch or Kick streamer above, or follow a YouTube channel. Whenever one of them goes live, the broadcast appears here.");
            return pending;
        }

        ui.horizontal(|ui| {
            ui.label(RichText::new("On air now").size(17.0).strong());
            if self.live.loading {
                ui.spinner();
            } else if ui.button("Check again").clicked() {
                pending = Some(PageAction::Reload);
            }
            if let Some((_, at)) = &self.live.loaded
                && !self.live.loading
            {
                let minutes = at.elapsed().as_secs() / 60;
                let when = if minutes == 0 { "checked just now".to_string() } else { format!("checked {minutes} min ago") };
                ui.label(RichText::new(when).small().color(theme::FAINT));
            }
        });
        ui.add_space(4.0);
        if !self.live.failed.is_empty() {
            let text = format!("Could not check: {}", self.live.failed.join(", "));
            if error_line(ui, &text) {
                pending = Some(PageAction::Reload);
            }
        }
        if self.live.streams.is_empty() {
            if self.live.loading {
                loading(ui, "Checking who is on air…");
            } else {
                note(ui, "Nobody you follow is on air right now.");
            }
        }
        let streams = self.live.streams.clone();
        pending = pending.or(self.grid(ui, &streams, GridKind::Normal, None, "live"));

        let quiet: Vec<&str> = self
            .library
            .channels
            .iter()
            .filter(|c| !self.is_live(&c.id) && !self.live.failed.contains(&c.name))
            .map(|c| c.name.as_str())
            .collect();
        if !quiet.is_empty() && !(self.live.loading && self.live.streams.is_empty()) {
            ui.add_space(4.0);
            ui.add(Label::new(RichText::new(format!("Not on air: {}", quiet.join(", "))).small().color(theme::FAINT)).wrap());
        }
        pending
    }

    fn saved_page(&mut self, ui: &mut Ui) -> Option<PageAction> {
        heading(ui, "Saved");
        if self.library.saved.is_empty() {
            note(ui, "Right-click a video and choose \u{201c}Save for later\u{201d} to keep it here.");
            return None;
        }
        let videos = self.library.saved.clone();
        self.grid(ui, &videos, GridKind::Normal, None, "saved")
    }

    fn history_page(&mut self, ui: &mut Ui) -> Option<PageAction> {
        let mut pending = None;
        heading(ui, "History");
        if self.library.history.is_empty() {
            note(ui, "Videos you watch are listed here, on this computer only.");
            return None;
        }
        if ui.button("Clear history").clicked() {
            pending = Some(PageAction::ClearHistory);
        }
        ui.add_space(10.0);
        let videos: Vec<Video> = self.library.history.iter().map(|w| w.video.clone()).collect();
        pending.or(self.grid(ui, &videos, GridKind::History, None, "history"))
    }

    fn queue_page(&mut self, ui: &mut Ui) -> Option<PageAction> {
        let mut pending = None;
        heading(ui, "Queue");
        let Some(current) = self.player.video.clone() else {
            note(ui, "Nothing is playing. Start a video, then right-click others and choose \u{201c}Add to queue\u{201d}.");
            return None;
        };
        section(ui, "Now playing");
        let title = if current.title_is_placeholder() { "Loading…" } else { current.title.as_str() };
        ui.add(Label::new(RichText::new(title).color(theme::ACCENT)).truncate());
        if !current.channel.is_empty() {
            ui.label(RichText::new(&current.channel).color(theme::DIM));
        }
        ui.add_space(10.0);

        ui.horizontal(|ui| {
            ui.label(RichText::new("Up next").size(17.0).strong());
            if !self.player.upcoming.is_empty() && ui.button("Clear").clicked() {
                pending = Some(PageAction::ClearQueue);
            }
        });
        ui.add_space(4.0);
        if self.player.upcoming.is_empty() {
            note(ui, "The queue is empty. Right-click a video and choose \u{201c}Play next\u{201d} or \u{201c}Add to queue\u{201d}.");
            return pending;
        }
        let videos = self.player.upcoming.clone();
        pending.or(self.grid(ui, &videos, GridKind::Queue, None, "queue"))
    }

    fn settings_page(&mut self, ui: &mut Ui) {
        heading(ui, "Settings");
        let mut reload_player = false;

        section(ui, "Picture");
        ui.horizontal_wrapped(|ui| {
            for (lines, name) in QUALITIES {
                let selected = !self.settings.audio_only && self.settings.quality == lines;
                if ui.radio(selected, name).clicked() && !selected {
                    self.set(|s| {
                        s.quality = lines;
                        s.audio_only = false;
                    });
                    reload_player = true;
                }
            }
        });
        let mut efficient = self.settings.efficient;
        if ui.checkbox(&mut efficient, "Prefer video that the graphics card decodes by itself (H.264)").changed() {
            self.set(|s| s.efficient = efficient);
            reload_player = true;
        }
        let mut low_power = self.settings.low_power;
        if ui.checkbox(&mut low_power, "Light picture processing").changed() {
            self.set(|s| s.low_power = low_power);
            reload_player = true;
        }
        let mut audio_only = self.settings.audio_only;
        if ui.checkbox(&mut audio_only, "Sound only (no picture, no window)").changed() {
            self.set(|s| s.audio_only = audio_only);
            reload_player = true;
        }
        let mut skip_sponsors = self.settings.skip_sponsors;
        if ui
            .checkbox(&mut skip_sponsors, "Skip sponsor segments inside videos")
            .on_hover_text("Uses the community database SponsorBlock. Applies from the next video.")
            .changed()
        {
            self.set(|s| s.skip_sponsors = skip_sponsors);
        }
        ui.label(
            RichText::new("These keep the processor free. 720p or 480p is the lightest choice while a game is running.")
                .small()
                .color(theme::FAINT),
        );
        if reload_player {
            self.send(Cmd::ReloadPlayer);
        }

        section(ui, "Screen");
        note(ui, "Where the video opens:");
        if let Some(choice) = self.screen_choices(ui) {
            self.choose_screen(choice);
        }
        let mut fullscreen = self.player.fullscreen;
        if ui.checkbox(&mut fullscreen, "Open in full screen").changed() {
            self.send(Cmd::SetFullscreen(fullscreen));
        }

        section(ui, "Video engine");
        let (mpv, ytdlp) = self.versions.clone().unwrap_or_default();
        let or_unknown = |v: Option<String>| v.unwrap_or_else(|| "…".to_string());
        ui.label(format!("mpv {}   \u{b7}   yt-dlp {}", or_unknown(mpv), or_unknown(ytdlp)));
        if self.tools.ytdlp_is_bundled() {
            note(ui, "Video sites change often. If videos stop playing, update the engine. Mabat also does this by itself every few days.");
            ui.horizontal(|ui| {
                if ui.add_enabled(!self.engine_busy, egui::Button::new("Update video engine")).clicked() {
                    self.engine_busy = true;
                    self.send(Cmd::UpdateEngine);
                }
                if self.engine_busy {
                    ui.spinner();
                }
            });
        } else {
            note(ui, "yt-dlp was installed separately on this computer. If videos stop playing, update it the same way you installed it.");
        }

        section(ui, "Keyboard");
        egui::Grid::new("keys").num_columns(2).spacing([24.0, 4.0]).show(ui, |ui| {
            let rows = [
                ("In this window", ""),
                ("Space", "Play / pause"),
                ("\u{2190} / \u{2192}", "Back / forward 10 seconds"),
                ("Ctrl + \u{2190} / Ctrl + \u{2192}", "Previous / next video"),
                ("F", "Full screen on / off"),
                ("M", "Mute"),
                ("Ctrl + K", "Search"),
                ("Alt + \u{2190} / Alt + \u{2192}", "Back / forward a page"),
                ("Media keys", "Play, pause, next, previous - from any program"),
                ("In the video window", ""),
                ("Space", "Play / pause"),
                ("\u{2190} / \u{2192}", "Back / forward 5 seconds"),
                ("\u{2191} / \u{2193}", "Forward / back 1 minute"),
                ("F", "Full screen on / off"),
                ("9 / 0", "Volume down / up"),
                ("[ / ]", "Slower / faster"),
                ("Q", "Close the player"),
            ];
            for (key, what) in rows {
                if what.is_empty() {
                    ui.label(RichText::new(key).color(theme::FAINT));
                } else {
                    ui.label(key);
                    ui.label(RichText::new(what).color(theme::DIM));
                }
                ui.end_row();
            }
        });

        section(ui, "Files");
        ui.label(
            RichText::new(format!("Settings, history and log: {}", self.paths.config_dir.display())).color(theme::DIM),
        );
        ui.horizontal(|ui| {
            if ui.button("Open settings folder").clicked() {
                let _ = open::that(&self.paths.config_dir);
            }
            if ui.button("Open log file").clicked() {
                let _ = open::that(self.paths.log_file());
            }
        });

        ui.add_space(16.0);
        ui.label(
            RichText::new(format!(
                "Mabat {} - an independent project, not affiliated with YouTube, Google, Twitch or Kick. Video is played by mpv and found by yt-dlp.",
                env!("CARGO_PKG_VERSION")
            ))
            .small()
            .color(theme::FAINT),
        );
    }
}
