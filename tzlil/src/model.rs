//! Plain data the UI shows. Filled from the Web API or from librespot metadata.

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ArtistRef {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Track {
    /// Base62 Spotify ID.
    pub id: String,
    pub name: String,
    pub artists: Vec<ArtistRef>,
    pub album: String,
    pub album_id: String,
    /// ~64px cover, for rows.
    pub thumb: Option<String>,
    /// ~300px cover, for the player bar.
    pub cover: Option<String>,
    pub duration_ms: u32,
    pub explicit: bool,
    /// False while only the ID is known (metadata still loading).
    pub loaded: bool,
}

impl Track {
    pub fn placeholder(id: String) -> Self {
        Self {
            id,
            ..Default::default()
        }
    }

    pub fn artist_line(&self) -> String {
        let mut s = String::new();
        for (i, a) in self.artists.iter().enumerate() {
            if i > 0 {
                s.push_str(", ");
            }
            s.push_str(&a.name);
        }
        s
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AlbumSummary {
    pub id: String,
    pub name: String,
    pub artists: Vec<ArtistRef>,
    pub thumb: Option<String>,
    pub cover: Option<String>,
    pub year: String,
    /// "album", "single", "compilation"
    pub kind: String,
    pub total_tracks: u32,
}

impl AlbumSummary {
    pub fn artist_line(&self) -> String {
        self.artists
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ArtistSummary {
    pub id: String,
    pub name: String,
    pub thumb: Option<String>,
    pub cover: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlaylistSummary {
    pub id: String,
    pub name: String,
    pub owner: String,
    pub description: String,
    pub thumb: Option<String>,
    pub cover: Option<String>,
    pub total: u32,
    /// The signed-in user can add tracks to it.
    pub editable: bool,
}

#[derive(Clone, Debug, Default)]
pub struct SearchResults {
    pub tracks: Vec<Track>,
    pub albums: Vec<AlbumSummary>,
    pub artists: Vec<ArtistSummary>,
    pub playlists: Vec<PlaylistSummary>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Repeat {
    #[default]
    Off,
    All,
    One,
}

impl Repeat {
    pub fn next(self) -> Self {
        match self {
            Repeat::Off => Repeat::All,
            Repeat::All => Repeat::One,
            Repeat::One => Repeat::Off,
        }
    }

    pub fn to_u8(self) -> u8 {
        match self {
            Repeat::Off => 0,
            Repeat::All => 1,
            Repeat::One => 2,
        }
    }

    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Repeat::All,
            2 => Repeat::One,
            _ => Repeat::Off,
        }
    }
}

pub fn format_duration(ms: u32) -> String {
    let total = ms / 1000;
    let (h, m, s) = (total / 3600, (total / 60) % 60, total % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(format_duration(0), "0:00");
        assert_eq!(format_duration(61_000), "1:01");
        assert_eq!(format_duration(3_600_000 + 62_000), "1:01:02");
    }
}
