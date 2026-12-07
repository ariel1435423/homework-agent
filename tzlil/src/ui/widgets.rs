//! Hand-drawn controls: icons, sliders, track rows and cover cards.

use std::collections::HashSet;

use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, Id, Pos2, Rect, Response, Sense, Shape,
    Stroke, Ui, Vec2, epaint::PathShape, pos2, vec2,
};

use super::{
    images::{Images, Size},
    theme::{self, font},
};
use crate::model::{PlaylistSummary, Track, format_duration};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Icon {
    Play,
    Pause,
    Next,
    Prev,
    Shuffle,
    Repeat,
    RepeatOne,
    Heart,
    HeartFilled,
    Volume,
    VolumeMuted,
    Queue,
    Search,
    Home,
    Disc,
    Person,
    Back,
    Forward,
}

fn tri(painter: &egui::Painter, a: Pos2, b: Pos2, c: Pos2, color: Color32) {
    painter.add(Shape::convex_polygon(vec![a, b, c], color, Stroke::NONE));
}

fn polyline(painter: &egui::Painter, points: Vec<Pos2>, stroke: Stroke, closed: bool) {
    painter.add(Shape::Path(PathShape {
        points,
        closed,
        fill: Color32::TRANSPARENT,
        stroke: stroke.into(),
    }));
}

/// Draw `icon` centred in `rect`. All icons are built from simple shapes, so they
/// stay sharp at any size and need no icon font.
pub fn paint_icon(painter: &egui::Painter, rect: Rect, icon: Icon, color: Color32) {
    let c = rect.center();
    let s = rect.width().min(rect.height());
    let u = s / 16.0; // design grid: 16 units
    let p = |x: f32, y: f32| pos2(c.x + (x - 8.0) * u, c.y + (y - 8.0) * u);
    let line = Stroke::new((1.5 * u).max(1.2), color);
    match icon {
        Icon::Play => tri(painter, p(4.5, 2.5), p(4.5, 13.5), p(13.5, 8.0), color),
        Icon::Pause => {
            let r = CornerRadius::same(1);
            painter.rect_filled(Rect::from_min_max(p(3.5, 2.5), p(6.7, 13.5)), r, color);
            painter.rect_filled(Rect::from_min_max(p(9.3, 2.5), p(12.5, 13.5)), r, color);
        }
        Icon::Next => {
            tri(painter, p(3.0, 3.0), p(3.0, 13.0), p(11.0, 8.0), color);
            painter.rect_filled(Rect::from_min_max(p(11.2, 3.0), p(13.2, 13.0)), 0, color);
        }
        Icon::Prev => {
            tri(painter, p(13.0, 3.0), p(13.0, 13.0), p(5.0, 8.0), color);
            painter.rect_filled(Rect::from_min_max(p(2.8, 3.0), p(4.8, 13.0)), 0, color);
        }
        Icon::Shuffle => {
            polyline(painter, vec![p(1.5, 4.5), p(4.5, 4.5), p(9.5, 11.5), p(12.5, 11.5)], line, false);
            polyline(painter, vec![p(1.5, 11.5), p(4.5, 11.5), p(9.5, 4.5), p(12.5, 4.5)], line, false);
            tri(painter, p(12.0, 2.3), p(12.0, 6.7), p(15.0, 4.5), color);
            tri(painter, p(12.0, 9.3), p(12.0, 13.7), p(15.0, 11.5), color);
        }
        Icon::Repeat | Icon::RepeatOne => {
            polyline(painter, vec![p(11.0, 4.5), p(4.0, 4.5), p(2.0, 6.5), p(2.0, 9.0)], line, false);
            polyline(painter, vec![p(5.0, 11.5), p(12.0, 11.5), p(14.0, 9.5), p(14.0, 7.0)], line, false);
            tri(painter, p(10.5, 2.3), p(10.5, 6.7), p(13.5, 4.5), color);
            tri(painter, p(5.5, 9.3), p(5.5, 13.7), p(2.5, 11.5), color);
            if icon == Icon::RepeatOne {
                painter.text(p(8.0, 8.0), Align2::CENTER_CENTER, "1", font(7.5 * u), color);
            }
        }
        Icon::Heart | Icon::HeartFilled => {
            // A square standing on its corner with a half circle on each upper side.
            let q = |x: f32, y: f32| p(8.0 + (x - 8.0) * 0.88, 8.3 + (y - 8.0) * 0.88);
            let (left, top, right, bottom) = (q(2.5, 8.0), q(8.0, 2.5), q(13.5, 8.0), q(8.0, 13.5));
            let (c1, c2) = (q(5.25, 5.25), q(10.75, 5.25));
            let radius = 3.889 * 0.88 * u;
            if icon == Icon::HeartFilled {
                painter.add(Shape::convex_polygon(vec![left, top, right, bottom], color, Stroke::NONE));
                painter.circle_filled(c1, radius, color);
                painter.circle_filled(c2, radius, color);
            } else {
                let arc = |c: Pos2, from: f32, to: f32| {
                    (0..=12).map(move |i| {
                        let a = (from + (to - from) * i as f32 / 12.0).to_radians();
                        pos2(c.x + radius * a.cos(), c.y + radius * a.sin())
                    })
                };
                let mut points: Vec<Pos2> = arc(c1, 135.0, 315.0).chain(arc(c2, 225.0, 405.0)).collect();
                points.push(bottom);
                // Separate segments: a joined path grows a long spike at the sharp corners.
                let stroke = Stroke::new((1.3 * u).max(1.1), color);
                for i in 0..points.len() {
                    painter.line_segment([points[i], points[(i + 1) % points.len()]], stroke);
                }
            }
        }
        Icon::Volume | Icon::VolumeMuted => {
            painter.add(Shape::convex_polygon(
                vec![p(2.0, 6.0), p(4.5, 6.0), p(8.0, 3.0), p(8.0, 13.0), p(4.5, 10.0), p(2.0, 10.0)],
                color,
                Stroke::NONE,
            ));
            if icon == Icon::Volume {
                let arc = |radius: f32| -> Vec<Pos2> {
                    (0..=8)
                        .map(|i| {
                            let a = -0.9 + 1.8 * i as f32 / 8.0;
                            p(8.5 + radius * a.cos(), 8.0 + radius * a.sin())
                        })
                        .collect()
                };
                polyline(painter, arc(2.5), line, false);
                polyline(painter, arc(5.0), line, false);
            } else {
                painter.line_segment([p(10.5, 6.0), p(14.5, 10.0)], line);
                painter.line_segment([p(14.5, 6.0), p(10.5, 10.0)], line);
            }
        }
        Icon::Queue => {
            for y in [4.0, 8.0, 12.0] {
                painter.line_segment([p(2.5, y), p(13.5, y)], line);
            }
        }
        Icon::Search => {
            painter.circle_stroke(p(7.0, 7.0), 4.3 * u, line);
            painter.line_segment([p(10.2, 10.2), p(14.0, 14.0)], line);
        }
        Icon::Home => {
            polyline(
                painter,
                vec![p(2.5, 8.0), p(8.0, 2.8), p(13.5, 8.0), p(13.5, 13.5), p(2.5, 13.5)],
                line,
                true,
            );
        }
        Icon::Disc => {
            painter.circle_stroke(p(8.0, 8.0), 5.8 * u, line);
            painter.circle_filled(p(8.0, 8.0), 1.6 * u, color);
        }
        Icon::Person => {
            painter.circle_stroke(p(8.0, 5.2), 2.7 * u, line);
            let shoulders: Vec<Pos2> = (0..=10)
                .map(|i| {
                    let a = std::f32::consts::PI * (1.0 + i as f32 / 10.0);
                    p(8.0 + 5.5 * a.cos(), 14.0 + 4.5 * a.sin())
                })
                .collect();
            polyline(painter, shoulders, line, false);
        }
        Icon::Back => polyline(painter, vec![p(10.0, 3.5), p(5.5, 8.0), p(10.0, 12.5)], line, false),
        Icon::Forward => polyline(painter, vec![p(6.0, 3.5), p(10.5, 8.0), p(6.0, 12.5)], line, false),
    }
}

/// A clickable icon. `active` tints it with the accent colour.
pub fn icon_button(ui: &mut Ui, icon: Icon, size: f32, active: bool, hint: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size + 12.0), Sense::click());
    paint_icon_button(ui, rect, &response, icon, size, active);
    response.on_hover_text(hint).on_hover_cursor(CursorIcon::PointingHand)
}

/// Same, at a fixed place.
pub fn icon_button_at(ui: &Ui, rect: Rect, id: Id, icon: Icon, size: f32, active: bool, hint: &str) -> Response {
    let response = ui.interact(rect, id, Sense::click());
    paint_icon_button(ui, rect, &response, icon, size, active);
    response.on_hover_text(hint).on_hover_cursor(CursorIcon::PointingHand)
}

fn paint_icon_button(ui: &Ui, rect: Rect, response: &Response, icon: Icon, size: f32, active: bool) {
    let color = if active {
        theme::ACCENT
    } else if response.hovered() {
        Color32::WHITE
    } else {
        theme::DIM
    };
    let shrink = if response.is_pointer_button_down_on() { 0.92 } else { 1.0 };
    let icon_rect = Rect::from_center_size(rect.center(), Vec2::splat(size * shrink));
    paint_icon(ui.painter(), icon_rect, icon, color);
}

/// The round play/pause button.
pub fn play_button_at(ui: &Ui, center: Pos2, radius: f32, id: Id, playing: bool, loading: bool) -> Response {
    let rect = Rect::from_center_size(center, Vec2::splat(radius * 2.0));
    let response = ui.interact(rect, id, Sense::click());
    let r = if response.is_pointer_button_down_on() {
        radius * 0.94
    } else if response.hovered() {
        radius * 1.05
    } else {
        radius
    };
    ui.painter().circle_filled(center, r, if loading { theme::DIM } else { Color32::WHITE });
    let icon = if playing { Icon::Pause } else { Icon::Play };
    let icon_rect = Rect::from_center_size(center, Vec2::splat(r));
    paint_icon(ui.painter(), icon_rect, icon, theme::BG);
    response.on_hover_cursor(CursorIcon::PointingHand)
}

/// A thin horizontal slider. Returns the response and, while the user is pressing
/// or dragging, the value under the pointer (0..=1).
pub fn bar_slider(ui: &Ui, rect: Rect, id: Id, fraction: f32) -> (Response, Option<f32>) {
    let hit = rect.expand2(vec2(4.0, 8.0));
    let response = ui.interact(hit, id, Sense::click_and_drag());
    let mut picked = None;
    if (response.dragged() || response.is_pointer_button_down_on() || response.clicked())
        && let Some(pos) = response.interact_pointer_pos()
    {
        picked = Some(((pos.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0));
    }
    let shown = picked.unwrap_or(fraction).clamp(0.0, 1.0);
    let hot = response.hovered() || response.dragged();
    let track = Rect::from_center_size(rect.center(), vec2(rect.width(), 4.0));
    let painter = ui.painter();
    painter.rect_filled(track, 2, theme::LINE);
    let filled = Rect::from_min_max(track.min, pos2(track.left() + track.width() * shown, track.bottom()));
    painter.rect_filled(filled, 2, if hot { theme::ACCENT } else { theme::TEXT });
    if hot {
        painter.circle_filled(pos2(filled.right(), track.center().y), 6.0, Color32::WHITE);
    }
    (response, picked)
}

/// Paint cover art (or a placeholder tile while it loads).
pub fn cover(ui: &Ui, images: &mut Images, rect: Rect, url: Option<&str>, size: Size, round: bool) {
    let radius = if round {
        CornerRadius::same((rect.width() / 2.0) as u8)
    } else {
        CornerRadius::same(if rect.width() > 80.0 { 8 } else { 4 })
    };
    match url.and_then(|u| images.get(u, size)) {
        Some(texture) => {
            egui::Image::from_texture((texture, rect.size()))
                .corner_radius(radius)
                .paint_at(ui, rect);
        }
        None => {
            ui.painter().rect_filled(rect, radius, theme::CARD);
            let icon = if round { Icon::Person } else { Icon::Disc };
            let icon_rect = Rect::from_center_size(rect.center(), rect.size() * 0.4);
            paint_icon(ui.painter(), icon_rect, icon, theme::FAINT);
        }
    }
}

/// Paint one line of text clipped to `rect`; returns the area the text covers.
pub fn clipped_text(ui: &Ui, rect: Rect, text: &str, size: f32, color: Color32) -> Rect {
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    let drawn = painter.text(
        pos2(rect.left(), rect.center().y),
        Align2::LEFT_CENTER,
        text,
        font(size),
        color,
    );
    drawn.intersect(rect)
}

// ---- track rows --------------------------------------------------------

/// Something the user asked for inside a list; the caller decides what to do.
#[derive(Clone, Debug)]
pub enum Action {
    /// Play the list starting at this row.
    PlayAt(usize),
    Queue(Track),
    PlayNext(Track),
    SetLiked(Track, bool),
    AddToPlaylist { playlist_id: String, playlist_name: String, track_id: String },
    OpenAlbum(String),
    OpenArtist(String),
    /// Remove this entry (queue view only).
    Remove(usize),
}

/// Read-only bits of app state the rows need.
pub struct Env<'a> {
    pub images: &'a mut Images,
    pub liked: &'a HashSet<String>,
    pub now_playing: Option<&'a str>,
    pub is_playing: bool,
    pub playlists: &'a [PlaylistSummary],
}

#[derive(Clone, Copy)]
pub struct RowOptions {
    pub show_cover: bool,
    pub show_album: bool,
    /// Offer "Remove from queue" in the menu.
    pub removable: bool,
}

impl Default for RowOptions {
    fn default() -> Self {
        Self {
            show_cover: true,
            show_album: true,
            removable: false,
        }
    }
}

pub const ROW_HEIGHT: f32 = 54.0;

/// A list of tracks. Only the rows inside the visible area are laid out, so a
/// playlist with thousands of tracks costs the same as one with twenty.
pub fn track_rows(ui: &mut Ui, env: &mut Env<'_>, tracks: &[&Track], options: RowOptions, id_salt: &str) -> Option<Action> {
    if tracks.is_empty() {
        return None;
    }
    let width = ui.available_width();
    let (area, _) = ui.allocate_exact_size(vec2(width, ROW_HEIGHT * tracks.len() as f32), Sense::hover());
    let clip = ui.clip_rect();
    let first = (((clip.top() - area.top()) / ROW_HEIGHT).floor().max(0.0) as usize).min(tracks.len());
    let last = (((clip.bottom() - area.top()) / ROW_HEIGHT).ceil().max(0.0) as usize).min(tracks.len());
    let base_id = ui.scope_id().with(id_salt);

    let mut action = None;
    for index in first..last {
        let rect = Rect::from_min_size(
            pos2(area.left(), area.top() + index as f32 * ROW_HEIGHT),
            vec2(width, ROW_HEIGHT),
        );
        if let Some(a) = track_row(ui, env, tracks[index], index, rect, options, base_id.with(index)) {
            action = Some(a);
        }
    }
    action
}

fn track_row(ui: &mut Ui, env: &mut Env<'_>, track: &Track, index: usize, rect: Rect, options: RowOptions, id: Id) -> Option<Action> {
    let mut action = None;
    let response = ui.interact(rect, id, Sense::click());
    let menu_open = response.context_menu_opened();
    let hovered = response.hovered() || menu_open;
    let is_current = env.now_playing == Some(track.id.as_str());
    let inner = rect.shrink2(vec2(0.0, 2.0));
    if hovered {
        ui.painter().rect_filled(inner, 6, theme::HOVER);
    }

    // Columns, left to right.
    let mut x = rect.left() + 8.0;
    let index_rect = Rect::from_min_size(pos2(x, rect.top()), vec2(30.0, rect.height()));
    x += 34.0;
    let cover_rect = options.show_cover.then(|| {
        let r = Rect::from_min_size(pos2(x, rect.center().y - 20.0), Vec2::splat(40.0));
        x += 52.0;
        r
    });
    let right = rect.right() - 10.0;
    let duration_rect = Rect::from_min_max(pos2(right - 46.0, rect.top()), pos2(right, rect.bottom()));
    let heart_rect = Rect::from_center_size(pos2(duration_rect.left() - 20.0, rect.center().y), Vec2::splat(28.0));
    let text_right = heart_rect.left() - 10.0;
    let wide = options.show_album && text_right - x > 420.0;
    let title_right = if wide { x + (text_right - x) * 0.58 } else { text_right };
    let title_rect = Rect::from_min_max(pos2(x, rect.top()), pos2(title_right - 12.0, rect.bottom()));
    let album_rect = wide.then(|| Rect::from_min_max(pos2(title_right, rect.top()), pos2(text_right, rect.bottom())));

    // Index, or a play button while hovering.
    if hovered && track.loaded {
        let play = icon_button_at(ui, index_rect, id.with("play"), if is_current && env.is_playing { Icon::Pause } else { Icon::Play }, 13.0, false, "Play");
        if play.clicked() {
            action = Some(Action::PlayAt(index));
        }
    } else if is_current {
        paint_now_playing_mark(ui, index_rect, env.is_playing);
    } else {
        ui.painter().text(index_rect.center(), Align2::CENTER_CENTER, index + 1, font(13.0), theme::FAINT);
    }

    if let Some(r) = cover_rect {
        cover(ui, env.images, r, track.thumb.as_deref(), Size::Thumb, false);
    }

    if !track.loaded {
        // Metadata still on its way: grey bars instead of text.
        let bar = |y: f32, w: f32| Rect::from_min_size(pos2(title_rect.left(), rect.center().y + y), vec2(w, 9.0));
        ui.painter().rect_filled(bar(-12.0, 180.0_f32.min(title_rect.width())), 4, theme::CARD);
        ui.painter().rect_filled(bar(5.0, 110.0_f32.min(title_rect.width())), 4, theme::CARD);
    } else {
        let name_rect = Rect::from_min_max(title_rect.min, pos2(title_rect.right(), rect.center().y + 1.0));
        let artist_rect = Rect::from_min_max(pos2(title_rect.left(), rect.center().y + 1.0), title_rect.max);
        let name_color = if is_current { theme::ACCENT } else { theme::TEXT };
        clipped_text(ui, name_rect.translate(vec2(0.0, 3.0)), &track.name, 14.0, name_color);

        let artists = track.artist_line();
        let drawn = clipped_text(ui, artist_rect.translate(vec2(0.0, -4.0)), &artists, 12.5, theme::DIM);
        if let Some(first) = track.artists.first().filter(|a| !a.id.is_empty()) {
            let link = ui.interact(drawn, id.with("artist"), Sense::click());
            if link.hovered() {
                ui.painter().line_segment([drawn.left_bottom() + vec2(0.0, -2.0), drawn.right_bottom() + vec2(0.0, -2.0)], Stroke::new(1.0, theme::DIM));
            }
            if link.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                action = Some(Action::OpenArtist(first.id.clone()));
            }
        }

        if let Some(album_rect) = album_rect {
            let drawn = clipped_text(ui, album_rect.shrink2(vec2(0.0, 16.0)), &track.album, 13.0, theme::DIM);
            if !track.album_id.is_empty() {
                let link = ui.interact(drawn, id.with("album"), Sense::click());
                if link.hovered() {
                    ui.painter().line_segment([drawn.left_bottom(), drawn.right_bottom()], Stroke::new(1.0, theme::DIM));
                }
                if link.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                    action = Some(Action::OpenAlbum(track.album_id.clone()));
                }
            }
        }

        let liked = env.liked.contains(&track.id);
        if liked || hovered {
            let icon = if liked { Icon::HeartFilled } else { Icon::Heart };
            let hint = if liked { "Remove from Liked Songs" } else { "Save to Liked Songs" };
            if icon_button_at(ui, heart_rect, id.with("heart"), icon, 15.0, liked, hint).clicked() {
                action = Some(Action::SetLiked(track.clone(), !liked));
            }
        }
        ui.painter().text(
            pos2(duration_rect.right(), rect.center().y),
            Align2::RIGHT_CENTER,
            format_duration(track.duration_ms),
            font(13.0),
            theme::DIM,
        );
    }

    if track.loaded {
        if response.double_clicked() {
            action = Some(Action::PlayAt(index));
        }
        response.context_menu(|ui| {
            if let Some(a) = track_menu(ui, env, track, index, options) {
                action = Some(a);
                ui.close();
            }
        });
    }
    action
}

fn track_menu(ui: &mut Ui, env: &Env<'_>, track: &Track, index: usize, options: RowOptions) -> Option<Action> {
    let mut action = None;
    ui.set_min_width(210.0);
    if ui.button("Play").clicked() {
        action = Some(Action::PlayAt(index));
    }
    if ui.button("Play next").clicked() {
        action = Some(Action::PlayNext(track.clone()));
    }
    if ui.button("Add to queue").clicked() {
        action = Some(Action::Queue(track.clone()));
    }
    if options.removable && ui.button("Remove from queue").clicked() {
        action = Some(Action::Remove(index));
    }
    ui.separator();
    let liked = env.liked.contains(&track.id);
    let label = if liked { "Remove from Liked Songs" } else { "Save to Liked Songs" };
    if ui.button(label).clicked() {
        action = Some(Action::SetLiked(track.clone(), !liked));
    }
    let editable: Vec<&PlaylistSummary> = env.playlists.iter().filter(|p| p.editable).collect();
    if !editable.is_empty() {
        ui.menu_button("Add to playlist", |ui| {
            egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                ui.set_min_width(200.0);
                for playlist in editable {
                    if ui.button(playlist.name.as_str()).clicked() {
                        action = Some(Action::AddToPlaylist {
                            playlist_id: playlist.id.clone(),
                            playlist_name: playlist.name.clone(),
                            track_id: track.id.clone(),
                        });
                    }
                }
            });
        });
    }
    ui.separator();
    if !track.album_id.is_empty() && ui.button("Go to album").clicked() {
        action = Some(Action::OpenAlbum(track.album_id.clone()));
    }
    for artist in track.artists.iter().filter(|a| !a.id.is_empty()).take(4) {
        if ui.button(format!("Go to {}", artist.name)).clicked() {
            action = Some(Action::OpenArtist(artist.id.clone()));
        }
    }
    if ui.button("Copy song link").clicked() {
        ui.ctx().copy_text(format!("https://open.spotify.com/track/{}", track.id));
        ui.close();
    }
    action
}

/// Three little bars marking the track that is playing.
fn paint_now_playing_mark(ui: &Ui, rect: Rect, playing: bool) {
    let c = rect.center();
    let heights: [f32; 3] = if playing { [10.0, 14.0, 7.0] } else { [4.0, 4.0, 4.0] };
    for (i, h) in heights.iter().enumerate() {
        let x = c.x - 6.0 + i as f32 * 5.0;
        let bar = Rect::from_min_max(pos2(x, c.y + 7.0 - h), pos2(x + 3.0, c.y + 7.0));
        ui.painter().rect_filled(bar, 1, theme::ACCENT);
    }
}

// ---- cards -------------------------------------------------------------

pub struct Card<'a> {
    pub title: &'a str,
    pub subtitle: &'a str,
    pub image: Option<&'a str>,
    pub round: bool,
}

pub const CARD_MIN_WIDTH: f32 = 150.0;
const CARD_GAP: f32 = 14.0;

/// A wrapping grid of cover cards; returns the index that was clicked.
/// `max_rows` limits the grid (for "top results" strips).
pub fn card_grid(ui: &mut Ui, images: &mut Images, cards: &[Card<'_>], max_rows: Option<usize>, id_salt: &str) -> Option<usize> {
    if cards.is_empty() {
        return None;
    }
    let width = ui.available_width();
    let columns = (((width + CARD_GAP) / (CARD_MIN_WIDTH + CARD_GAP)).floor() as usize).max(1);
    let card_w = (width - CARD_GAP * (columns as f32 - 1.0)) / columns as f32;
    let card_h = card_w + 58.0;
    let mut rows = cards.len().div_ceil(columns);
    if let Some(max) = max_rows {
        rows = rows.min(max);
    }
    let shown = (rows * columns).min(cards.len());
    let (area, _) = ui.allocate_exact_size(vec2(width, rows as f32 * (card_h + CARD_GAP)), Sense::hover());
    let clip = ui.clip_rect();
    let base_id = ui.scope_id().with(id_salt);

    let mut clicked = None;
    for (i, card) in cards.iter().enumerate().take(shown) {
        let (row, col) = (i / columns, i % columns);
        let rect = Rect::from_min_size(
            pos2(area.left() + col as f32 * (card_w + CARD_GAP), area.top() + row as f32 * (card_h + CARD_GAP)),
            vec2(card_w, card_h),
        );
        if !clip.intersects(rect) {
            continue;
        }
        let response = ui.interact(rect, base_id.with(i), Sense::click());
        let fill = if response.hovered() { theme::HOVER } else { theme::PANEL };
        ui.painter().rect_filled(rect, 10, fill);
        let image_rect = Rect::from_min_size(rect.min + vec2(10.0, 10.0), Vec2::splat(card_w - 20.0));
        cover(ui, images, image_rect, card.image, Size::Cover, card.round);
        let text_left = rect.left() + 12.0;
        let title_rect = Rect::from_min_size(pos2(text_left, image_rect.bottom() + 8.0), vec2(card_w - 24.0, 20.0));
        clipped_text(ui, title_rect, card.title, 14.0, theme::TEXT);
        let sub_rect = Rect::from_min_size(pos2(text_left, title_rect.bottom()), vec2(card_w - 24.0, 18.0));
        clipped_text(ui, sub_rect, card.subtitle, 12.5, theme::DIM);
        if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
            clicked = Some(i);
        }
    }
    clicked
}

/// Accent-coloured pill button.
pub fn primary_button(ui: &mut Ui, label: &str) -> Response {
    let button = egui::Button::new(egui::RichText::new(label).color(theme::BG).strong())
        .fill(theme::ACCENT)
        .corner_radius(CornerRadius::same(16))
        .min_size(vec2(0.0, 32.0));
    ui.add(button).on_hover_cursor(CursorIcon::PointingHand)
}
