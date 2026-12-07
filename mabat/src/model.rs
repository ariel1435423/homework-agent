//! Plain data shared by the backend and the interface.

use serde::{Deserialize, Serialize};

/// Where a channel lives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    YouTube,
    Twitch,
    Kick,
}

impl Platform {
    pub fn name(self) -> &'static str {
        match self {
            Platform::YouTube => "YouTube",
            Platform::Twitch => "Twitch",
            Platform::Kick => "Kick",
        }
    }
}

/// A channel on any of the sites. A YouTube channel is known by its channel id
/// (`UC…`, or `@handle` until the id is known); a Twitch or Kick streamer by
/// `twitch:<name>` / `kick:<name>`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Channel {
    pub id: String,
    pub name: String,
}

impl Channel {
    /// A Twitch or Kick streamer, from the name in their address.
    pub fn streamer(platform: Platform, login: &str) -> Option<Self> {
        let login = login.trim().trim_start_matches('@').to_lowercase();
        let valid = !login.is_empty()
            && login.len() <= 40
            && login.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        let prefix = match platform {
            Platform::Twitch => "twitch:",
            Platform::Kick => "kick:",
            Platform::YouTube => return None,
        };
        valid.then(|| Self {
            id: format!("{prefix}{login}"),
            name: login,
        })
    }

    /// The channel a link points at, when it is a link to a channel and not to one video.
    pub fn from_link(link: &str) -> Option<Self> {
        let (host, path) = split_link(link)?;
        let mut parts = path.split(['?', '#']).next()?.split('/').filter(|p| !p.is_empty());
        let (first, second) = (parts.next()?, parts.next());
        match host {
            "twitch.tv" if second.is_none() && !TWITCH_PAGES.contains(&first) => Self::streamer(Platform::Twitch, first),
            "kick.com" if second.is_none() && !KICK_PAGES.contains(&first) => Self::streamer(Platform::Kick, first),
            "youtube.com" => {
                let id = match (first, second) {
                    ("channel", Some(id)) if id.starts_with("UC") => id,
                    (handle, _) if handle.starts_with('@') && handle.len() > 1 => handle,
                    _ => return None,
                };
                Some(Self {
                    id: id.to_string(),
                    name: String::new(),
                })
            }
            _ => None,
        }
    }

    pub fn platform(&self) -> Platform {
        platform_of(&self.id)
    }

    /// The channel's page on its own site.
    pub fn page_url(&self) -> String {
        page_url(&self.id)
    }
}

/// Addresses on these sites that are not somebody's channel.
const TWITCH_PAGES: &[&str] = &["directory", "videos", "settings", "downloads", "search", "p", "subscriptions", "inventory", "wallet", "drops"];
const KICK_PAGES: &[&str] = &["browse", "categories", "category", "following", "search", "video", "videos", "dashboard", "settings"];

pub fn platform_of(channel_id: &str) -> Platform {
    if channel_id.starts_with("twitch:") {
        Platform::Twitch
    } else if channel_id.starts_with("kick:") {
        Platform::Kick
    } else {
        Platform::YouTube
    }
}

/// The streamer's name inside a `twitch:` or `kick:` channel id (the id itself for YouTube).
pub fn login_of(channel_id: &str) -> &str {
    channel_id.split_once(':').map(|(_, login)| login).unwrap_or(channel_id)
}

pub fn page_url(channel_id: &str) -> String {
    let login = login_of(channel_id);
    match platform_of(channel_id) {
        Platform::Twitch => format!("https://www.twitch.tv/{login}"),
        Platform::Kick => format!("https://kick.com/{login}"),
        Platform::YouTube if channel_id.starts_with('@') => format!("https://www.youtube.com/{channel_id}"),
        Platform::YouTube => format!("https://www.youtube.com/channel/{channel_id}"),
    }
}

/// `https://www.Twitch.tv/name?x` -> (`twitch.tv`, `name?x`).
fn split_link(link: &str) -> Option<(&'static str, &str)> {
    let link = link.trim();
    let rest = link.strip_prefix("https://").or_else(|| link.strip_prefix("http://"))?;
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let host = host.to_ascii_lowercase();
    let host = host.trim_start_matches("www.").trim_start_matches("m.").trim_start_matches("music.");
    let known = ["youtube.com", "youtu.be", "twitch.tv", "kick.com"].into_iter().find(|k| *k == host)?;
    Some((known, path))
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Video {
    /// YouTube video id; empty for a pasted link or a local file.
    pub id: String,
    /// What the player opens.
    pub url: String,
    pub title: String,
    pub channel: String,
    pub channel_id: String,
    /// Seconds; 0 when unknown.
    pub duration: u32,
    pub views: Option<u64>,
    /// Unix seconds.
    pub published: Option<i64>,
    pub live: bool,
    /// Picture address, when it is not the usual YouTube one.
    pub thumb: String,
}

impl Video {
    pub fn youtube(id: &str) -> Self {
        Self {
            id: id.to_string(),
            url: format!("https://www.youtube.com/watch?v={id}"),
            ..Default::default()
        }
    }

    /// A link or file path the user typed in.
    pub fn from_link(link: &str) -> Self {
        if let Some(id) = youtube_id(link) {
            let mut video = Self::youtube(&id);
            video.title = link.to_string();
            return video;
        }
        // A link to a Twitch or Kick streamer is their live broadcast.
        if let Some(channel) = Channel::from_link(link).filter(|c| c.platform() != Platform::YouTube) {
            return Self::stream_of(&channel);
        }
        // A web link gets its real title from the player once it loads; a file is
        // known by its name.
        let is_web = link.starts_with("http://") || link.starts_with("https://");
        let title = if is_web {
            link
        } else {
            link.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or(link)
        };
        Self {
            url: link.to_string(),
            title: title.to_string(),
            ..Default::default()
        }
    }

    /// The live broadcast of a Twitch or Kick streamer, before anything is known about it.
    pub fn stream_of(channel: &Channel) -> Self {
        let url = channel.page_url();
        Self {
            title: url.clone(),
            url,
            channel: channel.name.clone(),
            channel_id: channel.id.clone(),
            live: true,
            ..Default::default()
        }
    }

    /// True while the title is only a placeholder (the link itself).
    pub fn title_is_placeholder(&self) -> bool {
        self.title.is_empty() || self.title.starts_with("http://") || self.title.starts_with("https://")
    }

    /// Stable key for history and "saved": the id when there is one, else the link.
    pub fn key(&self) -> &str {
        if self.id.is_empty() { &self.url } else { &self.id }
    }

    pub fn thumbnail(&self) -> Option<String> {
        if !self.thumb.is_empty() {
            return Some(self.thumb.clone());
        }
        (!self.id.is_empty()).then(|| format!("https://i.ytimg.com/vi/{}/mqdefault.jpg", self.id))
    }

    pub fn channel_ref(&self) -> Option<Channel> {
        (!self.channel_id.is_empty()).then(|| Channel {
            id: self.channel_id.clone(),
            name: self.channel.clone(),
        })
    }
}

/// Does this look like something to open directly rather than search for?
pub fn is_link(text: &str) -> bool {
    let t = text.trim();
    t.starts_with("http://") || t.starts_with("https://") || std::path::Path::new(t).is_file()
}

/// The video id inside a YouTube link, if it is one.
pub fn youtube_id(link: &str) -> Option<String> {
    let (host, path) = split_link(link)?;
    let candidate = match host {
        "youtu.be" => path.split(['?', '&', '/']).next()?,
        "youtube.com" => {
            if let Some(tail) = path.strip_prefix("shorts/").or_else(|| path.strip_prefix("live/")).or_else(|| path.strip_prefix("embed/")) {
                tail.split(['?', '&', '/']).next()?
            } else {
                let query = path.strip_prefix("watch?")?;
                query.split('&').find_map(|pair| pair.strip_prefix("v="))?
            }
        }
        _ => return None,
    };
    let valid = candidate.len() == 11 && candidate.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    valid.then(|| candidate.to_string())
}

/// `75` -> `1:15`, `3725` -> `1:02:05`.
pub fn format_clock(seconds: u32) -> String {
    let (h, m, s) = (seconds / 3600, (seconds / 60) % 60, seconds % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

/// `1234567` -> `1.2M views`.
pub fn format_views(views: u64) -> String {
    format!("{} views", short_number(views))
}

/// `1234` -> `1.2K watching`.
pub fn format_watching(viewers: u64) -> String {
    format!("{} watching", short_number(viewers))
}

fn short_number(n: u64) -> String {
    let short = |value: f64, unit: &str| {
        if value < 10.0 { format!("{value:.1}{unit}").replace(".0", "") } else { format!("{value:.0}{unit}") }
    };
    match n {
        0..=999 => n.to_string(),
        1_000..=999_999 => short(n as f64 / 1e3, "K"),
        1_000_000..=999_999_999 => short(n as f64 / 1e6, "M"),
        _ => short(n as f64 / 1e9, "B"),
    }
}

/// Turn text into something that can sit inside a web address.
pub fn url_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(byte as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// `3 days ago`, relative to `now` (both unix seconds).
pub fn format_age(published: i64, now: i64) -> String {
    let secs = (now - published).max(0);
    let (value, unit) = match secs {
        0..=59 => return "just now".to_string(),
        60..=3_599 => (secs / 60, "minute"),
        3_600..=86_399 => (secs / 3_600, "hour"),
        86_400..=604_799 => (secs / 86_400, "day"),
        604_800..=2_629_799 => (secs / 604_800, "week"),
        2_629_800..=31_557_599 => (secs / 2_629_800, "month"),
        _ => (secs / 31_557_600, "year"),
    };
    format!("{value} {unit}{} ago", if value == 1 { "" } else { "s" })
}

pub fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_video_ids_in_links() {
        for link in [
            "https://www.youtube.com/watch?v=lTRiuFIWV54",
            "https://youtube.com/watch?list=PL1&v=lTRiuFIWV54&t=10s",
            "https://youtu.be/lTRiuFIWV54?si=abc",
            "https://m.youtube.com/shorts/lTRiuFIWV54",
            "http://www.youtube.com/live/lTRiuFIWV54?feature=share",
        ] {
            assert_eq!(youtube_id(link).as_deref(), Some("lTRiuFIWV54"), "{link}");
        }
        assert_eq!(youtube_id("https://www.twitch.tv/somebody"), None);
        assert_eq!(youtube_id("https://www.youtube.com/watch?v=short"), None);
        assert_eq!(youtube_id("lofi hip hop"), None);
    }

    #[test]
    fn channels_from_links() {
        let twitch = Channel::from_link("https://www.twitch.tv/SomeBody?referrer=raid").unwrap();
        assert_eq!((twitch.id.as_str(), twitch.platform()), ("twitch:somebody", Platform::Twitch));
        assert_eq!(twitch.page_url(), "https://www.twitch.tv/somebody");
        let kick = Channel::from_link("https://kick.com/some_one").unwrap();
        assert_eq!((kick.id.as_str(), kick.page_url().as_str()), ("kick:some_one", "https://kick.com/some_one"));
        // A recording or a category page is not a channel.
        assert_eq!(Channel::from_link("https://www.twitch.tv/videos/123456"), None);
        assert_eq!(Channel::from_link("https://www.twitch.tv/directory"), None);
        assert_eq!(Channel::from_link("https://kick.com/browse"), None);
        assert_eq!(Channel::from_link("https://www.youtube.com/watch?v=lTRiuFIWV54"), None);
        assert_eq!(Channel::from_link("https://example.com/somebody"), None);
        let handle = Channel::from_link("https://www.youtube.com/@LofiGirl/videos").unwrap();
        assert_eq!((handle.id.as_str(), handle.page_url().as_str()), ("@LofiGirl", "https://www.youtube.com/@LofiGirl"));
        let by_id = Channel::from_link("https://youtube.com/channel/UCSJ4gkVC6NrvII8umztf0Ow").unwrap();
        assert_eq!(by_id.page_url(), "https://www.youtube.com/channel/UCSJ4gkVC6NrvII8umztf0Ow");
        assert_eq!(Channel::streamer(Platform::Kick, " @Name ").unwrap().id, "kick:name");
        assert_eq!(Channel::streamer(Platform::Twitch, "two words"), None);
        assert_eq!(login_of("twitch:abc"), "abc");
    }

    #[test]
    fn links_keep_their_address() {
        let twitch = Video::from_link("https://www.twitch.tv/somebody");
        assert_eq!(twitch.id, "");
        assert!(twitch.title_is_placeholder());
        assert!(twitch.live);
        assert_eq!(twitch.channel_ref().unwrap().id, "twitch:somebody");
        assert_eq!(Video::from_link("/home/me/clips/holiday.mp4").title, "holiday.mp4");
        assert_eq!(twitch.key(), "https://www.twitch.tv/somebody");
        let other = Video::from_link("https://example.com/clip.mp4");
        assert!(!other.live && other.channel_id.is_empty());
        let yt = Video::from_link("https://youtu.be/lTRiuFIWV54");
        assert_eq!(yt.url, "https://www.youtube.com/watch?v=lTRiuFIWV54");
        assert!(yt.thumbnail().unwrap().contains("lTRiuFIWV54"));
    }

    #[test]
    fn formats() {
        assert_eq!(format_clock(75), "1:15");
        assert_eq!(format_clock(3725), "1:02:05");
        assert_eq!(format_views(999), "999 views");
        assert_eq!(format_views(1_200), "1.2K views");
        assert_eq!(format_views(59_171_922), "59M views");
        assert_eq!(format_views(2_000_000_000), "2B views");
        assert_eq!(format_watching(10_506), "11K watching");
        assert_eq!(url_encode("lo-fi beats & שלום"), "lo-fi+beats+%26+%D7%A9%D7%9C%D7%95%D7%9D");
        assert_eq!(format_age(0, 30), "just now");
        assert_eq!(format_age(0, 3 * 86_400), "3 days ago");
        assert_eq!(format_age(0, 3_600), "1 hour ago");
    }
}
