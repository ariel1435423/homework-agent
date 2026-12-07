//! "New from the channels you follow", read from each channel's public Atom feed.
//! The feeds are small, need no login and no yt-dlp, so the home page loads fast.

use std::sync::Arc;

use tokio::sync::Semaphore;

use crate::model::{Channel, Video};

const MAX_PARALLEL: usize = 6;
/// Newest videos kept for the home page.
const MAX_VIDEOS: usize = 150;

pub struct Feed {
    pub videos: Vec<Video>,
    /// Channels whose feed could not be read.
    pub failed: Vec<String>,
}

pub async fn load(http: &reqwest::Client, channels: &[Channel]) -> Feed {
    let gate = Arc::new(Semaphore::new(MAX_PARALLEL));
    let mut tasks = tokio::task::JoinSet::new();
    for channel in channels.iter().cloned() {
        let (http, gate) = (http.clone(), gate.clone());
        tasks.spawn(async move {
            let _slot = gate.acquire().await;
            let result = channel_feed(&http, &channel.id).await;
            (channel, result)
        });
    }
    let mut feed = Feed {
        videos: Vec::new(),
        failed: Vec::new(),
    };
    while let Some(joined) = tasks.join_next().await {
        match joined {
            Ok((_, Ok(videos))) => feed.videos.extend(videos),
            Ok((channel, Err(e))) => {
                log::warn!("feed of {} ({}) failed: {e}", channel.name, channel.id);
                feed.failed.push(channel.name);
            }
            Err(e) => log::warn!("feed task failed: {e}"),
        }
    }
    feed.videos.sort_by_key(|v| std::cmp::Reverse(v.published.unwrap_or(0)));
    feed.videos.truncate(MAX_VIDEOS);
    feed
}

pub async fn channel_feed(http: &reqwest::Client, channel_id: &str) -> Result<Vec<Video>, String> {
    let url = format!("https://www.youtube.com/feeds/videos.xml?channel_id={channel_id}");
    let response = http.get(url).send().await.map_err(|e| e.to_string())?;
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status().as_u16()));
    }
    let xml = response.text().await.map_err(|e| e.to_string())?;
    parse_feed(&xml)
}

pub fn parse_feed(xml: &str) -> Result<Vec<Video>, String> {
    let doc = roxmltree::Document::parse(xml).map_err(|e| e.to_string())?;
    let child_text = |node: roxmltree::Node, name: &str| -> String {
        node.children()
            .find(|c| c.tag_name().name() == name)
            .and_then(|c| c.text())
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let mut videos = Vec::new();
    for entry in doc.root_element().children().filter(|n| n.tag_name().name() == "entry") {
        let id = child_text(entry, "videoId");
        if id.is_empty() {
            continue;
        }
        let mut video = Video::youtube(&id);
        video.title = child_text(entry, "title");
        video.channel_id = child_text(entry, "channelId");
        if let Some(author) = entry.children().find(|c| c.tag_name().name() == "author") {
            video.channel = child_text(author, "name");
        }
        video.published = parse_rfc3339(&child_text(entry, "published"));
        video.views = entry
            .descendants()
            .find(|n| n.tag_name().name() == "statistics")
            .and_then(|n| n.attribute("views"))
            .and_then(|v| v.parse().ok());
        videos.push(video);
    }
    Ok(videos)
}

/// `2024-05-01T12:30:00+00:00` -> unix seconds. Fractions of a second are ignored.
pub fn parse_rfc3339(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    if bytes.len() < 19 || bytes[4] != b'-' || bytes[7] != b'-' || bytes[13] != b':' || bytes[16] != b':' {
        return None;
    }
    let num = |range: std::ops::Range<usize>| text.get(range)?.parse::<i64>().ok();
    let (year, month, day) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (hour, minute, second) = (num(11..13)?, num(14..16)?, num(17..19)?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    // Days since 1970-01-01 (Howard Hinnant's "days from civil").
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let mut seconds = days * 86_400 + hour * 3_600 + minute * 60 + second;

    // Time zone: "Z" or "+hh:mm" / "-hh:mm", after optional fractional seconds.
    let zone = text[19..].trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    if let Some(sign) = zone.chars().next().filter(|c| *c == '+' || *c == '-') {
        let offset = zone.get(1..3)?.parse::<i64>().ok()? * 3_600 + zone.get(4..6)?.parse::<i64>().ok()? * 60;
        seconds += if sign == '+' { -offset } else { offset };
    }
    Some(seconds)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FEED: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<feed xmlns:yt="http://www.youtube.com/xml/schemas/2015" xmlns:media="http://search.yahoo.com/mrss/" xmlns="http://www.w3.org/2005/Atom">
 <title>Some Channel</title>
 <entry>
  <id>yt:video:lTRiuFIWV54</id>
  <yt:videoId>lTRiuFIWV54</yt:videoId>
  <yt:channelId>UCSJ4gkVC6NrvII8umztf0Ow</yt:channelId>
  <title>1 A.M Study Session &amp; more</title>
  <author><name>Lofi Girl</name><uri>https://www.youtube.com/channel/UCSJ4gkVC6NrvII8umztf0Ow</uri></author>
  <published>2019-12-08T14:00:10+00:00</published>
  <media:group>
   <media:title>1 A.M Study Session</media:title>
   <media:community><media:statistics views="138897169"/></media:community>
  </media:group>
 </entry>
 <entry><title>no id, skipped</title></entry>
</feed>"#;

    #[test]
    fn reads_a_channel_feed() {
        let videos = parse_feed(FEED).unwrap();
        assert_eq!(videos.len(), 1);
        let v = &videos[0];
        assert_eq!(v.id, "lTRiuFIWV54");
        assert_eq!(v.title, "1 A.M Study Session & more");
        assert_eq!(v.channel, "Lofi Girl");
        assert_eq!(v.channel_id, "UCSJ4gkVC6NrvII8umztf0Ow");
        assert_eq!(v.views, Some(138_897_169));
        assert_eq!(v.published, Some(1_575_813_610));
    }

    #[test]
    fn parses_dates() {
        assert_eq!(parse_rfc3339("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_rfc3339("2000-03-01T00:00:00+00:00"), Some(951_868_800));
        assert_eq!(parse_rfc3339("2024-02-29T12:00:00.123+02:00"), Some(1_709_200_800));
        assert_eq!(parse_rfc3339("2024-02-29T12:00:00-05:00"), Some(1_709_226_000));
        assert_eq!(parse_rfc3339("yesterday"), None);
    }
}
