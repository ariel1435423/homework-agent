//! The frame around the pages: sidebar, top bar, player bar, login screen, toasts.

use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, CentralPanel, Color32, CursorIcon, Frame, Layout, Margin, Panel, Rect,
    RichText, ScrollArea, Sense, Stroke, TextEdit, Ui, Vec2, pos2, vec2,
};

use super::{
    App, View,
    images::Size,
    theme::{self, font},
    widgets::{self, Icon},
};
use crate::{
    backend::{AuthState, Cmd},
    config,
    model::format_duration,
};

/// The app's single-line text box.
pub fn text_box(ui: &mut Ui, text: &mut String, hint: &str, width: f32) -> egui::Response {
    ui.add(
        TextEdit::singleline(text)
            .hint_text(hint)
            .desired_width(width)
            .margin(Margin::symmetric(10, 7)),
    )
}

impl App {
    pub(super) fn main_layout(&mut self, ui: &mut Ui) {
        Panel::bottom("player")
            .exact_size(theme::PLAYER_BAR_HEIGHT)
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::new().fill(theme::PANEL))
            .show(ui, |ui| self.player_bar(ui));
        Panel::left("sidebar")
            .exact_size(theme::SIDEBAR_WIDTH)
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::new().fill(theme::PANEL).inner_margin(Margin::symmetric(8, 10)))
            .show(ui, |ui| self.sidebar(ui));
        CentralPanel::default()
            .frame(Frame::new().fill(theme::BG))
            .show(ui, |ui| {
                self.top_bar(ui);
                self.content(ui);
            });
    }

    // ---- sidebar -------------------------------------------------------

    fn sidebar(&mut self, ui: &mut Ui) {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            ui.label(RichText::new("Tzlil").size(20.0).strong().color(theme::ACCENT));
        });
        ui.add_space(10.0);

        let current = self.view().clone();
        let items = [
            (Icon::Home, "Home", View::Home),
            (Icon::Search, "Search", View::Search),
            (Icon::Heart, "Liked Songs", View::Liked),
            (Icon::Disc, "Albums", View::Albums),
            (Icon::Person, "Artists", View::Artists),
            (Icon::Queue, "Queue", View::Queue),
        ];
        for (icon, label, view) in items {
            if nav_item(ui, Some(icon), label, current == view, 36.0) {
                if view == View::Search {
                    self.focus_search = true;
                }
                self.open(view);
            }
        }

        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            ui.label(RichText::new("PLAYLISTS").size(11.0).color(theme::FAINT));
        });
        ui.add_space(2.0);

        let mut open = None;
        ScrollArea::vertical()
            .id_salt("sidebar-playlists")
            .auto_shrink(false)
            .show(ui, |ui| {
                if self.playlists.items.is_empty() {
                    ui.horizontal(|ui| {
                        ui.add_space(10.0);
                        if !self.playlists.done {
                            ui.spinner();
                        } else if let Some(e) = self.errors.get(&crate::backend::Target::Playlists) {
                            ui.label(RichText::new(e).small().color(theme::DANGER));
                        } else {
                            ui.label(RichText::new("No playlists yet").small().color(theme::FAINT));
                        }
                    });
                }
                for playlist in &self.playlists.items {
                    let selected = current == View::Playlist(playlist.id.clone());
                    if nav_item(ui, None, &playlist.name, selected, 30.0) {
                        open = Some(playlist.id.clone());
                    }
                }
            });
        if let Some(id) = open {
            self.open(View::Playlist(id));
        }
    }

    // ---- top bar -------------------------------------------------------

    fn top_bar(&mut self, ui: &mut Ui) {
        let frame = Frame::new().inner_margin(Margin { left: 16, right: 16, top: 10, bottom: 8 });
        frame.show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                let can_back = self.history_pos > 0;
                let can_forward = self.history_pos + 1 < self.history.len();
                if ui
                    .add_enabled_ui(can_back, |ui| widgets::icon_button(ui, Icon::Back, 16.0, false, "Back (Alt+Left)"))
                    .inner
                    .clicked()
                {
                    self.go_back();
                }
                if ui
                    .add_enabled_ui(can_forward, |ui| widgets::icon_button(ui, Icon::Forward, 16.0, false, "Forward (Alt+Right)"))
                    .inner
                    .clicked()
                {
                    self.go_forward();
                }
                ui.add_space(8.0);

                let width = (ui.available_width() - 200.0).clamp(160.0, 420.0);
                let response = text_box(ui, &mut self.search.input, "Search songs, albums, artists…  (Ctrl+K)", width);
                if std::mem::take(&mut self.focus_search) {
                    response.request_focus();
                }
                if response.changed() {
                    self.search.typed_at = Some(Instant::now());
                }
                if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    let query = self.search.input.clone();
                    self.run_search(query);
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let name = if self.user.is_empty() { "Account".to_string() } else { self.user.clone() };
                    ui.menu_button(format!("{name}  ⏷"), |ui| {
                        ui.set_min_width(160.0);
                        if ui.button("Settings").clicked() {
                            self.open(View::Settings);
                            ui.close();
                        }
                        if ui.button("Reload page  (F5)").clicked() {
                            self.reload();
                            ui.close();
                        }
                        ui.separator();
                        if ui.button("Log out").clicked() {
                            self.send(Cmd::Logout);
                            ui.close();
                        }
                    });
                });
            });
        });
    }

    // ---- player bar ----------------------------------------------------

    fn player_bar(&mut self, ui: &mut Ui) {
        let rect = ui.max_rect();
        let id = ui.scope_id();
        ui.painter().line_segment([rect.left_top(), rect.right_top()], Stroke::new(1.0, theme::LINE));
        let mid_y = rect.center().y;

        // Sizes of the three sections.
        let side = ((rect.width() - 360.0) / 2.0).clamp(150.0, 420.0);
        let center = Rect::from_min_max(pos2(rect.left() + side, rect.top()), pos2(rect.right() - side, rect.bottom()));

        // -- left: what is playing
        let mut open = None;
        let mut like = None;
        if let Some(track) = &self.playback.track {
            let cover = Rect::from_center_size(pos2(rect.left() + 46.0, mid_y), Vec2::splat(60.0));
            widgets::cover(ui, &mut self.images, cover, track.cover.as_deref().or(track.thumb.as_deref()), Size::Cover, false);
            if !track.album_id.is_empty()
                && ui.interact(cover, id.with("cover"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand).clicked()
            {
                open = Some(View::Album(track.album_id.clone()));
            }
            let text_left = cover.right() + 12.0;
            let text_right = center.left() - 44.0;
            if text_right > text_left + 30.0 {
                let title = Rect::from_min_max(pos2(text_left, mid_y - 20.0), pos2(text_right, mid_y));
                let name = if track.loaded || !track.name.is_empty() { track.name.as_str() } else { "Loading…" };
                widgets::clipped_text(ui, title, name, 14.0, theme::TEXT);
                let artist = Rect::from_min_max(pos2(text_left, mid_y), pos2(text_right, mid_y + 18.0));
                let drawn = widgets::clipped_text(ui, artist, &track.artist_line(), 12.5, theme::DIM);
                if let Some(first) = track.artists.first().filter(|a| !a.id.is_empty())
                    && ui.interact(drawn, id.with("artist"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand).clicked()
                {
                    open = Some(View::Artist(first.id.clone()));
                }
                let liked = self.liked_ids.contains(&track.id);
                let heart = Rect::from_center_size(pos2(text_right + 20.0, mid_y), Vec2::splat(30.0));
                let (icon, hint) = if liked {
                    (Icon::HeartFilled, "Remove from Liked Songs")
                } else {
                    (Icon::Heart, "Save to Liked Songs")
                };
                if widgets::icon_button_at(ui, heart, id.with("heart"), icon, 16.0, liked, hint).clicked() {
                    like = Some((track.clone(), !liked));
                }
            }
        }
        if let Some(view) = open {
            self.open(view);
        }
        if let Some((track, liked)) = like {
            self.apply(widgets::Action::SetLiked(track, liked), Vec::new(), "");
        }

        // -- centre: transport buttons and seek bar
        let cx = center.center().x;
        let by = rect.top() + 30.0;
        let button = |x: f32| Rect::from_center_size(pos2(cx + x, by), Vec2::splat(32.0));
        if widgets::icon_button_at(ui, button(-96.0), id.with("shuffle"), Icon::Shuffle, 16.0, self.playback.shuffle, "Shuffle").clicked() {
            self.playback.shuffle = !self.playback.shuffle;
            self.send(Cmd::SetShuffle(self.playback.shuffle));
        }
        if widgets::icon_button_at(ui, button(-50.0), id.with("prev"), Icon::Prev, 16.0, false, "Previous").clicked() {
            self.send(Cmd::Prev);
        }
        if widgets::play_button_at(ui, pos2(cx, by), 17.0, id.with("play"), self.playback.playing, self.playback.loading).clicked() {
            self.send(Cmd::TogglePlay);
        }
        if widgets::icon_button_at(ui, button(50.0), id.with("next"), Icon::Next, 16.0, false, "Next").clicked() {
            self.send(Cmd::Next);
        }
        let repeat = self.playback.repeat;
        let (repeat_icon, repeat_hint) = match repeat {
            crate::model::Repeat::Off => (Icon::Repeat, "Repeat: off"),
            crate::model::Repeat::All => (Icon::Repeat, "Repeat: all"),
            crate::model::Repeat::One => (Icon::RepeatOne, "Repeat: this song"),
        };
        if widgets::icon_button_at(ui, button(96.0), id.with("repeat"), repeat_icon, 16.0, repeat != crate::model::Repeat::Off, repeat_hint).clicked() {
            self.playback.repeat = repeat.next();
            self.send(Cmd::SetRepeat(self.playback.repeat));
        }

        let duration = self.playback.track.as_ref().map(|t| t.duration_ms).unwrap_or(0);
        let position = self.playback.position_now();
        let fraction = if duration > 0 { position as f32 / duration as f32 } else { 0.0 };
        let sy = rect.top() + 64.0;
        let bar_width = (center.width() - 110.0).clamp(120.0, 620.0);
        let bar = Rect::from_center_size(pos2(cx, sy), vec2(bar_width, 12.0));
        let (_, picked) = widgets::bar_slider(ui, bar, id.with("seek"), self.seek_drag.unwrap_or(fraction));
        if duration > 0 {
            if let Some(p) = picked {
                self.seek_drag = Some(p);
                ui.ctx().request_repaint();
            } else if let Some(p) = self.seek_drag.take() {
                let ms = (p * duration as f32) as u32;
                // Show the new position at once; the backend follows.
                self.playback.position_ms = ms;
                self.playback.at = Instant::now();
                self.send(Cmd::Seek(ms));
            }
        } else {
            self.seek_drag = None;
        }
        let shown = self.seek_drag.map(|p| (p * duration as f32) as u32).unwrap_or(position);
        let painter = ui.painter();
        painter.text(pos2(bar.left() - 10.0, sy), Align2::RIGHT_CENTER, format_duration(shown), font(11.5), theme::DIM);
        painter.text(pos2(bar.right() + 10.0, sy), Align2::LEFT_CENTER, format_duration(duration), font(11.5), theme::DIM);

        // -- right: queue and volume
        let mut x = rect.right() - 20.0;
        let volume_width = 96.0_f32.min((side - 110.0).max(40.0));
        let volume_bar = Rect::from_min_max(pos2(x - volume_width, mid_y - 6.0), pos2(x, mid_y + 6.0));
        let (_, picked) = widgets::bar_slider(ui, volume_bar, id.with("volume"), f32::from(self.playback.volume) / 100.0);
        if let Some(p) = picked {
            let v = (p * 100.0).round() as u8;
            if v != self.playback.volume {
                self.playback.volume = v;
                self.send(Cmd::SetVolume(v));
            }
        }
        x = volume_bar.left() - 22.0;
        let muted = self.playback.volume == 0;
        let speaker = Rect::from_center_size(pos2(x, mid_y), Vec2::splat(30.0));
        let icon = if muted { Icon::VolumeMuted } else { Icon::Volume };
        if widgets::icon_button_at(ui, speaker, id.with("mute"), icon, 17.0, false, if muted { "Unmute" } else { "Mute" }).clicked() {
            let v = if muted {
                self.volume_before_mute.max(5)
            } else {
                self.volume_before_mute = self.playback.volume;
                0
            };
            self.playback.volume = v;
            self.send(Cmd::SetVolume(v));
        }
        x -= 36.0;
        let queue = Rect::from_center_size(pos2(x, mid_y), Vec2::splat(30.0));
        let in_queue = *self.view() == View::Queue;
        if widgets::icon_button_at(ui, queue, id.with("queue"), Icon::Queue, 16.0, in_queue, "Queue").clicked() {
            if in_queue {
                self.go_back();
            } else {
                self.open(View::Queue);
            }
        }
    }

    // ---- login ---------------------------------------------------------

    pub(super) fn login_screen(&mut self, ui: &mut Ui) {
        CentralPanel::default().frame(Frame::new().fill(theme::BG)).show(ui, |ui| {
            ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space((ui.available_height() * 0.08).max(16.0));
                    ui.set_max_width(540.0);
                    ui.label(RichText::new("Tzlil").size(40.0).strong().color(theme::ACCENT));
                    ui.label(RichText::new("A small, fast player for your Spotify account").color(theme::DIM));
                    ui.add_space(22.0);
                    Frame::new()
                        .fill(theme::PANEL)
                        .corner_radius(12)
                        .inner_margin(Margin::same(22))
                        .show(ui, |ui| {
                            ui.with_layout(Layout::top_down(Align::Min), |ui| self.login_card(ui));
                        });
                    ui.add_space(12.0);
                    ui.label(
                        RichText::new("Playback needs Spotify Premium. Your login stays on this computer.")
                            .small()
                            .color(theme::FAINT),
                    );
                });
            });
        });
    }

    fn login_card(&mut self, ui: &mut Ui) {
        match self.auth.clone() {
            AuthState::Starting => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Starting…");
                });
            }
            AuthState::Connecting(message) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(message);
                });
            }
            AuthState::Browser { step, url } => {
                let what = if step == 1 { "your library" } else { "playback" };
                ui.label(RichText::new(format!("Step {step} of 2 — allow access to {what}")).size(17.0).strong());
                ui.add_space(6.0);
                ui.label("Your browser just opened a Spotify page. Press Agree there, then come back here.");
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new("Waiting for the browser…").color(theme::DIM));
                });
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.button("Open the page again").clicked() {
                        let _ = open::that(&url);
                    }
                    if ui.button("Copy link").clicked() {
                        ui.ctx().copy_text(url.clone());
                        self.toast("Link copied");
                    }
                    if ui.button("Cancel").clicked() {
                        self.send(Cmd::CancelLogin);
                    }
                });
            }
            AuthState::NeedLogin { message } => {
                if let Some(message) = message {
                    Frame::new()
                        .fill(Color32::from_rgb(60, 24, 24))
                        .corner_radius(8)
                        .inner_margin(Margin::same(10))
                        .show(ui, |ui| {
                            ui.label(RichText::new(message).color(theme::DANGER));
                        });
                    ui.add_space(12.0);
                }
                ui.label(RichText::new("Connect to Spotify").size(18.0).strong());
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Spotify asks every third-party player to use its own free \"app key\". It takes two minutes, once:")
                        .color(theme::DIM),
                );
                ui.add_space(12.0);

                step(ui, 1, "Open the Spotify developer dashboard and log in.");
                ui.horizontal(|ui| {
                    ui.add_space(30.0);
                    if ui.button("Open developer.spotify.com/dashboard").clicked() {
                        let _ = open::that("https://developer.spotify.com/dashboard");
                    }
                });
                ui.add_space(8.0);
                step(ui, 2, "Press \"Create app\". Any name and description will do.");
                ui.add_space(8.0);
                step(ui, 3, "In \"Redirect URIs\" paste exactly this and press Add:");
                ui.horizontal(|ui| {
                    ui.add_space(30.0);
                    ui.label(RichText::new(config::WEB_REDIRECT_URI).monospace().color(theme::ACCENT));
                    if ui.button("Copy").clicked() {
                        ui.ctx().copy_text(config::WEB_REDIRECT_URI.to_string());
                        self.toast("Copied");
                    }
                });
                ui.add_space(8.0);
                step(ui, 4, "Tick \"Web API\", accept the terms and press Save.");
                ui.add_space(8.0);
                step(ui, 5, "Copy the app's \"Client ID\" and paste it here:");
                ui.add_space(4.0);
                let mut connect = false;
                ui.horizontal(|ui| {
                    ui.add_space(30.0);
                    let response = ui.add(
                        TextEdit::singleline(&mut self.client_id_input)
                            .hint_text("Client ID (32 letters and digits)")
                            .desired_width(300.0)
                            .margin(Margin::symmetric(10, 7)),
                    );
                    connect |= response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                });
                ui.add_space(14.0);
                let id = self.client_id_input.trim().to_string();
                let valid = id.len() == 32 && id.chars().all(|c| c.is_ascii_hexdigit());
                ui.horizontal(|ui| {
                    ui.add_space(30.0);
                    ui.add_enabled_ui(valid, |ui| {
                        connect |= widgets::primary_button(ui, "   Connect   ").clicked();
                    });
                    if !id.is_empty() && !valid {
                        ui.label(RichText::new("That doesn't look like a Client ID").small().color(theme::DANGER));
                    }
                });
                if connect && valid {
                    self.settings.client_id = id.clone();
                    self.send(Cmd::Login { client_id: id });
                }
            }
            AuthState::Ready { .. } => {}
        }
    }

    // ---- toasts --------------------------------------------------------

    pub(super) fn paint_toasts(&mut self, ctx: &egui::Context) {
        const SHOWN_FOR: Duration = Duration::from_secs(4);
        self.toasts.retain(|(_, at)| at.elapsed() < SHOWN_FOR);
        if self.toasts.is_empty() {
            return;
        }
        egui::Area::new(egui::Id::unique("toasts"))
            .anchor(Align2::CENTER_BOTTOM, vec2(0.0, -(theme::PLAYER_BAR_HEIGHT + 14.0)))
            .order(egui::Order::Foreground)
            .interactable(false)
            .show(ctx, |ui| {
                for (message, _) in &self.toasts {
                    Frame::new()
                        .fill(theme::TEXT)
                        .corner_radius(8)
                        .inner_margin(Margin::symmetric(14, 8))
                        .show(ui, |ui| {
                            ui.set_max_width(520.0);
                            ui.label(RichText::new(message).color(theme::BG));
                        });
                    ui.add_space(4.0);
                }
            });
        if let Some((_, at)) = self.toasts.first() {
            ctx.request_repaint_after(SHOWN_FOR.saturating_sub(at.elapsed()) + Duration::from_millis(30));
        }
    }
}

fn step(ui: &mut Ui, number: u8, text: &str) {
    ui.horizontal_top(|ui| {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::hover());
        ui.painter().circle_filled(rect.center(), 11.0, theme::ACCENT_DARK);
        ui.painter().text(rect.center(), Align2::CENTER_CENTER, number, font(12.5), theme::TEXT);
        ui.add(egui::Label::new(text).wrap());
    });
}

/// One row of the sidebar. Returns true when clicked.
fn nav_item(ui: &mut Ui, icon: Option<Icon>, label: &str, selected: bool, height: f32) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
    let hovered = response.hovered();
    if selected || hovered {
        ui.painter().rect_filled(rect, 6, if selected { theme::HOVER } else { theme::CARD });
    }
    let color = if selected || hovered { Color32::WHITE } else { theme::DIM };
    let mut x = rect.left() + 12.0;
    if let Some(icon) = icon {
        let icon_rect = Rect::from_center_size(pos2(x + 8.0, rect.center().y), Vec2::splat(16.0));
        widgets::paint_icon(ui.painter(), icon_rect, icon, if selected { theme::ACCENT } else { color });
        x += 30.0;
    }
    let text_rect = Rect::from_min_max(pos2(x, rect.top()), pos2(rect.right() - 8.0, rect.bottom()));
    widgets::clipped_text(ui, text_rect, label, if icon.is_some() { 14.0 } else { 13.5 }, color);
    response.on_hover_cursor(CursorIcon::PointingHand).clicked()
}
