//! Spotify Web API client (api.spotify.com), used for the library, search and
//! album/artist pages. Talks to the user's own registered app.
//!
//! Responses are read as loose JSON rather than strict structs: Spotify renamed
//! and dropped fields in 2026 (`tracks` -> `items`, `track` -> `item`, ...), and a
//! tolerant reader keeps working across those variations.

use std::{
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, Instant},
};

use serde_json::Value;
use tokio::sync::Mutex;

use crate::{
    model::{AlbumSummary, ArtistRef, ArtistSummary, PlaylistSummary, SearchResults, Track},
    oauth,
};

const API: &str = "https://api.spotify.com/v1";

#[derive(Debug, Clone)]
pub enum ApiError {
    /// The refresh token no longer works: the user has to log in again.
    Auth(String),
    Http { status: u16, message: String },
    Network(String),
}

impl ApiError {
    pub fn status(&self) -> Option<u16> {
        match self {
            ApiError::Http { status, .. } => Some(*status),
            _ => None,
        }
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ApiError::Auth(m) => write!(f, "Login expired: {m}"),
            ApiError::Http { status: 429, message } => {
                write!(f, "Spotify is rate-limiting this app, try again in a bit. {message}")
            }
            ApiError::Http { status: 403, message } => write!(f, "Spotify refused (403): {message}"),
            ApiError::Http { status, message } => write!(f, "Spotify error {status}: {message}"),
            ApiError::Network(m) => write!(f, "Network problem: {m}"),
        }
    }
}

struct Token {
    access: String,
    expires_at: Instant,
    refresh: String,
}

pub struct WebApi {
    http: reqwest::Client,
    client_id: String,
    token: Mutex<Token>,
    /// Called with the new refresh token whenever Spotify rotates it.
    on_new_refresh_token: Box<dyn Fn(&str) + Send + Sync>,
    /// Page size for list endpoints; lowered automatically if Spotify rejects it.
    page_limit: AtomicU32,
}

pub struct Page<T> {
    pub items: Vec<T>,
    pub total: u32,
    /// Number of raw entries consumed (including ones we could not show).
    pub consumed: u32,
    pub has_more: bool,
}

impl WebApi {
    pub fn new(
        http: reqwest::Client,
        client_id: String,
        access_token: Option<(String, u64)>,
        refresh_token: String,
        on_new_refresh_token: Box<dyn Fn(&str) + Send + Sync>,
    ) -> Self {
        let (access, expires_at) = match access_token {
            Some((t, secs)) => (t, Instant::now() + Duration::from_secs(secs)),
            None => (String::new(), Instant::now()),
        };
        Self {
            http,
            client_id,
            token: Mutex::new(Token {
                access,
                expires_at,
                refresh: refresh_token,
            }),
            on_new_refresh_token,
            page_limit: AtomicU32::new(50),
        }
    }

    async fn bearer(&self, force_refresh: bool) -> Result<String, ApiError> {
        let mut tok = self.token.lock().await;
        let fresh = !tok.access.is_empty()
            && tok.expires_at > Instant::now() + Duration::from_secs(60);
        if fresh && !force_refresh {
            return Ok(tok.access.clone());
        }
        if tok.refresh.is_empty() {
            return Err(ApiError::Auth("no refresh token".into()));
        }
        match oauth::refresh(&self.http, &self.client_id, &tok.refresh).await {
            Ok(new) => {
                tok.access = new.access_token;
                tok.expires_at = Instant::now() + Duration::from_secs(new.expires_in);
                if let Some(r) = new.refresh_token
                    && !r.is_empty()
                    && r != tok.refresh
                {
                    (self.on_new_refresh_token)(&r);
                    tok.refresh = r;
                }
                Ok(tok.access.clone())
            }
            Err(e) if e.contains("Could not reach") => Err(ApiError::Network(e)),
            Err(e) => Err(ApiError::Auth(e)),
        }
    }

    async fn request(
        &self,
        method: reqwest::Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<&Value>,
    ) -> Result<Value, ApiError> {
        let url = if path.starts_with("http") {
            path.to_string()
        } else {
            format!("{API}{path}")
        };
        let mut force_refresh = false;
        let mut waited = false;
        loop {
            let token = self.bearer(force_refresh).await?;
            let mut req = self
                .http
                .request(method.clone(), &url)
                .bearer_auth(token)
                .query(query);
            if let Some(b) = body {
                req = req.json(b);
            } else if method != reqwest::Method::GET {
                req = req.header(reqwest::header::CONTENT_LENGTH, "0");
            }
            let resp = req
                .send()
                .await
                .map_err(|e| ApiError::Network(e.to_string()))?;
            let status = resp.status().as_u16();
            let retry_after = resp
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<u64>().ok());
            let text = resp
                .text()
                .await
                .map_err(|e| ApiError::Network(e.to_string()))?;

            if status == 401 && !force_refresh {
                force_refresh = true;
                continue;
            }
            if status == 429 && !waited {
                if let Some(secs) = retry_after.filter(|s| *s <= 5) {
                    waited = true;
                    tokio::time::sleep(Duration::from_secs(secs + 1)).await;
                    continue;
                }
            }
            if !(200..300).contains(&status) {
                let message = serde_json::from_str::<Value>(&text)
                    .ok()
                    .and_then(|v| v["error"]["message"].as_str().map(str::to_owned))
                    .unwrap_or_else(|| text.chars().take(200).collect());
                let message = match (status, retry_after) {
                    (429, Some(s)) => format!("{message} (retry after {s}s)"),
                    _ => message,
                };
                log::warn!("{method} {path} -> {status}: {message}");
                return Err(ApiError::Http { status, message });
            }
            if text.trim().is_empty() {
                return Ok(Value::Null);
            }
            return serde_json::from_str(&text)
                .map_err(|e| ApiError::Network(format!("unreadable response: {e}")));
        }
    }

    async fn get(&self, path: &str, query: &[(&str, String)]) -> Result<Value, ApiError> {
        self.request(reqwest::Method::GET, path, query, None).await
    }

    /// GET a paged list. If Spotify says the page size is too large, fall back to 10
    /// (the limit for apps in "development mode") and remember that.
    async fn get_paged(
        &self,
        path: &str,
        offset: u32,
        extra: &[(&str, String)],
        max_limit: u32,
    ) -> Result<Value, ApiError> {
        loop {
            let limit = self.page_limit.load(Ordering::Relaxed).min(max_limit);
            let mut query = vec![("limit", limit.to_string()), ("offset", offset.to_string())];
            query.extend(extra.iter().cloned());
            match self.get(path, &query).await {
                Err(ApiError::Http { status: 400, message })
                    if limit > 10 && message.to_lowercase().contains("limit") =>
                {
                    self.page_limit.store(10, Ordering::Relaxed);
                }
                other => return other,
            }
        }
    }

    // ---- account -------------------------------------------------------

    /// Returns (user id, display name).
    pub async fn me(&self) -> Result<(String, String), ApiError> {
        let v = self.get("/me", &[]).await?;
        let id = str_of(&v["id"]);
        let name = v["display_name"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| id.clone());
        Ok((id, name))
    }

    // ---- library -------------------------------------------------------

    pub async fn liked_tracks(&self, offset: u32) -> Result<Page<Track>, ApiError> {
        let v = self.get_paged("/me/tracks", offset, &[], 50).await?;
        Ok(page_of(&v, |item| parse_track(&item["track"], None)))
    }

    pub async fn my_playlists(&self, offset: u32, my_id: &str) -> Result<Page<PlaylistSummary>, ApiError> {
        let v = self.get_paged("/me/playlists", offset, &[], 50).await?;
        Ok(page_of(&v, |item| parse_playlist(item, my_id)))
    }

    pub async fn saved_albums(&self, offset: u32) -> Result<Page<AlbumSummary>, ApiError> {
        let v = self.get_paged("/me/albums", offset, &[], 50).await?;
        Ok(page_of(&v, |item| parse_album(&item["album"])))
    }

    /// Followed artists use cursor paging: pass the last artist ID as `after`.
    pub async fn followed_artists(
        &self,
        after: Option<&str>,
    ) -> Result<(Vec<ArtistSummary>, Option<String>), ApiError> {
        let mut query = vec![("type", "artist".to_string()), ("limit", "50".to_string())];
        if let Some(a) = after {
            query.push(("after", a.to_string()));
        }
        let v = self.get("/me/following", &query).await?;
        let block = &v["artists"];
        let items = array(&block["items"]).iter().filter_map(parse_artist).collect();
        let next = block["cursors"]["after"].as_str().map(str::to_owned);
        Ok((items, next))
    }

    pub async fn top_tracks(&self) -> Result<Vec<Track>, ApiError> {
        let v = self
            .get_paged("/me/top/tracks", 0, &[("time_range", "short_term".into())], 30)
            .await?;
        Ok(page_of(&v, |item| parse_track(item, None)).items)
    }

    pub async fn recently_played(&self) -> Result<Vec<Track>, ApiError> {
        let limit = self.page_limit.load(Ordering::Relaxed).min(40);
        let v = self
            .get("/me/player/recently-played", &[("limit", limit.to_string())])
            .await?;
        let mut seen = std::collections::HashSet::new();
        Ok(array(&v["items"])
            .iter()
            .filter_map(|item| parse_track(&item["track"], None))
            .filter(|t| seen.insert(t.id.clone()))
            .collect())
    }

    /// Which of these track IDs are in Liked Songs.
    pub async fn tracks_saved(&self, ids: &[String]) -> Result<Vec<bool>, ApiError> {
        let mut out = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(40) {
            let uris = chunk
                .iter()
                .map(|id| format!("spotify:track:{id}"))
                .collect::<Vec<_>>()
                .join(",");
            let v = match self.get("/me/library/contains", &[("uris", uris)]).await {
                // Older apps still have the per-type endpoint instead.
                Err(e) if matches!(e.status(), Some(400 | 404)) => {
                    self.get("/me/tracks/contains", &[("ids", chunk.join(","))]).await?
                }
                other => other?,
            };
            out.extend(array(&v).iter().map(|b| b.as_bool().unwrap_or(false)));
        }
        out.resize(ids.len(), false);
        Ok(out)
    }

    pub async fn set_track_saved(&self, id: &str, saved: bool) -> Result<(), ApiError> {
        let method = if saved {
            reqwest::Method::PUT
        } else {
            reqwest::Method::DELETE
        };
        let uri = format!("spotify:track:{id}");
        match self
            .request(method.clone(), "/me/library", &[("uris", uri)], None)
            .await
        {
            Err(e) if matches!(e.status(), Some(400 | 404)) => {
                self.request(method, "/me/tracks", &[("ids", id.to_string())], None)
                    .await?;
            }
            other => {
                other?;
            }
        }
        Ok(())
    }

    // ---- playlists -----------------------------------------------------

    pub async fn playlist(&self, id: &str, my_id: &str) -> Result<PlaylistSummary, ApiError> {
        let v = self.get(&format!("/playlists/{id}"), &[]).await?;
        parse_playlist(&v, my_id).ok_or_else(|| ApiError::Network("unreadable playlist".into()))
    }

    /// Only works for playlists the user owns or collaborates on (Spotify answers
    /// 403 otherwise); the caller falls back to the playback session for the rest.
    pub async fn playlist_tracks(&self, id: &str, offset: u32) -> Result<Page<Track>, ApiError> {
        let extra = [("additional_types", "track".to_string())];
        let v = match self
            .get_paged(&format!("/playlists/{id}/items"), offset, &extra, 50)
            .await
        {
            Err(e) if e.status() == Some(404) => {
                self.get_paged(&format!("/playlists/{id}/tracks"), offset, &extra, 50)
                    .await?
            }
            other => other?,
        };
        Ok(page_of(&v, |entry| {
            let item = if entry["item"].is_object() {
                &entry["item"]
            } else {
                &entry["track"]
            };
            parse_track(item, None)
        }))
    }

    pub async fn add_to_playlist(&self, playlist_id: &str, track_id: &str) -> Result<(), ApiError> {
        let body = serde_json::json!({ "uris": [format!("spotify:track:{track_id}")] });
        match self
            .request(
                reqwest::Method::POST,
                &format!("/playlists/{playlist_id}/items"),
                &[],
                Some(&body),
            )
            .await
        {
            Err(e) if e.status() == Some(404) => {
                self.request(
                    reqwest::Method::POST,
                    &format!("/playlists/{playlist_id}/tracks"),
                    &[],
                    Some(&body),
                )
                .await?;
            }
            other => {
                other?;
            }
        }
        Ok(())
    }

    // ---- catalogue -----------------------------------------------------

    pub async fn album(&self, id: &str) -> Result<(AlbumSummary, Vec<Track>), ApiError> {
        let v = self.get(&format!("/albums/{id}"), &[]).await?;
        let album =
            parse_album(&v).ok_or_else(|| ApiError::Network("unreadable album".into()))?;
        let mut tracks: Vec<Track> = array(&v["tracks"]["items"])
            .iter()
            .filter_map(|t| parse_track(t, Some(&album)))
            .collect();
        let total = v["tracks"]["total"].as_u64().unwrap_or(0) as usize;
        let mut offset = array(&v["tracks"]["items"]).len();
        while offset < total && offset > 0 {
            let page = self
                .get_paged(&format!("/albums/{id}/tracks"), offset as u32, &[], 50)
                .await?;
            let items = array(&page["items"]);
            if items.is_empty() {
                break;
            }
            offset += items.len();
            tracks.extend(items.iter().filter_map(|t| parse_track(t, Some(&album))));
        }
        Ok((album, tracks))
    }

    pub async fn artist(&self, id: &str) -> Result<ArtistSummary, ApiError> {
        let v = self.get(&format!("/artists/{id}"), &[]).await?;
        parse_artist(&v).ok_or_else(|| ApiError::Network("unreadable artist".into()))
    }

    pub async fn artist_albums(&self, id: &str, offset: u32) -> Result<Page<AlbumSummary>, ApiError> {
        let extra = [("include_groups", "album,single".to_string())];
        let v = self
            .get_paged(&format!("/artists/{id}/albums"), offset, &extra, 10)
            .await?;
        Ok(page_of(&v, parse_album))
    }

    pub async fn search(&self, query: &str, offset: u32) -> Result<SearchResults, ApiError> {
        let v = self
            .get(
                "/search",
                &[
                    ("q", query.to_string()),
                    ("type", "track,album,artist,playlist".to_string()),
                    ("limit", "10".to_string()),
                    ("offset", offset.to_string()),
                ],
            )
            .await?;
        Ok(SearchResults {
            tracks: array(&v["tracks"]["items"])
                .iter()
                .filter_map(|t| parse_track(t, None))
                .collect(),
            albums: array(&v["albums"]["items"]).iter().filter_map(parse_album).collect(),
            artists: array(&v["artists"]["items"]).iter().filter_map(parse_artist).collect(),
            playlists: array(&v["playlists"]["items"])
                .iter()
                .filter_map(|p| parse_playlist(p, ""))
                .collect(),
        })
    }
}

// ---- JSON helpers ------------------------------------------------------

fn array(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or(&[])
}

fn str_of(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

fn page_of<T>(v: &Value, parse: impl Fn(&Value) -> Option<T>) -> Page<T> {
    let raw = array(&v["items"]);
    let offset = v["offset"].as_u64().unwrap_or(0) as u32;
    let total = v["total"].as_u64().unwrap_or(raw.len() as u64) as u32;
    let consumed = raw.len() as u32;
    Page {
        items: raw.iter().filter_map(parse).collect(),
        total,
        consumed,
        has_more: consumed > 0 && (v["next"].is_string() || offset + consumed < total),
    }
}

/// Pick a small image for rows and a medium one for headers out of Spotify's list.
pub fn pick_images(images: &Value) -> (Option<String>, Option<String>) {
    let list: Vec<(&str, u64)> = array(images)
        .iter()
        .filter_map(|i| Some((i["url"].as_str()?, i["width"].as_u64().unwrap_or(0))))
        .collect();
    if list.is_empty() {
        return (None, None);
    }
    if list.iter().all(|(_, w)| *w == 0) {
        // No sizes given (e.g. custom playlist covers): Spotify lists widest first.
        let first = list[0].0.to_string();
        let last = list[list.len() - 1].0.to_string();
        return (Some(last), Some(first));
    }
    let thumb = list
        .iter()
        .filter(|(_, w)| *w >= 60)
        .min_by_key(|(_, w)| *w)
        .or_else(|| list.iter().max_by_key(|(_, w)| *w))
        .map(|(u, _)| u.to_string());
    let cover = list
        .iter()
        .min_by_key(|(_, w)| w.abs_diff(300))
        .map(|(u, _)| u.to_string());
    (thumb, cover)
}

fn parse_artists(v: &Value) -> Vec<ArtistRef> {
    array(v)
        .iter()
        .filter_map(|a| {
            Some(ArtistRef {
                id: str_of(&a["id"]),
                name: a["name"].as_str()?.to_string(),
            })
        })
        .collect()
}

/// `album` supplies cover and album name for the simplified tracks inside an album.
pub fn parse_track(v: &Value, album: Option<&AlbumSummary>) -> Option<Track> {
    if !v.is_object() || v["type"].as_str().is_some_and(|t| t != "track") {
        return None;
    }
    let id = v["id"].as_str()?.to_string(); // local files have no ID
    let (album_name, album_id, thumb, cover) = match album {
        Some(a) => (a.name.clone(), a.id.clone(), a.thumb.clone(), a.cover.clone()),
        None => {
            let (thumb, cover) = pick_images(&v["album"]["images"]);
            (str_of(&v["album"]["name"]), str_of(&v["album"]["id"]), thumb, cover)
        }
    };
    Some(Track {
        id,
        name: str_of(&v["name"]),
        artists: parse_artists(&v["artists"]),
        album: album_name,
        album_id,
        thumb,
        cover,
        duration_ms: v["duration_ms"].as_u64().unwrap_or(0) as u32,
        explicit: v["explicit"].as_bool().unwrap_or(false),
        loaded: true,
    })
}

pub fn parse_album(v: &Value) -> Option<AlbumSummary> {
    let id = v["id"].as_str()?.to_string();
    let (thumb, cover) = pick_images(&v["images"]);
    Some(AlbumSummary {
        id,
        name: str_of(&v["name"]),
        artists: parse_artists(&v["artists"]),
        thumb,
        cover,
        year: v["release_date"]
            .as_str()
            .map(|d| d.chars().take(4).collect())
            .unwrap_or_default(),
        kind: str_of(&v["album_type"]),
        total_tracks: v["total_tracks"].as_u64().unwrap_or(0) as u32,
    })
}

pub fn parse_artist(v: &Value) -> Option<ArtistSummary> {
    let id = v["id"].as_str()?.to_string();
    let (thumb, cover) = pick_images(&v["images"]);
    Some(ArtistSummary {
        id,
        name: str_of(&v["name"]),
        thumb,
        cover,
    })
}

/// `my_id` decides whether the playlist is shown as editable.
pub fn parse_playlist(v: &Value, my_id: &str) -> Option<PlaylistSummary> {
    let id = v["id"].as_str()?.to_string();
    let (thumb, cover) = pick_images(&v["images"]);
    let owner_id = v["owner"]["id"].as_str().unwrap_or_default();
    let total = v["items"]["total"]
        .as_u64()
        .or_else(|| v["tracks"]["total"].as_u64())
        .unwrap_or(0) as u32;
    Some(PlaylistSummary {
        id,
        name: str_of(&v["name"]),
        owner: v["owner"]["display_name"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(owner_id)
            .to_string(),
        description: strip_html(v["description"].as_str().unwrap_or_default()),
        thumb,
        cover,
        total,
        editable: (!my_id.is_empty() && owner_id == my_id)
            || v["collaborative"].as_bool().unwrap_or(false),
    })
}

/// Playlist descriptions may contain `<a href=..>` tags and HTML entities.
fn strip_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#x27;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn full_track() {
        let v = json!({
            "id": "abc", "name": "Song", "type": "track", "duration_ms": 201000, "explicit": true,
            "artists": [{"id": "ar1", "name": "A"}, {"id": "ar2", "name": "B"}],
            "album": {"id": "al1", "name": "LP", "images": [
                {"url": "big", "width": 640, "height": 640},
                {"url": "mid", "width": 300, "height": 300},
                {"url": "small", "width": 64, "height": 64}]}
        });
        let t = parse_track(&v, None).unwrap();
        assert_eq!(t.artist_line(), "A, B");
        assert_eq!((t.album.as_str(), t.album_id.as_str()), ("LP", "al1"));
        assert_eq!(t.thumb.as_deref(), Some("small"));
        assert_eq!(t.cover.as_deref(), Some("mid"));
        assert!(t.explicit && t.loaded);
    }

    #[test]
    fn skips_nulls_local_files_and_episodes() {
        assert!(parse_track(&Value::Null, None).is_none());
        assert!(parse_track(&json!({"id": null, "name": "local", "type": "track"}), None).is_none());
        assert!(parse_track(&json!({"id": "e1", "name": "ep", "type": "episode"}), None).is_none());
    }

    #[test]
    fn playlist_entries_in_old_and_new_shape() {
        let old = json!({"items": [{"track": {"id": "a", "name": "x"}}, {"track": null}], "total": 2, "offset": 0, "next": null});
        let new = json!({"items": [{"item": {"id": "b", "name": "y"}}], "total": 5, "offset": 0, "next": "u"});
        let read = |v: &Value| {
            page_of(v, |entry| {
                let item = if entry["item"].is_object() { &entry["item"] } else { &entry["track"] };
                parse_track(item, None)
            })
        };
        let p = read(&old);
        assert_eq!((p.items.len(), p.consumed, p.has_more), (1, 2, false));
        let p = read(&new);
        assert_eq!((p.items[0].id.as_str(), p.total, p.has_more), ("b", 5, true));
    }

    #[test]
    fn playlist_totals_and_ownership() {
        let v = json!({"id": "p", "name": "Mix", "owner": {"id": "me", "display_name": "Me"},
            "items": {"total": 7}, "tracks": {"total": 3}, "images": null,
            "description": "by <a href=\"x\">me</a> &amp; you"});
        let p = parse_playlist(&v, "me").unwrap();
        assert_eq!((p.total, p.editable, p.description.as_str()), (7, true, "by me & you"));
        let v = json!({"id": "p", "name": "Mix", "owner": {"id": "other"}, "tracks": {"total": 3}});
        let p = parse_playlist(&v, "me").unwrap();
        assert_eq!((p.total, p.editable, p.owner.as_str()), (3, false, "other"));
    }

    #[test]
    fn images_without_sizes() {
        let (thumb, cover) = pick_images(&json!([{"url": "a", "width": null}, {"url": "b"}]));
        assert_eq!((thumb.as_deref(), cover.as_deref()), (Some("b"), Some("a")));
        assert_eq!(pick_images(&json!(null)), (None, None));
        // A single huge image is still better than nothing.
        let (thumb, _) = pick_images(&json!([{"url": "only", "width": 640}]));
        assert_eq!(thumb.as_deref(), Some("only"));
    }

    #[test]
    fn album_tracks_inherit_the_album() {
        let album = parse_album(&json!({"id": "al", "name": "LP", "release_date": "2019-05-01",
            "album_type": "album", "images": [{"url": "c", "width": 300}]})).unwrap();
        assert_eq!(album.year, "2019");
        let t = parse_track(&json!({"id": "t", "name": "n", "artists": []}), Some(&album)).unwrap();
        assert_eq!((t.album.as_str(), t.cover.as_deref()), ("LP", Some("c")));
    }
}
