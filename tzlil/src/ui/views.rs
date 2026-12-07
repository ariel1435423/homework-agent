//! The pages shown in the middle of the window.

use eframe::egui::{
    self, Align, Frame, Label, Layout, Margin, RichText, ScrollArea, Sense, Ui, Vec2, vec2,
};

use super::{
    App, View,
    chrome::text_box,
    images::{Images, Size},
    theme,
    widgets::{self, Action, Card, Env, RowOptions},
};
use crate::{
    backend::{Cmd, Target},
    model::Track,
};

/// What a list wants done, plus the tracks it showed (filled in for "play").
type Pending = Option<(Action, Vec<Track>)>;

fn matches(track: &Track, needle: &str) -> bool {
    track.name.to_lowercase().contains(needle)
        || track.album.to_lowercase().contains(needle)
        || track.artists.iter().any(|a| a.name.to_lowercase().contains(needle))
}

/// Rows for `tracks`, narrowed down by the filter box.
fn list(ui: &mut Ui, env: &mut Env<'_>, tracks: &[Track], filter: &str, options: RowOptions, salt: &str) -> Pending {
    let needle = filter.trim().to_lowercase();
    let rows: Vec<&Track> = if needle.is_empty() {
        tracks.iter().collect()
    } else {
        tracks.iter().filter(|t| matches(t, &needle)).collect()
    };
    if rows.is_empty() && !tracks.is_empty() {
        ui.add_space(8.0);
        ui.label(RichText::new("Nothing matches the filter.").color(theme::DIM));
        return None;
    }
    let action = widgets::track_rows(ui, env, &rows, options, salt)?;
    let shown = if matches!(action, Action::PlayAt(_)) {
        rows.iter().map(|t| (*t).clone()).collect()
    } else {
        Vec::new()
    };
    Some((action, shown))
}

struct Header<'a> {
    kind: &'a str,
    title: &'a str,
    subtitle: &'a str,
    note: &'a str,
    image: Option<&'a str>,
    round: bool,
    can_play: bool,
}

enum HeaderClick {
    Play,
    Shuffle,
}

fn header(ui: &mut Ui, images: &mut Images, h: Header<'_>) -> Option<HeaderClick> {
    let mut clicked = None;
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(160.0), Sense::hover());
        widgets::cover(ui, images, rect, h.image, Size::Cover, h.round);
        ui.add_space(12.0);
        ui.vertical(|ui| {
            ui.add_space(10.0);
            ui.label(RichText::new(h.kind.to_uppercase()).size(11.0).color(theme::FAINT));
            ui.add(Label::new(RichText::new(h.title).size(30.0).strong()).truncate());
            if !h.subtitle.is_empty() {
                ui.add(Label::new(RichText::new(h.subtitle).color(theme::DIM)).truncate());
            }
            if !h.note.is_empty() {
                ui.add(Label::new(RichText::new(h.note).small().color(theme::FAINT)).truncate());
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.add_enabled_ui(h.can_play, |ui| {
                    if widgets::primary_button(ui, "  ▶  Play  ").clicked() {
                        clicked = Some(HeaderClick::Play);
                    }
                    if ui.button("Shuffle").clicked() {
                        clicked = Some(HeaderClick::Shuffle);
                    }
                });
            });
        });
    });
    ui.add_space(14.0);
    clicked
}

fn section(ui: &mut Ui, title: &str) {
    ui.add_space(14.0);
    ui.label(RichText::new(title).size(19.0).strong());
    ui.add_space(4.0);
}

fn loading(ui: &mut Ui, text: &str) {
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.spinner();
        ui.label(RichText::new(text).color(theme::DIM));
    });
}

fn count(n: usize, noun: &str) -> String {
    if n == 1 { format!("1 {noun}") } else { format!("{n} {noun}s") }
}

impl App {
    pub(super) fn content(&mut self, ui: &mut Ui) {
        let view = self.view().clone();
        ScrollArea::vertical()
            .id_salt(("page", &view))
            .auto_shrink(false)
            .show(ui, |ui| {
                Frame::new()
                    .inner_margin(Margin { left: 20, right: 20, top: 4, bottom: 24 })
                    .show(ui, |ui| match &view {
                        View::Home => self.home_page(ui),
                        View::Search => self.search_page(ui),
                        View::Liked => self.liked_page(ui),
                        View::Albums => self.albums_page(ui),
                        View::Artists => self.artists_page(ui),
                        View::Playlist(id) => self.playlist_page(ui, id),
                        View::Album(id) => self.album_page(ui, id),
                        View::Artist(id) => self.artist_page(ui, id),
                        View::Queue => self.queue_page(ui),
                        View::Settings => self.settings_page(ui),
                    });
            });
    }

    /// A red note with a retry button, when loading `target` failed.
    fn error_banner(&mut self, ui: &mut Ui, target: &Target) {
        let Some(message) = self.errors.get(target).cloned() else { return };
        let mut retry = false;
        Frame::new()
            .fill(egui::Color32::from_rgb(60, 24, 24))
            .corner_radius(8)
            .inner_margin(Margin::same(10))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.add(Label::new(RichText::new(message).color(theme::DANGER)).wrap());
                    retry = ui.button("Try again").clicked();
                });
            });
        ui.add_space(8.0);
        if retry {
            self.reload();
        }
    }

    /// Start a whole list, honouring the shuffle switch.
    fn play_all(&mut self, tracks: Vec<Track>, context: &str, shuffle: bool) {
        if tracks.is_empty() {
            return;
        }
        if shuffle && !self.playback.shuffle {
            self.playback.shuffle = true;
            self.send(Cmd::SetShuffle(true));
        }
        let index = if self.playback.shuffle { fastrand::usize(..tracks.len()) } else { 0 };
        self.queue_context = context.to_string();
        self.send(Cmd::Play { tracks, index, context: context.to_string() });
    }

    fn finish(&mut self, pending: Pending, context: &str) {
        if let Some((action, tracks)) = pending {
            self.apply(action, tracks, context);
        }
    }

    // ---- home ----------------------------------------------------------

    fn home_page(&mut self, ui: &mut Ui) {
        ui.add_space(6.0);
        let hello = if self.user.is_empty() { "Welcome".to_string() } else { format!("Hi, {}", self.user) };
        ui.label(RichText::new(hello).size(28.0).strong());
        self.error_banner(ui, &Target::Home);

        let mut pending: Pending = None;
        let mut context = "";
        match &self.home {
            None => {
                if !self.errors.contains_key(&Target::Home) {
                    loading(ui, "Loading your music…");
                }
            }
            Some((top, recent)) => {
                let mut env = Env {
                    images: &mut self.images,
                    liked: &self.liked_ids,
                    now_playing: self.playback.track.as_ref().map(|t| t.id.as_str()),
                    is_playing: self.playback.playing,
                    playlists: &self.playlists.items,
                };
                if top.is_empty() && recent.is_empty() {
                    ui.add_space(12.0);
                    ui.label(RichText::new("Nothing here yet. Pick a playlist on the left, or search for something.").color(theme::DIM));
                }
                if !recent.is_empty() {
                    section(ui, "Recently played");
                    if let Some(p) = list(ui, &mut env, recent, "", RowOptions::default(), "recent") {
                        pending = Some(p);
                        context = "Recently played";
                    }
                }
                if !top.is_empty() {
                    section(ui, "Your top songs this month");
                    if let Some(p) = list(ui, &mut env, top, "", RowOptions::default(), "top") {
                        pending = Some(p);
                        context = "Your top songs";
                    }
                }
            }
        }
        self.finish(pending, context);
    }

    // ---- liked songs ---------------------------------------------------

    fn liked_page(&mut self, ui: &mut Ui) {
        self.error_banner(ui, &Target::Liked);
        let subtitle = if self.liked.done || self.liked.tracks.len() >= self.liked.total {
            count(self.liked.tracks.len(), "song")
        } else {
            format!("Loading… {} of {}", self.liked.tracks.len(), self.liked.total)
        };
        let click = header(ui, &mut self.images, Header {
            kind: "Playlist",
            title: "Liked Songs",
            subtitle: &subtitle,
            note: "",
            image: None,
            round: false,
            can_play: !self.liked.tracks.is_empty(),
        });
        text_box(ui, &mut self.filter, "Filter", 220.0);
        ui.add_space(6.0);
        if self.liked.tracks.is_empty() && !self.liked.done {
            loading(ui, "Loading your liked songs…");
        }
        let pending = {
            let mut env = Env {
                images: &mut self.images,
                liked: &self.liked_ids,
                now_playing: self.playback.track.as_ref().map(|t| t.id.as_str()),
                is_playing: self.playback.playing,
                playlists: &self.playlists.items,
            };
            list(ui, &mut env, &self.liked.tracks, &self.filter, RowOptions::default(), "liked")
        };
        if let Some(click) = click {
            let tracks = self.liked.tracks.clone();
            self.play_all(tracks, "Liked Songs", matches!(click, HeaderClick::Shuffle));
        }
        self.finish(pending, "Liked Songs");
    }

    // ---- playlist ------------------------------------------------------

    fn playlist_page(&mut self, ui: &mut Ui, id: &str) {
        self.error_banner(ui, &Target::Playlist(id.to_string()));
        let Some(page) = self.playlist_pages.get(id) else { return };
        let name = page.info.as_ref().map(|i| i.name.clone()).unwrap_or_else(|| "Playlist".into());
        let loaded = page.list.tracks.iter().filter(|t| t.loaded).count();
        let subtitle = {
            let owner = page.info.as_ref().map(|i| i.owner.as_str()).unwrap_or("");
            let total = page.list.total.max(page.info.as_ref().map(|i| i.total as usize).unwrap_or(0));
            let songs = if page.list.done || total == 0 {
                count(page.list.tracks.len(), "song")
            } else {
                format!("loading {loaded} of {total} songs")
            };
            if owner.is_empty() { songs } else { format!("{owner} • {songs}") }
        };
        let click = header(ui, &mut self.images, Header {
            kind: "Playlist",
            title: &name,
            subtitle: &subtitle,
            note: page.info.as_ref().map(|i| i.description.as_str()).unwrap_or(""),
            image: page.info.as_ref().and_then(|i| i.cover.as_deref().or(i.thumb.as_deref())),
            round: false,
            can_play: !page.list.tracks.is_empty(),
        });
        text_box(ui, &mut self.filter, "Filter", 220.0);
        ui.add_space(6.0);
        if page.list.tracks.is_empty() {
            if !page.list.done {
                loading(ui, "Loading songs…");
            } else if !self.errors.contains_key(&Target::Playlist(id.to_string())) {
                ui.label(RichText::new("This playlist is empty.").color(theme::DIM));
            }
        }
        let pending = {
            let mut env = Env {
                images: &mut self.images,
                liked: &self.liked_ids,
                now_playing: self.playback.track.as_ref().map(|t| t.id.as_str()),
                is_playing: self.playback.playing,
                playlists: &self.playlists.items,
            };
            list(ui, &mut env, &page.list.tracks, &self.filter, RowOptions::default(), "playlist")
        };
        if let Some(click) = click {
            let tracks = page.list.tracks.clone();
            self.play_all(tracks, &name, matches!(click, HeaderClick::Shuffle));
        }
        self.finish(pending, &name);
    }

    // ---- album ---------------------------------------------------------

    fn album_page(&mut self, ui: &mut Ui, id: &str) {
        self.error_banner(ui, &Target::Album(id.to_string()));
        let Some(page) = self.album_pages.get(id) else { return };
        let Some(album) = &page.album else {
            if !self.errors.contains_key(&Target::Album(id.to_string())) {
                loading(ui, "Loading album…");
            }
            return;
        };
        let name = album.name.clone();
        let kind = if album.kind.is_empty() { "Album" } else { album.kind.as_str() };
        let subtitle = format!("{} • {} • {}", album.artist_line(), album.year, count(page.tracks.len(), "song"));
        let click = header(ui, &mut self.images, Header {
            kind,
            title: &name,
            subtitle: &subtitle,
            note: "",
            image: album.cover.as_deref().or(album.thumb.as_deref()),
            round: false,
            can_play: !page.tracks.is_empty(),
        });
        let mut open_artist = None;
        ui.horizontal(|ui| {
            for artist in album.artists.iter().filter(|a| !a.id.is_empty()).take(4) {
                if ui.button(artist.name.as_str()).clicked() {
                    open_artist = Some(artist.id.clone());
                }
            }
        });
        ui.add_space(6.0);
        let pending = {
            let mut env = Env {
                images: &mut self.images,
                liked: &self.liked_ids,
                now_playing: self.playback.track.as_ref().map(|t| t.id.as_str()),
                is_playing: self.playback.playing,
                playlists: &self.playlists.items,
            };
            let options = RowOptions { show_cover: false, show_album: false, removable: false };
            list(ui, &mut env, &page.tracks, "", options, "album")
        };
        if let Some(click) = click {
            let tracks = page.tracks.clone();
            self.play_all(tracks, &name, matches!(click, HeaderClick::Shuffle));
        }
        self.finish(pending, &name);
        if let Some(id) = open_artist {
            self.open(View::Artist(id));
        }
    }

    // ---- artist --------------------------------------------------------

    fn artist_page(&mut self, ui: &mut Ui, id: &str) {
        self.error_banner(ui, &Target::Artist(id.to_string()));
        let Some(page) = self.artist_pages.get(id) else { return };
        let Some(artist) = &page.artist else {
            if !self.errors.contains_key(&Target::Artist(id.to_string())) {
                loading(ui, "Loading artist…");
            }
            return;
        };
        let name = artist.name.clone();
        let top_len = page.top.as_ref().map(Vec::len).unwrap_or(0);
        let click = header(ui, &mut self.images, Header {
            kind: "Artist",
            title: &name,
            subtitle: "",
            note: "",
            image: artist.cover.as_deref().or(artist.thumb.as_deref()),
            round: true,
            can_play: top_len > 0,
        });

        let mut pending: Pending = None;
        let mut open_album = None;
        {
            let mut env = Env {
                images: &mut self.images,
                liked: &self.liked_ids,
                now_playing: self.playback.track.as_ref().map(|t| t.id.as_str()),
                is_playing: self.playback.playing,
                playlists: &self.playlists.items,
            };
            section(ui, "Popular");
            match &page.top {
                None => loading(ui, "Loading popular songs…"),
                Some(top) if top.is_empty() => {
                    ui.label(RichText::new("No popular songs available.").color(theme::DIM));
                }
                Some(top) => pending = list(ui, &mut env, top, "", RowOptions::default(), "artist-top"),
            }

            if !page.albums.is_empty() || !page.albums_done {
                section(ui, "Albums and singles");
            }
            let cards: Vec<Card<'_>> = page
                .albums
                .iter()
                .map(|a| Card {
                    title: &a.name,
                    subtitle: if a.year.is_empty() { &a.kind } else { &a.year },
                    image: a.cover.as_deref().or(a.thumb.as_deref()),
                    round: false,
                })
                .collect();
            if let Some(i) = widgets::card_grid(ui, env.images, &cards, None, "artist-albums") {
                open_album = Some(page.albums[i].id.clone());
            }
            if !page.albums_done {
                loading(ui, "Loading releases…");
            }
        }
        if let Some(click) = click {
            let tracks = page.top.clone().unwrap_or_default();
            self.play_all(tracks, &name, matches!(click, HeaderClick::Shuffle));
        }
        self.finish(pending, &name);
        if let Some(id) = open_album {
            self.open(View::Album(id));
        }
    }

    // ---- library grids -------------------------------------------------

    fn albums_page(&mut self, ui: &mut Ui) {
        ui.add_space(6.0);
        ui.label(RichText::new("Albums").size(28.0).strong());
        ui.add_space(8.0);
        self.error_banner(ui, &Target::SavedAlbums);
        let artists: Vec<String> = self.saved_albums.items.iter().map(|a| a.artist_line()).collect();
        let cards: Vec<Card<'_>> = self
            .saved_albums
            .items
            .iter()
            .zip(&artists)
            .map(|(a, artist)| Card {
                title: &a.name,
                subtitle: artist,
                image: a.cover.as_deref().or(a.thumb.as_deref()),
                round: false,
            })
            .collect();
        let clicked = widgets::card_grid(ui, &mut self.images, &cards, None, "saved-albums");
        if !self.saved_albums.done {
            loading(ui, "Loading albums…");
        } else if cards.is_empty() && !self.errors.contains_key(&Target::SavedAlbums) {
            ui.label(RichText::new("Albums you save on Spotify show up here.").color(theme::DIM));
        }
        if let Some(i) = clicked {
            let id = self.saved_albums.items[i].id.clone();
            self.open(View::Album(id));
        }
    }

    fn artists_page(&mut self, ui: &mut Ui) {
        ui.add_space(6.0);
        ui.label(RichText::new("Artists").size(28.0).strong());
        ui.add_space(8.0);
        self.error_banner(ui, &Target::FollowedArtists);
        let cards: Vec<Card<'_>> = self
            .followed
            .items
            .iter()
            .map(|a| Card {
                title: &a.name,
                subtitle: "Artist",
                image: a.cover.as_deref().or(a.thumb.as_deref()),
                round: true,
            })
            .collect();
        let clicked = widgets::card_grid(ui, &mut self.images, &cards, None, "followed");
        if !self.followed.done {
            loading(ui, "Loading artists…");
        } else if cards.is_empty() && !self.errors.contains_key(&Target::FollowedArtists) {
            ui.label(RichText::new("Artists you follow on Spotify show up here.").color(theme::DIM));
        }
        if let Some(i) = clicked {
            let id = self.followed.items[i].id.clone();
            self.open(View::Artist(id));
        }
    }

    // ---- search --------------------------------------------------------

    fn search_page(&mut self, ui: &mut Ui) {
        ui.add_space(6.0);
        self.error_banner(ui, &Target::Search);
        if self.search.query.is_empty() {
            ui.label(RichText::new("Search").size(28.0).strong());
            ui.add_space(6.0);
            ui.label(RichText::new("Type in the box above to find songs, albums, artists and playlists.").color(theme::DIM));
            return;
        }
        let context = format!("Search: {}", self.search.query);
        ui.label(RichText::new(format!("Results for “{}”", self.search.query)).size(22.0).strong());
        let results = &self.search.results;
        let empty = results.tracks.is_empty() && results.albums.is_empty() && results.artists.is_empty() && results.playlists.is_empty();
        if empty {
            if self.search.loading {
                loading(ui, "Searching…");
            } else if !self.errors.contains_key(&Target::Search) {
                ui.add_space(8.0);
                ui.label(RichText::new("Nothing found.").color(theme::DIM));
            }
            return;
        }

        let mut pending: Pending = None;
        let mut open = None;
        {
            let mut env = Env {
                images: &mut self.images,
                liked: &self.liked_ids,
                now_playing: self.playback.track.as_ref().map(|t| t.id.as_str()),
                is_playing: self.playback.playing,
                playlists: &self.playlists.items,
            };
            if !results.tracks.is_empty() {
                section(ui, "Songs");
                pending = list(ui, &mut env, &results.tracks, "", RowOptions::default(), "search-tracks");
            }
            if !results.artists.is_empty() {
                section(ui, "Artists");
                let cards: Vec<Card<'_>> = results
                    .artists
                    .iter()
                    .map(|a| Card { title: &a.name, subtitle: "Artist", image: a.cover.as_deref().or(a.thumb.as_deref()), round: true })
                    .collect();
                if let Some(i) = widgets::card_grid(ui, env.images, &cards, Some(1), "search-artists") {
                    open = Some(View::Artist(results.artists[i].id.clone()));
                }
            }
            if !results.albums.is_empty() {
                section(ui, "Albums");
                let artists: Vec<String> = results.albums.iter().map(|a| a.artist_line()).collect();
                let cards: Vec<Card<'_>> = results
                    .albums
                    .iter()
                    .zip(&artists)
                    .map(|(a, artist)| Card { title: &a.name, subtitle: artist, image: a.cover.as_deref().or(a.thumb.as_deref()), round: false })
                    .collect();
                if let Some(i) = widgets::card_grid(ui, env.images, &cards, Some(2), "search-albums") {
                    open = Some(View::Album(results.albums[i].id.clone()));
                }
            }
            if !results.playlists.is_empty() {
                section(ui, "Playlists");
                let cards: Vec<Card<'_>> = results
                    .playlists
                    .iter()
                    .map(|p| Card { title: &p.name, subtitle: &p.owner, image: p.cover.as_deref().or(p.thumb.as_deref()), round: false })
                    .collect();
                if let Some(i) = widgets::card_grid(ui, env.images, &cards, Some(1), "search-playlists") {
                    open = Some(View::Playlist(results.playlists[i].id.clone()));
                }
            }
        }
        ui.add_space(12.0);
        let mut more = false;
        if self.search.loading {
            loading(ui, "Searching…");
        } else if self.search.has_more {
            more = ui.button("Show more results").clicked();
        }
        if more {
            self.search.loading = true;
            self.send(Cmd::Search { query: self.search.query.clone(), offset: self.search.next_offset });
        }
        self.finish(pending, &context);
        if let Some(view) = open {
            // Remember what a playlist from the results looks like for its page header.
            if let View::Playlist(id) = &view
                && !self.playlist_pages.contains_key(id)
                && let Some(info) = self.search.results.playlists.iter().find(|p| &p.id == id).cloned()
            {
                self.open(view.clone());
                if let Some(page) = self.playlist_pages.get_mut(id)
                    && page.info.is_none()
                {
                    page.info = Some(info);
                }
            } else {
                self.open(view);
            }
        }
    }

    // ---- queue ---------------------------------------------------------

    fn queue_page(&mut self, ui: &mut Ui) {
        ui.add_space(6.0);
        ui.label(RichText::new("Queue").size(28.0).strong());
        let mut jump_user = None;
        let mut jump_context = None;
        let mut other: Pending = None;
        let mut clear = false;
        {
            let mut env = Env {
                images: &mut self.images,
                liked: &self.liked_ids,
                now_playing: self.playback.track.as_ref().map(|t| t.id.as_str()),
                is_playing: self.playback.playing,
                playlists: &self.playlists.items,
            };
            // Pressing play on a queue row jumps to it; everything else is a normal action.
            let mut sort = |pending: Pending, jump: &mut Option<usize>| match pending {
                Some((Action::PlayAt(i), _)) => *jump = Some(i),
                Some(p) => other = Some(p),
                None => {}
            };
            match &self.playback.track {
                None => {
                    ui.add_space(8.0);
                    ui.label(RichText::new("Nothing is playing. Double-click a song to start.").color(theme::DIM));
                }
                Some(track) => {
                    section(ui, "Now playing");
                    let mut ignored = None;
                    sort(list(ui, &mut env, std::slice::from_ref(track), "", RowOptions::default(), "queue-now"), &mut ignored);
                }
            }
            if !self.queue_user.is_empty() {
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Next in queue").size(19.0).strong());
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        clear = ui.button("Clear").clicked();
                    });
                });
                let options = RowOptions { removable: true, ..Default::default() };
                sort(list(ui, &mut env, &self.queue_user, "", options, "queue-user"), &mut jump_user);
            }
            if !self.queue_upcoming.is_empty() {
                let title = if self.queue_context.is_empty() {
                    "Next up".to_string()
                } else {
                    format!("Next from {}", self.queue_context)
                };
                section(ui, &title);
                sort(list(ui, &mut env, &self.queue_upcoming, "", RowOptions::default(), "queue-next"), &mut jump_context);
            }
        }
        if clear {
            self.send(Cmd::QueueClear);
        }
        if let Some(i) = jump_user {
            self.send(Cmd::QueueJumpUser(i));
        }
        if let Some(i) = jump_context {
            self.send(Cmd::QueueJumpContext(i));
        }
        self.finish(other, "");
    }

    // ---- settings ------------------------------------------------------

    fn settings_page(&mut self, ui: &mut Ui) {
        ui.add_space(6.0);
        ui.label(RichText::new("Settings").size(28.0).strong());

        section(ui, "Sound quality");
        let mut bitrate = self.settings.bitrate;
        ui.horizontal(|ui| {
            for (value, label) in [(96, "Low (96 kbps)"), (160, "Normal (160 kbps)"), (320, "Very high (320 kbps)")] {
                ui.radio_value(&mut bitrate, value, label);
            }
        });
        let mut normalize = self.settings.normalize;
        ui.checkbox(&mut normalize, "Play all songs at the same volume");
        if bitrate != self.settings.bitrate || normalize != self.settings.normalize {
            self.settings.bitrate = bitrate;
            self.settings.normalize = normalize;
            self.send(Cmd::ApplyAudioSettings { bitrate, normalize });
        }
        ui.label(RichText::new("Lower quality uses less data. Changes apply right away.").small().color(theme::FAINT));

        section(ui, "Sound output");
        ui.label(RichText::new("No sound after plugging in headphones or switching speakers? Restart the output.").color(theme::DIM));
        ui.add_space(2.0);
        if ui.button("Restart sound output").clicked() {
            self.send(Cmd::RestartAudio);
            self.toast("Sound output restarted");
        }

        section(ui, "Keyboard");
        egui::Grid::new("keys").num_columns(2).spacing(vec2(24.0, 4.0)).show(ui, |ui| {
            for (keys, what) in [
                ("Space", "Play / pause"),
                ("Ctrl + →  /  Ctrl + ←", "Next / previous song"),
                ("Ctrl + K", "Search"),
                ("Alt + ←  /  Alt + →", "Back / forward"),
                ("F5", "Reload the page"),
                ("Media keys", "Play, pause, next, previous"),
            ] {
                ui.label(RichText::new(keys).color(theme::TEXT));
                ui.label(RichText::new(what).color(theme::DIM));
                ui.end_row();
            }
        });

        section(ui, "Files");
        ui.label(RichText::new(format!("Settings and log: {}", self.paths.config_dir.display())).color(theme::DIM));
        ui.label(RichText::new(format!("Song cache (up to {} MB): {}", self.settings.cache_mb, self.paths.cache_dir.display())).color(theme::DIM));
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            if ui.button("Open settings folder").clicked() {
                let _ = open::that(&self.paths.config_dir);
            }
            if ui.button("Open log file").clicked() {
                let _ = open::that(self.paths.log_file());
            }
        });

        section(ui, "Account");
        ui.label(RichText::new(format!("Signed in as {}", self.user)).color(theme::DIM));
        ui.add_space(2.0);
        if ui.button("Log out").clicked() {
            self.send(Cmd::Logout);
        }

        ui.add_space(20.0);
        ui.label(
            RichText::new(format!(
                "Tzlil {} — an independent player, not made by or affiliated with Spotify.",
                env!("CARGO_PKG_VERSION")
            ))
            .small()
            .color(theme::FAINT),
        );
    }
}
