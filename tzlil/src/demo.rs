//! Fake data for looking at the interface without a Spotify account
//! (`TZLIL_DEMO=1`). Also used to take screenshots: `TZLIL_SHOT=out.png`.

use std::time::Instant;

use crate::{
    backend::{AuthState, Chunk, Event},
    model::{AlbumSummary, ArtistRef, ArtistSummary, PlaylistSummary, SearchResults, Track},
    ui::{App, View},
};

const SONGS: &[(&str, &str, &str, u32)] = &[
    ("Northern Lights", "Aurora Fields", "Polar Night", 214),
    ("שיר של יום חולין", "אילנית", "אוסף הזהב", 187),
    ("Paper Planes at Dawn", "The Lanterns", "Small Hours", 243),
    ("לילה טוב (Live)", "להקת הדמו", "הופעה חיה 2024", 301),
    ("Slow Tide", "Mara Quinn, Odd Harbour", "Saltwater", 198),
    ("Café del Sur", "Los Ríos", "Tardes", 226),
    ("Neon Arcade", "Pixel Motel", "Insert Coin", 175),
    ("ゆめのあと", "Hoshizora", "夜明け", 262),
    ("Glass Garden", "Aurora Fields", "Polar Night", 233),
    ("Copper Wire", "The Lanterns", "Small Hours", 209),
    ("ירח מעל העיר", "דנה לוי", "אורות", 221),
    ("Half Remembered", "Mara Quinn", "Saltwater", 192),
];

fn track(i: usize, image: Option<&str>) -> Track {
    let (name, artists, album, secs) = SONGS[i % SONGS.len()];
    Track {
        id: format!("demo{i:018}"),
        name: name.to_string(),
        artists: artists
            .split(", ")
            .enumerate()
            .map(|(n, a)| ArtistRef { id: format!("artist{n}"), name: a.to_string() })
            .collect(),
        album: album.to_string(),
        album_id: format!("album{}", i % 5),
        thumb: image.map(str::to_owned),
        cover: image.map(str::to_owned),
        duration_ms: secs * 1000,
        explicit: false,
        loaded: true,
    }
}

pub fn fill(app: &mut App) {
    let image = std::env::var("TZLIL_DEMO_IMG").ok();
    let image = image.as_deref();
    let tracks = |n: usize| -> Vec<Track> { (0..n).map(|i| track(i, image)).collect() };

    app.handle_event(Event::Auth(AuthState::Ready { user: "דמו User".into() }));
    let playlists: Vec<PlaylistSummary> = ["Morning Coffee", "ריצה בפארק", "Focus", "Road Trip 2026", "שירים שקטים", "Dinner Jazz", "Workout", "Throwbacks"]
        .iter()
        .enumerate()
        .map(|(i, name)| PlaylistSummary {
            id: format!("pl{i}"),
            name: name.to_string(),
            owner: "Demo".into(),
            description: "A demo playlist with made-up songs".into(),
            thumb: image.map(str::to_owned),
            cover: image.map(str::to_owned),
            total: 2400,
            editable: i % 2 == 0,
        })
        .collect();
    app.handle_event(Event::Playlists { playlists, done: true });
    app.handle_event(Event::Home { top: tracks(6), recent: tracks(5) });
    app.handle_event(Event::Liked {
        chunk: Chunk::Append { reset: true, tracks: tracks(2400) },
        total: 2400,
        done: true,
    });

    let albums: Vec<AlbumSummary> = (0..14)
        .map(|i| AlbumSummary {
            id: format!("album{i}"),
            name: SONGS[i % SONGS.len()].2.to_string(),
            artists: vec![ArtistRef { id: "artist0".into(), name: SONGS[i % SONGS.len()].1.to_string() }],
            thumb: image.map(str::to_owned),
            cover: image.map(str::to_owned),
            year: format!("{}", 2012 + i),
            kind: "album".into(),
            total_tracks: 11,
        })
        .collect();
    let artists: Vec<ArtistSummary> = (0..8)
        .map(|i| ArtistSummary {
            id: format!("artist{i}"),
            name: SONGS[i].1.to_string(),
            thumb: image.map(str::to_owned),
            cover: image.map(str::to_owned),
        })
        .collect();

    let view = std::env::var("TZLIL_VIEW").unwrap_or_default();
    match view.as_str() {
        "liked" => app.open_for_demo(View::Liked),
        "playlist" => {
            app.open_for_demo(View::Playlist("pl1".into()));
            // A playlist that is still resolving: half the rows are placeholders.
            let mut list = tracks(40);
            for t in list.iter_mut().skip(6) {
                *t = Track::placeholder(t.id.clone());
            }
            app.handle_event(Event::PlaylistTracks { id: "pl1".into(), chunk: Chunk::Placeholders(list), total: 40, done: false });
        }
        "album" => {
            app.open_for_demo(View::Album("album1".into()));
            app.handle_event(Event::Album { album: albums[1].clone(), tracks: tracks(11) });
        }
        "artist" => {
            app.open_for_demo(View::Artist("artist0".into()));
            app.handle_event(Event::Artist(artists[0].clone()));
            app.handle_event(Event::ArtistTop { id: "artist0".into(), tracks: tracks(5) });
            app.handle_event(Event::ArtistAlbums { id: "artist0".into(), reset: true, albums: albums.clone(), done: true });
        }
        "albums" => {
            app.open_for_demo(View::Albums);
            app.handle_event(Event::SavedAlbums { albums: albums.clone(), done: true });
        }
        "search" => {
            app.set_demo_search(
                "aurora",
                SearchResults { tracks: tracks(5), albums: albums.clone(), artists: artists.clone(), playlists: Vec::new() },
            );
        }
        "queue" => app.open_for_demo(View::Queue),
        "settings" => app.open_for_demo(View::Settings),
        "login" => app.handle_event(Event::Auth(AuthState::NeedLogin { message: None })),
        "login2" => app.handle_event(Event::Auth(AuthState::Browser { step: 2, url: "https://accounts.spotify.com/authorize".into() })),
        _ => {}
    }

    let mut state = crate::backend::PlaybackState {
        track: Some(track(1, image)),
        playing: false,
        loading: false,
        position_ms: 71_000,
        at: Instant::now(),
        shuffle: true,
        repeat: crate::model::Repeat::One,
        volume: 65,
    };
    if view == "idle" {
        state.track = None;
    }
    app.handle_event(Event::Playback(state));
    app.handle_event(Event::Queue { user: tracks(2), upcoming: tracks(12).split_off(3), context: "ריצה בפארק".into() });
    app.handle_event(Event::LikedKnown(vec![(track(1, image).id, true)]));
    if view == "toast" {
        app.handle_event(Event::Toast("Added to queue".into()));
    }
    if let Some(path) = std::env::var_os("TZLIL_SHOT") {
        app.set_demo_screenshot(path.into());
    }
}
