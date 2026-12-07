//! Who is broadcasting right now, on YouTube, Twitch and Kick.
//!
//! No account and no API key is involved. A YouTube channel is checked by reading
//! its public "/live" page; Twitch and Kick are asked through yt-dlp, the same
//! program that later finds the stream for the player.

use std::{sync::Arc, time::Duration};

use tokio::sync::Semaphore;

use crate::{
    model::{Channel, Platform, Video, login_of},
    tools::{self, Tools},
};

const MAX_PARALLEL: usize = 4;

pub struct LiveNow {
    /// Broadcasts that are on, most watched first.
    pub streams: Vec<Video>,
    /// Channels that could not be checked.
    pub failed: Vec<String>,
}

/// Check every channel in `channels`.
pub async fn check(http: &reqwest::Client, tools: &Tools, channels: &[Channel]) -> LiveNow {
    let gate = Arc::new(Semaphore::new(MAX_PARALLEL));
    let mut tasks = tokio::task::JoinSet::new();
    for channel in channels.iter().cloned() {
        let (http, tools, gate) = (http.clone(), tools.clone(), gate.clone());
        tasks.spawn(async move {
            let _slot = gate.acquire().await;
            let result = status(&http, &tools, &channel).await;
            (channel, result)
        });
    }
    let mut now = LiveNow {
        streams: Vec::new(),
        failed: Vec::new(),
    };
    while let Some(joined) = tasks.join_next().await {
        match joined {
            Ok((_, Ok(Some(stream)))) => now.streams.push(stream),
            Ok((_, Ok(None))) => {}
            Ok((channel, Err(e))) => {
                log::warn!("live check of {} failed: {e}", channel.id);
                now.failed.push(channel.name);
            }
            Err(e) => log::warn!("live check task failed: {e}"),
        }
    }
    now.streams.sort_by(|a, b| b.views.cmp(&a.views).then_with(|| a.channel.cmp(&b.channel)));
    now
}

/// The channel's broadcast, if it is on air.
pub async fn status(http: &reqwest::Client, tools: &Tools, channel: &Channel) -> Result<Option<Video>, String> {
    match channel.platform() {
        Platform::YouTube => {
            let url = format!("{}/live", channel.page_url());
            let response = http
                .get(url)
                .header("Accept-Language", "en")
                // Without this the site may answer with a cookie-consent page instead.
                .header("Cookie", "SOCS=CAI")
                .timeout(Duration::from_secs(25))
                .send()
                .await
                .map_err(|e| e.to_string())?;
            if !response.status().is_success() {
                return Err(format!("HTTP {}", response.status().as_u16()));
            }
            let html = response.text().await.map_err(|e| e.to_string())?;
            Ok(parse_youtube_live(&html, channel))
        }
        Platform::Twitch | Platform::Kick => match tools::describe(tools, &channel.page_url()).await {
            Ok(json) => Ok(parse_stream(&json, channel)),
            Err(e) if is_offline(&e) => Ok(None),
            Err(e) => Err(e),
        },
    }
}

/// yt-dlp's way of saying that nobody is broadcasting.
fn is_offline(error: &str) -> bool {
    let e = error.to_lowercase();
    e.contains("not currently live") || e.contains("offline") || e.contains("is not live")
}

/// Read a YouTube channel's "/live" page. It shows the broadcast when there is
/// one, a planned broadcast when one is scheduled, and the channel otherwise.
pub fn parse_youtube_live(html: &str, channel: &Channel) -> Option<Video> {
    if !html.contains(r#""isLive":true"#) {
        return None;
    }
    let endpoint = html.find(r#""currentVideoEndpoint""#)?;
    let id = quoted_after(&html[endpoint..], r#""videoId":"#)?;
    if id.len() != 11 {
        return None;
    }
    let mut video = Video::youtube(&id);
    video.live = true;
    video.channel_id = channel.id.clone();
    video.channel = channel.name.clone();
    video.title = quoted_after(html, r#""playerOverlayVideoDetailsRenderer":{"title":{"simpleText":"#)
        .or_else(|| meta_title(html))
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| format!("{} - live", channel.name));
    video.views = quoted_after(html, r#""originalViewCount":"#).and_then(|n| n.parse().ok());
    Some(video)
}

/// The page's `<meta name="title" content="…">`.
fn meta_title(html: &str) -> Option<String> {
    let marker = r#"<meta name="title" content=""#;
    let start = html.find(marker)? + marker.len();
    let end = html[start..].find('"')?;
    let raw = &html[start..start + end];
    Some(raw.replace("&quot;", "\"").replace("&#39;", "'").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&"))
}

/// The JSON string that follows `marker` (`"key":`) in `text`, decoded.
fn quoted_after(text: &str, marker: &str) -> Option<String> {
    let start = text.find(marker)? + marker.len();
    let rest = text[start..].trim_start();
    if !rest.starts_with('"') {
        return None;
    }
    // Find the closing quote, minding escaped ones.
    let bytes = rest.as_bytes();
    let mut i = 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'"' => return serde_json::from_str(&rest[..=i]).ok(),
            _ => i += 1,
        }
    }
    None
}

/// Read what yt-dlp says about a Twitch or Kick channel that is on air.
pub fn parse_stream(json: &str, channel: &Channel) -> Option<Video> {
    let root: serde_json::Value = serde_json::from_str(json).ok()?;
    let text = |key: &str| root.get(key).and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let live = root.get("is_live").and_then(|v| v.as_bool()).unwrap_or(false)
        || root.get("live_status").and_then(|v| v.as_str()) == Some("is_live");
    if !live {
        return None;
    }
    let platform = channel.platform();
    let login = login_of(&channel.id);
    let mut video = Video::stream_of(channel);
    let name = Some(text("uploader")).filter(|n| !n.is_empty()).unwrap_or_else(|| text("channel"));
    if !name.is_empty() {
        video.channel = name;
    }
    // For Twitch, yt-dlp puts the streamer's name in "title" and what the
    // broadcast is called in "description".
    let title = match platform {
        Platform::Twitch => Some(text("description")).filter(|t| !t.is_empty()),
        _ => None,
    }
    .unwrap_or_else(|| strip_time_stamp(&text("title")).to_string());
    video.title = if title.is_empty() { format!("{} - live", video.channel) } else { title };
    video.views = ["concurrent_view_count", "view_count"]
        .iter()
        .find_map(|key| root.get(*key).and_then(|v| v.as_u64()));
    video.published = root.get("timestamp").and_then(|v| v.as_i64());
    video.thumb = text("thumbnail");
    if platform == Platform::Twitch {
        // yt-dlp offers the full-size picture; a card needs a small one.
        video.thumb = format!("https://static-cdn.jtvnw.net/previews-ttv/live_user_{login}-440x248.jpg");
    }
    Some(video)
}

/// yt-dlp adds the time to the title of a live broadcast: `Name 2026-01-31 12:34`.
fn strip_time_stamp(title: &str) -> &str {
    let bytes = title.as_bytes();
    const SHAPE: &[u8] = b" dddd-dd-dd dd:dd";
    if bytes.len() >= SHAPE.len() {
        let tail = &bytes[bytes.len() - SHAPE.len()..];
        let matches = tail.iter().zip(SHAPE).all(|(b, s)| if *s == b'd' { b.is_ascii_digit() } else { b == s });
        if matches {
            return title[..title.len() - SHAPE.len()].trim_end().trim_end_matches("(live)").trim_end();
        }
    }
    title
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lofi() -> Channel {
        Channel {
            id: "UCSJ4gkVC6NrvII8umztf0Ow".into(),
            name: "Lofi Girl".into(),
        }
    }

    #[test]
    fn finds_a_youtube_broadcast() {
        let html = r#"<html>…["videoPrimaryInfoRenderer","playerOverlayVideoDetailsRenderer","x"],"a":{"simpleText":"10K"},
            "viewCount":{"videoViewCountRenderer":{"viewCount":{"runs":[{"text":"10,506"}]},"isLive":true,
            "originalViewCount":"10506"}}…"currentVideoEndpoint":{"clickTrackingParams":"x","commandMetadata":{"webCommandMetadata":
            {"url":"/watch?v=4t4AQ15yj1M"}},"watchEndpoint":{"videoId":"4t4AQ15yj1M"}}…"videoDetails":
            {"playerOverlayVideoDetailsRenderer":{"title":{"simpleText":"lofi \"radio\" – beats"},"subtitle":{}}}</html>"#;
        let video = parse_youtube_live(html, &lofi()).unwrap();
        assert_eq!(video.id, "4t4AQ15yj1M");
        assert_eq!(video.title, "lofi \"radio\" \u{2013} beats");
        assert_eq!(video.views, Some(10_506));
        assert!(video.live);
        assert_eq!(video.channel, "Lofi Girl");
    }

    #[test]
    fn a_quiet_youtube_channel_is_not_live() {
        let channel_page = r#"<link rel="canonical" href="https://www.youtube.com/channel/UCSJ4gkVC6NrvII8umztf0Ow">"#;
        assert_eq!(parse_youtube_live(channel_page, &lofi()), None);
        // A broadcast that is only planned.
        let planned = r#""isUpcoming":true,"currentVideoEndpoint":{"watchEndpoint":{"videoId":"4t4AQ15yj1M"}}"#;
        assert_eq!(parse_youtube_live(planned, &lofi()), None);
        // The title can also come from the page's own description of itself.
        let plain = r#"<meta name="title" content="Tom &amp; Jerry &quot;live&quot;">"isLive":true
            "currentVideoEndpoint":{"watchEndpoint":{"videoId":"4t4AQ15yj1M"}}"#;
        assert_eq!(parse_youtube_live(plain, &lofi()).unwrap().title, "Tom & Jerry \"live\"");
    }

    #[test]
    fn reads_a_twitch_broadcast() {
        let channel = Channel::streamer(Platform::Twitch, "somebody").unwrap();
        let json = r#"{"id":"123","display_id":"somebody","title":"SomeBody (live) 2026-12-07 15:40",
            "description":"Speedrunning all night","uploader":"SomeBody","uploader_id":"somebody",
            "view_count":4321,"is_live":true,"timestamp":1796650000,
            "thumbnail":"https://static-cdn.jtvnw.net/previews-ttv/live_user_somebody-0x0.jpg"}"#;
        let video = parse_stream(json, &channel).unwrap();
        assert_eq!(video.url, "https://www.twitch.tv/somebody");
        assert_eq!(video.title, "Speedrunning all night");
        assert_eq!(video.channel, "SomeBody");
        assert_eq!(video.channel_id, "twitch:somebody");
        assert_eq!(video.views, Some(4321));
        assert!(video.live && video.thumbnail().unwrap().ends_with("live_user_somebody-440x248.jpg"));
    }

    #[test]
    fn reads_a_kick_broadcast() {
        let channel = Channel::streamer(Platform::Kick, "some_one").unwrap();
        let json = r#"{"id":"9","title":"Late night chat 2026-12-07 15:40","channel":"some_one",
            "uploader":"Some_One","live_status":"is_live","thumbnail":"https://images.kick.com/t.webp"}"#;
        let video = parse_stream(json, &channel).unwrap();
        assert_eq!(video.title, "Late night chat");
        assert_eq!(video.url, "https://kick.com/some_one");
        assert_eq!(video.thumb, "https://images.kick.com/t.webp");
        assert_eq!(parse_stream(r#"{"title":"x","is_live":false}"#, &channel), None);
        assert_eq!(parse_stream("garbage", &channel), None);
    }

    #[test]
    fn knows_when_nobody_is_on_air() {
        assert!(is_offline("The channel is not currently live"));
        assert!(is_offline("somebody is offline"));
        assert!(!is_offline("Unable to download webpage"));
        assert_eq!(strip_time_stamp("Name (live) 2026-01-31 12:34"), "Name");
        assert_eq!(strip_time_stamp("Top 10 of 2024"), "Top 10 of 2024");
    }
}
