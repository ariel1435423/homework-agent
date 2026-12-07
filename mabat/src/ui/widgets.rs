//! Hand-drawn controls: icons, sliders and the grid of video cards.

use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, Id, Pos2, Rect, Response, Sense, Shape,
    Stroke, StrokeKind, Ui, Vec2, epaint::PathShape, pos2, text::LayoutJob, vec2,
};

use super::{
    images::Images,
    theme::{self, font},
};
use crate::{
    library::Library,
    model::{Channel, Video, format_age, format_clock, format_views, format_watching, platform_of},
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Icon {
    Play,
    Pause,
    Next,
    Prev,
    Stop,
    Volume,
    VolumeMuted,
    Queue,
    Search,
    Home,
    Back,
    Forward,
    Bookmark,
    Clock,
    Fullscreen,
    /// On air: a dot with waves around it.
    Live,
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
        Icon::Stop => {
            painter.rect_filled(Rect::from_min_max(p(3.5, 3.5), p(12.5, 12.5)), CornerRadius::same(1), color);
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
        Icon::Back => polyline(painter, vec![p(10.0, 3.5), p(5.5, 8.0), p(10.0, 12.5)], line, false),
        Icon::Forward => polyline(painter, vec![p(6.0, 3.5), p(10.5, 8.0), p(6.0, 12.5)], line, false),
        Icon::Bookmark => polyline(
            painter,
            vec![p(4.0, 2.5), p(12.0, 2.5), p(12.0, 13.5), p(8.0, 10.2), p(4.0, 13.5)],
            line,
            true,
        ),
        Icon::Clock => {
            painter.circle_stroke(p(8.0, 8.0), 5.8 * u, line);
            polyline(painter, vec![p(8.0, 4.6), p(8.0, 8.0), p(10.6, 9.6)], line, false);
        }
        Icon::Live => {
            painter.circle_filled(p(8.0, 8.0), 2.2 * u, color);
            painter.circle_stroke(p(8.0, 8.0), 5.0 * u, Stroke::new((1.3 * u).max(1.0), color.gamma_multiply(0.75)));
            painter.circle_stroke(p(8.0, 8.0), 7.4 * u, Stroke::new((1.1 * u).max(1.0), color.gamma_multiply(0.4)));
        }
        Icon::Fullscreen => {
            for (cx, cy, dx, dy) in [(2.5, 2.5, 1.0, 1.0), (13.5, 2.5, -1.0, 1.0), (2.5, 13.5, 1.0, -1.0), (13.5, 13.5, -1.0, -1.0)] {
                polyline(painter, vec![p(cx + 4.0 * dx, cy), p(cx, cy), p(cx, cy + 4.0 * dy)], line, false);
            }
        }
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

/// Paint a video thumbnail (or a placeholder tile while it loads).
pub fn thumbnail(ui: &Ui, images: &mut Images, rect: Rect, url: Option<&str>) {
    let radius = CornerRadius::same(if rect.width() > 140.0 { 8 } else { 4 });
    match url.and_then(|u| images.get(u)) {
        Some(texture) => {
            egui::Image::from_texture((texture, rect.size()))
                .corner_radius(radius)
                .paint_at(ui, rect);
        }
        None => {
            ui.painter().rect_filled(rect, radius, theme::CARD);
            let icon_rect = Rect::from_center_size(rect.center(), Vec2::splat(rect.height() * 0.3));
            paint_icon(ui.painter(), icon_rect, Icon::Play, theme::FAINT);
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

/// Accent-coloured pill button.
pub fn primary_button(ui: &mut Ui, label: &str) -> Response {
    let button = egui::Button::new(egui::RichText::new(label).color(theme::BG).strong())
        .fill(theme::ACCENT)
        .corner_radius(CornerRadius::same(16))
        .min_size(vec2(0.0, 32.0));
    ui.add(button).on_hover_cursor(CursorIcon::PointingHand)
}

// ---- video cards -------------------------------------------------------

/// Something the user asked for on a card; the caller decides what to do.
#[derive(Clone, Debug)]
pub enum Action {
    Play(Video),
    PlayNext(Video),
    Enqueue(Video),
    ToggleSaved(Video),
    OpenChannel(Channel),
    /// Drop from the watch history.
    Forget(Video),
    /// Queue view only: positions among the queued videos.
    JumpTo(usize),
    RemoveQueued(usize),
}

/// Read-only bits of app state the cards need.
pub struct Env<'a> {
    pub images: &'a mut Images,
    pub library: &'a Library,
    /// `Video::key` of what is playing.
    pub now_playing: Option<&'a str>,
    /// Unix seconds, for "3 days ago".
    pub now: i64,
}

#[derive(Clone, Copy, Default, PartialEq)]
pub enum GridKind {
    #[default]
    Normal,
    /// Cards offer "Remove from history".
    History,
    /// Cards are queued videos: a click jumps to them.
    Queue,
}

const CARD_MIN_WIDTH: f32 = 220.0;
const CARD_GAP: f32 = 16.0;
const CARD_TEXT_HEIGHT: f32 = 68.0;

/// A wrapping grid of video cards. Only the cards inside the visible area are laid
/// out, so a long history costs the same as a short one. `max_rows` limits the grid
/// (for strips such as "Continue watching").
pub fn video_grid(
    ui: &mut Ui,
    env: &mut Env<'_>,
    videos: &[Video],
    kind: GridKind,
    max_rows: Option<usize>,
    id_salt: &str,
) -> Option<Action> {
    if videos.is_empty() {
        return None;
    }
    let width = ui.available_width();
    let columns = (((width + CARD_GAP) / (CARD_MIN_WIDTH + CARD_GAP)).floor() as usize).max(1);
    let card_w = ((width - CARD_GAP * (columns as f32 - 1.0)) / columns as f32).floor();
    let thumb_h = (card_w * 9.0 / 16.0).round();
    let card_h = thumb_h + CARD_TEXT_HEIGHT;
    let mut rows = videos.len().div_ceil(columns);
    if let Some(max) = max_rows {
        rows = rows.min(max);
    }
    let shown = (rows * columns).min(videos.len());
    let (area, _) = ui.allocate_exact_size(vec2(width, rows as f32 * (card_h + CARD_GAP)), Sense::hover());
    let clip = ui.clip_rect();
    let base_id = ui.scope_id().with(id_salt);

    let mut action = None;
    for (i, video) in videos.iter().enumerate().take(shown) {
        let (row, col) = (i / columns, i % columns);
        let rect = Rect::from_min_size(
            pos2(area.left() + col as f32 * (card_w + CARD_GAP), area.top() + row as f32 * (card_h + CARD_GAP)),
            vec2(card_w, card_h),
        );
        if !clip.intersects(rect) {
            continue;
        }
        if let Some(a) = video_card(ui, env, video, rect, thumb_h, kind, i, base_id.with(i)) {
            action = Some(a);
        }
    }
    action
}

#[allow(clippy::too_many_arguments)]
fn video_card(
    ui: &mut Ui,
    env: &mut Env<'_>,
    video: &Video,
    rect: Rect,
    thumb_h: f32,
    kind: GridKind,
    index: usize,
    id: Id,
) -> Option<Action> {
    let mut action = None;
    let response = ui.interact(rect, id, Sense::click());
    if response.hovered() {
        ui.painter().rect_filled(rect.expand(6.0), 12, theme::PANEL);
    }

    // Thumbnail with its badges.
    let thumb = Rect::from_min_size(rect.min, vec2(rect.width(), thumb_h));
    thumbnail(ui, env.images, thumb, video.thumbnail().as_deref());
    let painter = ui.painter();
    let is_current = env.now_playing == Some(video.key());
    if is_current {
        painter.rect_stroke(thumb, 8, Stroke::new(2.0, theme::ACCENT), StrokeKind::Inside);
    }
    let badge = if video.live {
        Some(("LIVE".to_string(), theme::DANGER))
    } else if video.duration > 0 {
        Some((format_clock(video.duration), Color32::from_black_alpha(215)))
    } else {
        None
    };
    if let Some((text, fill)) = badge {
        let galley = painter.layout_no_wrap(text, font(11.5), Color32::WHITE);
        let size = galley.size() + vec2(10.0, 4.0);
        let badge_rect = Rect::from_min_size(thumb.right_bottom() - size - vec2(6.0, 6.0), size);
        painter.rect_filled(badge_rect, 4, fill);
        painter.galley(badge_rect.min + vec2(5.0, 2.0), galley, Color32::WHITE);
    }
    if let Some(watched) = env.library.watched(video).filter(|_| !video.live) {
        let length = watched.video.duration.max(video.duration);
        if length > 0 && watched.position > 0 {
            let done = (watched.position as f32 / length as f32).clamp(0.0, 1.0);
            let bar = Rect::from_min_max(pos2(thumb.left() + 4.0, thumb.bottom() - 4.0), pos2(thumb.right() - 4.0, thumb.bottom() - 1.0));
            painter.rect_filled(bar, 2, Color32::from_black_alpha(160));
            let filled = Rect::from_min_max(bar.min, pos2(bar.left() + bar.width() * done, bar.bottom()));
            painter.rect_filled(filled, 2, theme::ACCENT);
        }
    }

    // Title: up to two lines.
    let mut job = LayoutJob::simple(
        video.title.clone(),
        font(14.0),
        if is_current { theme::ACCENT } else { theme::TEXT },
        rect.width() - 4.0,
    );
    job.wrap.max_rows = 2;
    job.wrap.break_anywhere = false;
    let title = painter.layout_job(job);
    painter.galley(pos2(rect.left() + 2.0, thumb.bottom() + 8.0), title, theme::TEXT);

    // Channel (clickable) and the small print after it.
    let meta_rect = Rect::from_min_size(pos2(rect.left() + 2.0, thumb.bottom() + 46.0), vec2(rect.width() - 4.0, 18.0));
    let mut details = Vec::new();
    if video.live {
        // A broadcast: where it is, and how many are watching.
        if !video.channel_id.is_empty() {
            details.push(platform_of(&video.channel_id).name().to_string());
        }
        if let Some(viewers) = video.views {
            details.push(format_watching(viewers));
        }
    } else {
        if let Some(views) = video.views {
            details.push(format_views(views));
        }
        if let Some(published) = video.published {
            details.push(format_age(published, env.now));
        }
    }
    let mut left = meta_rect.left();
    if !video.channel.is_empty() {
        let drawn = clipped_text(ui, meta_rect, &video.channel, 12.5, theme::DIM);
        left = drawn.right();
        if let Some(channel) = video.channel_ref() {
            let channel_response = ui
                .interact(drawn, id.with("channel"), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand);
            if channel_response.hovered() {
                clipped_text(ui, meta_rect, &video.channel, 12.5, theme::TEXT);
            }
            if channel_response.clicked() {
                action = Some(Action::OpenChannel(channel));
            }
        }
        if !details.is_empty() {
            details.insert(0, String::new());
        }
    }
    if !details.is_empty() && left < meta_rect.right() - 20.0 {
        let rest = Rect::from_min_max(pos2(left, meta_rect.top()), meta_rect.max);
        clipped_text(ui, rest, &details.join(" \u{b7} "), 12.5, theme::FAINT);
    }

    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    if response.clicked() && action.is_none() {
        action = Some(match kind {
            GridKind::Queue => Action::JumpTo(index),
            _ => Action::Play(video.clone()),
        });
    }
    response.context_menu(|ui| {
        if let Some(a) = card_menu(ui, env.library, video, kind, index) {
            action = Some(a);
        }
    });
    action
}

fn card_menu(ui: &mut Ui, library: &Library, video: &Video, kind: GridKind, index: usize) -> Option<Action> {
    ui.set_min_width(190.0);
    let mut action = None;
    let mut pick = |ui: &mut Ui, label: &str, a: Action| {
        if ui.button(label).clicked() {
            action = Some(a);
            ui.close();
        }
    };
    if kind == GridKind::Queue {
        pick(ui, "Play now", Action::JumpTo(index));
        pick(ui, "Remove from queue", Action::RemoveQueued(index));
    } else {
        pick(ui, "Play", Action::Play(video.clone()));
        pick(ui, "Play next", Action::PlayNext(video.clone()));
        pick(ui, "Add to queue", Action::Enqueue(video.clone()));
    }
    ui.separator();
    let saved = library.is_saved(video);
    pick(ui, if saved { "Remove from Saved" } else { "Save for later" }, Action::ToggleSaved(video.clone()));
    if let Some(channel) = video.channel_ref() {
        pick(ui, "Go to channel", Action::OpenChannel(channel));
    }
    if kind == GridKind::History {
        pick(ui, "Remove from history", Action::Forget(video.clone()));
    }
    ui.separator();
    if ui.button("Copy link").clicked() {
        ui.ctx().copy_text(video.url.clone());
        ui.close();
    }
    if video.url.starts_with("http") && ui.button("Open in browser").clicked() {
        let _ = open::that(&video.url);
        ui.close();
    }
    action
}
