//! Everything that touches librespot: the playback session and the metadata
//! Spotify only serves to its own clients (other people's playlists, top tracks).

use librespot_core::{
    Session, SessionConfig, SpotifyUri, authentication::Credentials, cache::Cache,
};
use librespot_metadata::{Artist, Metadata, Playlist, image::ImageSize};
use librespot_protocol::{
    extended_metadata::{BatchedEntityRequest, EntityRequest, ExtensionQuery},
    extension_kind::ExtensionKind,
};
use protobuf::{EnumOrUnknown, Message};

use crate::{
    config::Paths,
    model::{ArtistRef, Track},
};

pub fn open_cache(paths: &Paths, cache_mb: u32) -> Result<Cache, String> {
    let session_dir = paths.session_dir();
    let audio_dir = paths.audio_cache_dir();
    let limit = u64::from(cache_mb.max(64)) * 1024 * 1024;
    Cache::new(
        Some(session_dir.clone()),
        Some(session_dir),
        Some(audio_dir),
        Some(limit),
    )
    .map_err(|e| format!("Could not open the cache folder: {e}"))
}

/// Client ID librespot presents to Spotify for the playback session.
pub fn stream_client_id() -> String {
    SessionConfig::default().client_id
}

pub async fn connect(cache: &Cache, credentials: Credentials) -> Result<Session, String> {
    let session = Session::new(SessionConfig::default(), Some(cache.clone()));
    session
        .connect(credentials, true)
        .await
        .map_err(|e| e.to_string())?;
    Ok(session)
}

pub fn track_uri(id: &str) -> Option<SpotifyUri> {
    SpotifyUri::from_uri(&format!("spotify:track:{id}")).ok()
}

fn image_url(id: &librespot_core::FileId) -> Option<String> {
    id.to_base16()
        .ok()
        .map(|hex| format!("https://i.scdn.co/image/{hex}"))
}

fn convert_track(t: &librespot_metadata::Track) -> Option<Track> {
    let id = t.id.to_id().ok()?;
    let mut thumb = None;
    let mut cover = None;
    let mut any = None;
    for img in t.album.covers.iter() {
        let url = image_url(&img.id);
        match img.size {
            ImageSize::SMALL => thumb = url,
            ImageSize::DEFAULT => cover = url,
            _ => any = url,
        }
    }
    let cover = cover.or_else(|| any.clone()).or_else(|| thumb.clone());
    let thumb = thumb.or_else(|| cover.clone());
    Some(Track {
        id,
        name: t.name.clone(),
        artists: t
            .artists
            .iter()
            .map(|a| ArtistRef {
                id: a.id.to_id().unwrap_or_default(),
                name: a.name.clone(),
            })
            .collect(),
        album: t.album.name.clone(),
        album_id: t.album.id.to_id().unwrap_or_default(),
        thumb,
        cover,
        duration_ms: t.duration.max(0) as u32,
        explicit: t.is_explicit,
        loaded: true,
    })
}

/// Track IDs of a playlist, in order. Works for any playlist the account can open.
pub async fn playlist_track_ids(session: &Session, playlist_id: &str) -> Result<Vec<String>, String> {
    let uri = SpotifyUri::from_uri(&format!("spotify:playlist:{playlist_id}"))
        .map_err(|e| e.to_string())?;
    let playlist = Playlist::get(session, &uri).await.map_err(|e| e.to_string())?;
    Ok(playlist
        .contents
        .items
        .iter()
        .filter(|item| matches!(item.id, SpotifyUri::Track { .. }))
        .filter_map(|item| item.id.to_id().ok())
        .collect())
}

/// An artist's most played tracks in the account's country.
pub async fn artist_top_track_ids(session: &Session, artist_id: &str) -> Result<Vec<String>, String> {
    let uri = SpotifyUri::from_uri(&format!("spotify:artist:{artist_id}"))
        .map_err(|e| e.to_string())?;
    let artist = Artist::get(session, &uri).await.map_err(|e| e.to_string())?;
    Ok(artist
        .top_tracks
        .for_country(&session.country())
        .iter()
        .filter_map(|t| t.to_id().ok())
        .take(10)
        .collect())
}

/// Metadata for many tracks in one request. Entries that could not be read are
/// simply missing from the result.
async fn tracks_batch(session: &Session, ids: &[String]) -> Result<Vec<Track>, String> {
    let request = BatchedEntityRequest {
        entity_request: ids
            .iter()
            .map(|id| EntityRequest {
                entity_uri: format!("spotify:track:{id}"),
                query: vec![ExtensionQuery {
                    extension_kind: EnumOrUnknown::new(ExtensionKind::TRACK_V4),
                    ..Default::default()
                }],
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    let response = session
        .spclient()
        .get_extended_metadata(request)
        .await
        .map_err(|e| e.to_string())?;

    let mut out = Vec::with_capacity(ids.len());
    for group in &response.extended_metadata {
        for entry in &group.extension_data {
            let Some(data) = entry.extension_data.as_ref() else {
                continue;
            };
            let Ok(msg) = librespot_protocol::metadata::Track::parse_from_bytes(&data.value)
            else {
                continue;
            };
            if let Ok(track) = librespot_metadata::Track::try_from(&msg)
                && let Some(mut t) = convert_track(&track)
            {
                // Spotify may answer with a relinked track; keep the ID we asked for
                // so the row in the playlist can be matched up.
                if let Some(asked) = entry.entity_uri.strip_prefix("spotify:track:") {
                    t.id = asked.to_string();
                }
                out.push(t);
            }
        }
    }
    Ok(out)
}

async fn track_single(session: &Session, id: &str) -> Option<Track> {
    let uri = track_uri(id)?;
    let track = librespot_metadata::Track::get(session, &uri).await.ok()?;
    let mut t = convert_track(&track)?;
    t.id = id.to_string();
    Some(t)
}

/// Resolve track metadata, batched when Spotify allows it and one by one otherwise.
pub async fn tracks(session: &Session, ids: &[String]) -> Vec<Track> {
    match tracks_batch(session, ids).await {
        Ok(found) if !found.is_empty() || ids.is_empty() => found,
        other => {
            if let Err(e) = other {
                log::warn!("batched metadata failed ({e}); loading tracks one by one");
            }
            let mut out = Vec::with_capacity(ids.len());
            for id in ids {
                if let Some(t) = track_single(session, id).await {
                    out.push(t);
                }
            }
            out
        }
    }
}
