//! The frame around the pages: sidebar, top bar, player bar, setup screen, toasts.

use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, CentralPanel, Color32, CursorIcon, Frame, Layout, Margin, Panel, Rect,
    RichText, ScrollArea, Sense, Stroke, TextEdit, Ui, UiBuilder, Vec2, pos2, vec2,
};

use super::{
    App, View,
    theme::{self, font},
    widgets::{self, Action, Icon},
};
use crate::{
    backend::Cmd,
    model::{Platform, format_clock},
    screens,
};

pub const QUALITIES: [(u32, &str); 6] = [
    (2160, "2160p (4K)"),
    (1440, "1440p"),
    (1080, "1080p"),
    (720, "720p"),
    (480, "480p"),
    (360, "360p"),
];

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
            ui.label(RichText::new("Mabat").size(20.0).strong().color(theme::ACCENT));
        });
        ui.add_space(10.0);

        let current = self.view().clone();
        let on_air = self.live.streams.len();
        let live_label = if on_air > 0 { format!("Live  \u{b7}  {on_air}") } else { "Live".to_string() };
        let items = [
            (Icon::Home, "Home", View::Home),
            (Icon::Live, live_label.as_str(), View::Live),
            (Icon::Search, "Search", View::Search),
            (Icon::Bookmark, "Saved", View::Saved),
            (Icon::Clock, "History", View::History),
            (Icon::Queue, "Queue", View::Queue),
        ];
        for (icon, label, view) in items {
            if nav_item(ui, Some(icon), label, current == view, 36.0, false) {
                if view == View::Search {
                    self.focus_search = true;
                }
                self.open(view);
            }
        }

        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            ui.label(RichText::new("FOLLOWING").size(11.0).color(theme::FAINT));
        });
        ui.add_space(2.0);

        let mut open = None;
        ScrollArea::vertical()
            .id_salt("sidebar-channels")
            .auto_shrink(false)
            .show(ui, |ui| {
                if self.library.channels.is_empty() {
                    Frame::new().inner_margin(Margin { left: 12, right: 6, top: 2, bottom: 0 }).show(ui, |ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new("Channels you follow show up here. Open a channel and press Follow.")
                                    .small()
                                    .color(theme::FAINT),
                            )
                            .wrap(),
                        );
                    });
                }
                for channel in &self.library.channels {
                    let selected = current == View::Channel(channel.id.clone());
                    // Say where a streamer is from; YouTube channels need no tag.
                    let label = match channel.platform() {
                        Platform::YouTube => channel.name.clone(),
                        other => format!("{}  \u{b7}  {}", channel.name, other.name()),
                    };
                    if nav_item(ui, None, &label, selected, 30.0, self.is_live(&channel.id)) {
                        open = Some(channel.clone());
                    }
                }
            });
        if let Some(channel) = open {
            self.apply(Action::OpenChannel(channel));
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

                let width = (ui.available_width() - 150.0).clamp(160.0, 460.0);
                let response = text_box(ui, &mut self.search.input, "Search, or paste a link…  (Ctrl+K)", width);
                if std::mem::take(&mut self.focus_search) {
                    response.request_focus();
                }
                if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    self.submit_search();
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.menu_button("Menu  ⏷", |ui| {
                        ui.set_min_width(170.0);
                        if ui.button("Settings").clicked() {
                            self.open(View::Settings);
                            ui.close();
                        }
                        if ui.button("Reload page  (F5)").clicked() {
                            self.reload();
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
        let active = self.player.video.is_some();

        // Sizes of the three sections.
        let side = ((rect.width() - 360.0) / 2.0).clamp(150.0, 440.0);
        let center = Rect::from_min_max(pos2(rect.left() + side, rect.top()), pos2(rect.right() - side, rect.bottom()));

        // -- left: what is playing
        let mut action = None;
        if let Some(video) = &self.player.video {
            let thumb = Rect::from_center_size(pos2(rect.left() + 64.0, mid_y), vec2(100.0, 56.0));
            widgets::thumbnail(ui, &mut self.images, thumb, video.thumbnail().as_deref());
            let text_left = thumb.right() + 12.0;
            let text_right = center.left() - 44.0;
            if text_right > text_left + 30.0 {
                let title = Rect::from_min_max(pos2(text_left, mid_y - 20.0), pos2(text_right, mid_y));
                let name = if video.title_is_placeholder() { "Loading…" } else { video.title.as_str() };
                widgets::clipped_text(ui, title, name, 14.0, theme::TEXT);
                let line = Rect::from_min_max(pos2(text_left, mid_y), pos2(text_right, mid_y + 18.0));
                let drawn = widgets::clipped_text(ui, line, &video.channel, 12.5, theme::DIM);
                if let Some(channel) = video.channel_ref()
                    && ui.interact(drawn, id.with("channel"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand).clicked()
                {
                    action = Some(Action::OpenChannel(channel));
                }
                let saved = self.library.is_saved(video);
                let mark = Rect::from_center_size(pos2(text_right + 20.0, mid_y), Vec2::splat(30.0));
                let hint = if saved { "Remove from Saved" } else { "Save for later" };
                if widgets::icon_button_at(ui, mark, id.with("save"), Icon::Bookmark, 16.0, saved, hint).clicked() {
                    action = Some(Action::ToggleSaved(video.clone()));
                }
            }
        } else {
            let hint = Rect::from_min_max(pos2(rect.left() + 20.0, mid_y - 10.0), pos2(center.left() - 10.0, mid_y + 10.0));
            widgets::clipped_text(ui, hint, "Nothing playing", 13.0, theme::FAINT);
        }
        if let Some(action) = action {
            self.apply(action);
        }

        // -- centre: transport buttons and seek bar
        let cx = center.center().x;
        let by = rect.top() + 30.0;
        let button = |x: f32| Rect::from_center_size(pos2(cx + x, by), Vec2::splat(32.0));
        if widgets::icon_button_at(ui, button(-96.0), id.with("stop"), Icon::Stop, 15.0, false, "Stop and close the player").clicked() {
            self.send(Cmd::Stop);
        }
        if widgets::icon_button_at(ui, button(-50.0), id.with("prev"), Icon::Prev, 16.0, false, "Previous (Ctrl+Left)").clicked() {
            self.send(Cmd::Prev);
        }
        if widgets::play_button_at(ui, pos2(cx, by), 17.0, id.with("play"), self.player.playing, self.player.loading).clicked() {
            self.send(Cmd::TogglePause);
        }
        if widgets::icon_button_at(ui, button(50.0), id.with("next"), Icon::Next, 16.0, false, "Next (Ctrl+Right)").clicked() {
            self.send(Cmd::Next);
        }
        let on_queue = *self.view() == View::Queue;
        let queue_hint = format!("Queue ({} waiting)", self.player.upcoming.len());
        if widgets::icon_button_at(ui, button(96.0), id.with("queue"), Icon::Queue, 16.0, on_queue, &queue_hint).clicked() {
            if on_queue {
                self.go_back();
            } else {
                self.open(View::Queue);
            }
        }

        // A live broadcast has no length and nowhere to seek to.
        let live = self.player.video.as_ref().is_some_and(|v| v.live);
        let duration = if live { 0.0 } else { self.player.duration };
        let position = self.player.position_now();
        let fraction = if live {
            1.0
        } else if duration > 0.0 {
            (position / duration) as f32
        } else {
            0.0
        };
        let sy = rect.top() + 64.0;
        let bar_width = (center.width() - 120.0).clamp(120.0, 620.0);
        let bar = Rect::from_center_size(pos2(cx, sy), vec2(bar_width, 12.0));
        let (_, picked) = widgets::bar_slider(ui, bar, id.with("seek"), self.seek_drag.unwrap_or(fraction));
        if duration > 0.0 {
            if let Some(p) = picked {
                self.seek_drag = Some(p);
                ui.ctx().request_repaint();
            } else if let Some(p) = self.seek_drag.take() {
                let seconds = f64::from(p) * duration;
                // Show the new position at once; the player follows.
                self.player.position = seconds;
                self.player.at = Instant::now();
                self.send(Cmd::Seek(seconds));
            }
        } else {
            self.seek_drag = None;
        }
        let shown = self.seek_drag.map(|p| f64::from(p) * duration).unwrap_or(position);
        let painter = ui.painter();
        let end = if live {
            "LIVE".to_string()
        } else if active || duration > 0.0 {
            format_clock(duration as u32)
        } else {
            "0:00".to_string()
        };
        if !live {
            painter.text(pos2(bar.left() - 10.0, sy), Align2::RIGHT_CENTER, format_clock(shown as u32), font(11.5), theme::DIM);
        }
        let end_color = if live { theme::DANGER } else { theme::DIM };
        painter.text(pos2(bar.right() + 10.0, sy), Align2::LEFT_CENTER, end, font(11.5), end_color);

        // -- right: volume, fullscreen, and where and how sharp to play
        let right = Rect::from_min_max(pos2(center.right() + 8.0, rect.top()), pos2(rect.right() - 16.0, rect.bottom()));
        let roomy = right.width() > 330.0;
        ui.scope_builder(
            UiBuilder::new().max_rect(right).layout(Layout::right_to_left(Align::Center)),
            |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                let volume_width = if roomy { 96.0 } else { (right.width() - 80.0).clamp(40.0, 96.0) };
                let (volume_bar, _) = ui.allocate_exact_size(vec2(volume_width, 12.0), Sense::hover());
                let level = if self.player.muted { 0.0 } else { f32::from(self.player.volume) / 100.0 };
                let (_, picked) = widgets::bar_slider(ui, volume_bar, id.with("volume"), level);
                if let Some(p) = picked {
                    let v = (p * 100.0).round() as u8;
                    if v != self.player.volume {
                        self.player.volume = v;
                        self.send(Cmd::SetVolume(v));
                    }
                }
                ui.add_space(4.0);
                let silent = self.player.muted || self.player.volume == 0;
                let icon = if silent { Icon::VolumeMuted } else { Icon::Volume };
                if widgets::icon_button(ui, icon, 17.0, false, if silent { "Unmute (M)" } else { "Mute (M)" }).clicked() {
                    if self.player.volume == 0 {
                        self.send(Cmd::SetVolume(40));
                    } else if active {
                        self.send(Cmd::ToggleMute);
                    }
                }
                let fullscreen = self.player.fullscreen;
                let hint = if fullscreen { "Leave full screen (F)" } else { "Full screen (F)" };
                if widgets::icon_button(ui, Icon::Fullscreen, 15.0, fullscreen, hint).clicked() {
                    self.send(Cmd::SetFullscreen(!fullscreen));
                }
                if roomy {
                    ui.add_space(6.0);
                    self.quality_menu(ui);
                    ui.add_space(4.0);
                    self.screen_menu(ui);
                }
            },
        );
    }

    fn quality_menu(&mut self, ui: &mut Ui) {
        let label = if self.settings.audio_only {
            "Sound only".to_string()
        } else {
            format!("{}p", self.settings.quality)
        };
        let mut changed = false;
        ui.menu_button(label, |ui| {
            ui.set_min_width(150.0);
            for (lines, name) in QUALITIES {
                let selected = !self.settings.audio_only && self.settings.quality == lines;
                if ui.selectable_label(selected, name).clicked() {
                    self.set(|s| {
                        s.quality = lines;
                        s.audio_only = false;
                    });
                    changed = true;
                    ui.close();
                }
            }
            ui.separator();
            if ui.selectable_label(self.settings.audio_only, "Sound only").clicked() {
                self.set(|s| s.audio_only = true);
                changed = true;
                ui.close();
            }
        })
        .response
        .on_hover_text("Picture quality");
        if changed {
            self.send(Cmd::ReloadPlayer);
        }
    }

    /// mpv's number of the screen the player uses.
    pub(super) fn effective_screen(&self) -> Option<u32> {
        self.settings.screen.or_else(|| screens::second_of(&self.screens))
    }

    fn screen_menu(&mut self, ui: &mut Ui) {
        let label = match self.effective_screen() {
            Some(index) => format!("Screen {}", index + 1),
            None => "Screen".to_string(),
        };
        let mut picked = None;
        ui.menu_button(label, |ui| {
            ui.set_min_width(220.0);
            picked = self.screen_choices(ui);
            if picked.is_some() {
                ui.close();
            }
        })
        .response
        .on_hover_text("Which screen the video plays on");
        if let Some(choice) = picked {
            self.choose_screen(choice);
        }
    }

    /// The list of screens; returns what was clicked (`None` inside = automatic).
    pub(super) fn screen_choices(&self, ui: &mut Ui) -> Option<Option<u32>> {
        let mut picked = None;
        if ui
            .selectable_label(self.settings.screen.is_none(), "Automatic (the second screen)")
            .clicked()
        {
            picked = Some(None);
        }
        if self.screens.is_empty() {
            // The screens could not be listed; offer plain numbers.
            for index in 0..3u32 {
                if ui.selectable_label(self.settings.screen == Some(index), format!("Screen {}", index + 1)).clicked() {
                    picked = Some(Some(index));
                }
            }
        }
        for screen in &self.screens {
            if ui.selectable_label(self.settings.screen == Some(screen.index), screen.label()).clicked() {
                picked = Some(Some(screen.index));
            }
        }
        picked
    }

    pub(super) fn choose_screen(&mut self, choice: Option<u32>) {
        self.set(|s| s.screen = choice);
        // Tell the running player the screen it should be on now.
        let target = self.effective_screen();
        self.send(Cmd::SetScreen { target });
    }

    // ---- first-run help ------------------------------------------------

    pub(super) fn setup_screen(&mut self, ui: &mut Ui) {
        CentralPanel::default().frame(Frame::new().fill(theme::BG)).show(ui, |ui| {
            ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(60.0);
                    ui.label(RichText::new("Mabat").size(40.0).strong().color(theme::ACCENT));
                    ui.label(RichText::new("A small, fast video player").color(theme::DIM));
                    ui.add_space(24.0);
                    Frame::new()
                        .fill(theme::PANEL)
                        .corner_radius(12)
                        .inner_margin(Margin::same(22))
                        .show(ui, |ui| {
                            ui.set_width(520.0f32.min(ui.available_width() - 40.0));
                            ui.with_layout(Layout::top_down(Align::LEFT), |ui| {
                                let missing = self.tools.missing().join(" and ");
                                ui.label(RichText::new("One thing is missing").size(17.0).strong());
                                ui.add_space(4.0);
                                ui.add(
                                    egui::Label::new(format!(
                                        "Mabat plays video with two helper programs, mpv and yt-dlp. It could not find {missing}."
                                    ))
                                    .wrap(),
                                );
                                ui.add_space(10.0);
                                let (title, text) = if cfg!(windows) {
                                    (
                                        "On Windows",
                                        "The Mabat download already contains them, in the \"bin\" folder. Unzip the whole \
                                         download and keep Mabat.exe next to that folder - don't move Mabat.exe out on its own.",
                                    )
                                } else if cfg!(target_os = "macos") {
                                    ("On macOS", "In Terminal, run:  brew install mpv yt-dlp deno")
                                } else {
                                    ("On Linux", "Install them with your package manager, for example:  sudo apt install mpv yt-dlp")
                                };
                                ui.label(RichText::new(title).strong());
                                ui.add(egui::Label::new(RichText::new(text).color(theme::DIM)).wrap());
                                ui.add_space(12.0);
                                ui.label(RichText::new("Then start Mabat again.").color(theme::DIM));
                            });
                        });
                });
            });
        });
    }

    // ---- toasts --------------------------------------------------------

    pub(super) fn paint_toasts(&mut self, ctx: &egui::Context) {
        const SHOWN_FOR: Duration = Duration::from_secs(5);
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

/// One row of the sidebar. Returns true when clicked. `on_air` adds a red dot.
fn nav_item(ui: &mut Ui, icon: Option<Icon>, label: &str, selected: bool, height: f32, on_air: bool) -> bool {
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
    let mut right = rect.right() - 8.0;
    if on_air {
        ui.painter().circle_filled(pos2(right - 5.0, rect.center().y), 3.5, theme::DANGER);
        right -= 16.0;
    }
    let text_rect = Rect::from_min_max(pos2(x, rect.top()), pos2(right, rect.bottom()));
    widgets::clipped_text(ui, text_rect, label, if icon.is_some() { 14.0 } else { 13.5 }, color);
    response.on_hover_cursor(CursorIcon::PointingHand).clicked()
}
